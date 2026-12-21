mod config;
mod guard;
mod health;
mod routing;
mod control;
mod learning;
mod notices;
mod server_health;
mod subscription_info;
mod subscription_worker;
mod supervisor;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context};
use tokio::sync::{mpsc, watch, Notify};
use tracing::{error, info, warn};
use uuid::Uuid;

use vpnsplit_core::learning::{LearningPolicy, PolicyConfig, ServerEndpoint, SqliteStore};
use vpnsplit_core::mihomo::{build_config, write_all, MihomoApi, MihomoPaths};
use vpnsplit_core::model::AppRule;
use vpnsplit_core::paths::DaemonPaths;
use vpnsplit_core::subscription::{self, Subscription, SubscriptionHeaders};

use crate::config::DaemonConfig;
use crate::control::ControlState;
use crate::learning::LearningContext;
use crate::notices::NoticeStore;
use crate::supervisor::Supervisor;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Never create state, provider or cache files readable by other users.
    #[cfg(unix)]
    unsafe {
        libc::umask(0o077);
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "vpnsplitd=info".into()),
        )
        .init();

    let config_path = parse_config_path();
    let mut config = if config_path.exists() {
        DaemonConfig::load(&config_path)?
    } else {
        let config = DaemonConfig::default();
        config.save(&config_path)?;
        config
    };
    if config.api_secret.is_empty() {
        config.api_secret = Uuid::new_v4().to_string();
        config.save(&config_path)?;
    }

    let paths = config.paths();
    paths.ensure()?;
    let mihomo_paths = MihomoPaths::new(paths.mihomo_home());

    harden_runtime_permissions(&paths);

    match vpnsplit_core::antigravity::cleanup_legacy_hosts() {
        Ok(outcome) if outcome.changed => info!(
            removed_lines = outcome.removed_lines,
            backup = outcome.backup.as_deref().unwrap_or("-"),
            "cleaned legacy ANTIGRAVITY-BYPASS-RUSSIA /etc/hosts block"
        ),
        Ok(_) => {}
        Err(err) => warn!(%err, "failed to clean legacy /etc/hosts block"),
    }

    let store = Arc::new(Mutex::new(SqliteStore::open(&paths.database())?));
    {
        let store = store.lock().expect("store");
        if store.get_meta("learning_v2_reset")?.as_deref() != Some("1") {
            let removed = store.reset_learned()?;
            store.set_meta("learning_v2_reset", "1")?;
            info!(removed, "learning v2: reset automatically learned rules");
        }
    }
    if store.lock().expect("store").list_apps()?.is_empty() {
        let store = store.lock().expect("store");
        store.upsert_app(&AppRule::flatpak_telegram())?;
        store.upsert_app(&AppRule::ayugram())?;
    }

    let subscription = load_subscription(&config, &paths).await?;
    if subscription.servers.is_empty() {
        bail!("subscription contains no usable servers");
    }
    info!(
        servers = subscription.servers.len(),
        "subscription loaded"
    );
    {
        let store = store.lock().expect("store");
        for server in &subscription.servers {
            store.upsert_server(server)?;
        }
    }
    let _ = subscription_info::write(&paths, &subscription, &config.subscription_url);

    let _ = supervisor::ensure_geodata(
        &mihomo_paths,
        Path::new("/usr/local/share/vpn-split/geodata"),
    );

    let apps = store.lock().expect("store").list_apps()?;
    let learned = store.lock().expect("store").list_destinations()?;
    let generated = build_config(
        &subscription.servers,
        &apps,
        &learned,
        &config.mode(),
        &config.runtime(),
    )?;
    write_all(
        &mihomo_paths,
        &generated,
        &subscription.servers,
        &apps,
        &learned,
    )?;

    let supervisor = Supervisor::new(config.mihomo_bin.clone(), mihomo_paths.clone());
    supervisor.validate().context("generated mihomo config is invalid")?;

    let _ipv6_guard = if config.ipv6_block {
        match guard::install_ipv6_block() {
            Ok(guard) => Some(guard),
            Err(err) => {
                warn!(%err, "failed to install IPv6 guard");
                None
            }
        }
    } else {
        None
    };

    let (log_tx, log_rx) = mpsc::channel(2048);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (restart_tx, restart_rx) = watch::channel(0u64);
    let supervisor_shutdown = shutdown_rx.clone();
    let refresh = Arc::new(Notify::new());

    let mut supervisor_task = tokio::spawn(async move {
        supervisor.run(log_tx, supervisor_shutdown, restart_rx).await
    });

    let _routing_guard: Arc<Mutex<Option<routing::RoutingGuard>>> = Arc::new(Mutex::new(None));
    if config.tun_enable {
        let routing_slot = _routing_guard.clone();
        tokio::task::spawn_blocking(move || match routing::install_rules() {
            Ok(guard) => {
                *routing_slot.lock().expect("routing guard") = Some(guard);
                info!("installed LAN-socket routing rules");
            }
            Err(err) => {
                warn!(%err, "failed to install LAN-socket routing rules");
            }
        });
    }

    let api = MihomoApi::new(
        format!("http://127.0.0.1:{}", config.api_port),
        config.api_secret.clone(),
    );
    tokio::spawn(health::run(
        api.clone(),
        config.tun_enable.then(|| config.tun_device.clone()),
        shutdown_rx.clone(),
        restart_tx,
    ));

    let mut policy_state = LearningPolicy::new(PolicyConfig {
        mode: config.learning,
        ..PolicyConfig::default()
    });
    {
        let store = store.lock().expect("store");
        let rules = store.list_destinations()?;
        policy_state.seed_rules(&rules);
        let now = chrono::Utc::now().timestamp();
        for (key, ts) in store.recent_switches(now - 24 * 60 * 60)? {
            policy_state.seed_switch(&key, ts);
        }
        for (key, ts) in store.recent_failures(now - 30 * 60)? {
            policy_state.seed_failure(&key, ts);
        }
    }
    let policy = Arc::new(Mutex::new(policy_state));
    let last_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let notices = Arc::new(Mutex::new(NoticeStore::default()));

    tokio::spawn(subscription_worker::run(
        config.clone(),
        paths.clone(),
        mihomo_paths.clone(),
        api.clone(),
        store.clone(),
        refresh.clone(),
        shutdown_rx.clone(),
    ));
    tokio::spawn(server_health::run(
        config.clone(),
        api.clone(),
        store.clone(),
        notices.clone(),
        last_error.clone(),
        shutdown_rx.clone(),
    ));

    let endpoints: Vec<ServerEndpoint> = subscription
        .servers
        .iter()
        .map(|server| ServerEndpoint::new(&server.host, server.port))
        .collect();
    let learning_ctx = LearningContext {
        store: store.clone(),
        policy: policy.clone(),
        api: api.clone(),
        paths: mihomo_paths.clone(),
        endpoints,
        last_error: last_error.clone(),
    };
    tokio::spawn(learning::run(learning_ctx, log_rx, shutdown_rx.clone()));

    let control_state = ControlState {
        store,
        policy,
        api,
        paths: mihomo_paths,
        socket: paths.control_socket(),
        shutdown: shutdown_tx.clone(),
        refresh: refresh.clone(),
        config_path: config_path.clone(),
        daemon_paths: paths.clone(),
        started_at: chrono::Utc::now().timestamp(),
        traffic_sample: std::sync::Arc::new(std::sync::Mutex::new(None)),
        last_error,
        notices,
    };
    tokio::spawn(async move {
        if let Err(err) = control::run(control_state).await {
            error!(%err, "control socket failed");
        }
    });

    info!("vpn-split daemon running");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => info!("SIGINT"),
        _ = shutdown_requested() => info!("SIGTERM"),
        _ = &mut supervisor_task => warn!("supervisor exited unexpectedly"),
    }

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(3), supervisor_task).await;
    Ok(())
}

fn harden_runtime_permissions(paths: &DaemonPaths) {
    use std::os::unix::fs::PermissionsExt;
    for (path, mode) in [
        (&paths.state_dir, 0o700),
        (&paths.runtime_dir, 0o755),
        (&paths.mihomo_home(), 0o700),
    ] {
        if path.exists() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
        }
    }
    for dir in [&paths.state_dir, &paths.mihomo_home()] {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
                }
            }
        }
    }
    let _ = std::fs::set_permissions(&paths.config_file(), std::fs::Permissions::from_mode(0o600));
}

fn parse_config_path() -> PathBuf {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--config" {
            if let Some(path) = args.next() {
                return PathBuf::from(path);
            }
        }
        if let Some(path) = arg.strip_prefix("--config=") {
            return PathBuf::from(path);
        }
    }
    DaemonPaths::default().config_file()
}

async fn shutdown_requested() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut sigterm) = signal(SignalKind::terminate()) {
            sigterm.recv().await;
            return;
        }
    }
    std::future::pending::<()>().await;
}

async fn load_subscription(
    config: &DaemonConfig,
    paths: &DaemonPaths,
) -> anyhow::Result<Subscription> {
    let cache_path = paths.subscription_cache();
    if !config.subscription_url.is_empty() {
        let url = config.subscription_url.clone();
        let hwid = if config.hwid.is_empty() {
            read_or_create_device_id(paths)?
        } else {
            config.hwid.clone()
        };
        let headers = SubscriptionHeaders {
            hwid,
            ..SubscriptionHeaders::default()
        };
        let result = tokio::task::spawn_blocking(move || subscription::fetch(&url, &headers))
            .await
            .context("subscription task")?;
        match result {
            Ok(sub) => {
                if let Err(err) = std::fs::write(&cache_path, &sub.raw_body) {
                    warn!(%err, "failed to write subscription cache");
                }
                return Ok(sub);
            }
            Err(err) => {
                warn!(%err, "subscription fetch failed; trying cache; the worker will retry through mihomo DNS");
            }
        }
    }

    let body = std::fs::read_to_string(&cache_path)
        .with_context(|| format!("no subscription cache at {}", cache_path.display()))?;
    subscription::parse_body(&body, None).map_err(|e| anyhow::anyhow!("{e}"))
}

fn read_or_create_device_id(paths: &DaemonPaths) -> anyhow::Result<String> {
    let path = paths.device_id();
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let existing = existing.trim().to_string();
        if !existing.is_empty() {
            return Ok(existing);
        }
    }
    let id = Uuid::new_v4().to_string();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, &id)?;
    Ok(id)
}
