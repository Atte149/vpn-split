mod config;
mod control;
mod geodata_worker;
mod guard;
mod health;
mod learning;
mod notices;
mod routing;
mod server_health;
mod subscription_info;
mod subscription_worker;
mod supervisor;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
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

    let _ = supervisor::ensure_geodata(
        &mihomo_paths,
        Path::new("/usr/local/share/vpn-split/geodata"),
    );

    let last_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let notices = Arc::new(Mutex::new(NoticeStore::default()));

    let subscription = match load_subscription(&config, &paths).await {
        Ok(sub) if !sub.servers.is_empty() => Some(sub),
        Ok(_) => {
            warn!("subscription contains no usable servers; starting in unconfigured idle mode");
            *last_error.lock().expect("last_error") =
                Some("Подписка не содержит рабочих серверов".into());
            None
        }
        Err(err) => {
            if !config.subscription_url.trim().is_empty() || paths.subscription_cache().exists() {
                warn!(%err, "subscription unavailable on startup; starting in idle mode");
                *last_error.lock().expect("last_error") = Some(err.to_string());
            } else {
                info!("no subscription configured yet; starting in unconfigured idle mode");
            }
            None
        }
    };

    let supervisor = Supervisor::new(config.mihomo_bin.clone(), mihomo_paths.clone());
    let mut initial_enabled = false;
    let mut endpoints: Vec<ServerEndpoint> = Vec::new();

    if let Some(ref sub) = subscription {
        info!(servers = sub.servers.len(), "subscription loaded");
        {
            let store = store.lock().expect("store");
            let _ = store.clear_servers();
            for server in &sub.servers {
                store.upsert_server(server)?;
            }
        }
        let _ = subscription_info::write(&paths, sub, &config.subscription_url);

        let apps = store.lock().expect("store").list_apps()?;
        let learned = store.lock().expect("store").list_destinations()?;
        let generated = build_config(
            &sub.servers,
            &apps,
            &learned,
            &config.mode(),
            &config.runtime(),
        )?;
        write_all(&mihomo_paths, &generated, &sub.servers, &apps, &learned)?;
        match supervisor.validate() {
            Ok(()) => {
                initial_enabled = true;
                endpoints = sub
                    .servers
                    .iter()
                    .map(|server| ServerEndpoint::new(&server.host, server.port))
                    .collect();
            }
            Err(err) => {
                error!(%err, "generated mihomo config is invalid; staying in idle mode");
                *last_error.lock().expect("last_error") =
                    Some(format!("Ошибка конфига mihomo: {err}"));
            }
        }
    }

    let ipv6_guard: Arc<Mutex<Option<guard::Ipv6Guard>>> = Arc::new(Mutex::new(None));
    if initial_enabled && config.ipv6_block {
        match guard::install_ipv6_block() {
            Ok(g) => *ipv6_guard.lock().expect("ipv6 guard") = Some(g),
            Err(err) => warn!(%err, "failed to install IPv6 guard"),
        }
    }

    let (log_tx, log_rx) = mpsc::channel(2048);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (restart_tx, restart_rx) = watch::channel(0u64);
    let (enabled_tx, enabled_rx) = watch::channel(initial_enabled);
    let supervisor_shutdown = shutdown_rx.clone();
    let supervisor_enabled = enabled_rx.clone();
    let refresh = Arc::new(Notify::new());
    let geodata_refresh = Arc::new(Notify::new());

    let mut supervisor_task = tokio::spawn(async move {
        supervisor
            .run(log_tx, supervisor_shutdown, restart_rx, supervisor_enabled)
            .await
    });

    let routing_guard: Arc<Mutex<Option<routing::RoutingGuard>>> = Arc::new(Mutex::new(None));
    if initial_enabled && config.tun_enable {
        let routing_slot = routing_guard.clone();
        tokio::task::spawn_blocking(move || match routing::install_rules() {
            Ok(g) => {
                *routing_slot.lock().expect("routing guard") = Some(g);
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
        restart_tx.clone(),
        enabled_rx.clone(),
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
        let freeze_secs = policy_state.config.freeze_secs;
        for (key, ts) in store.recent_freezes(now - freeze_secs)? {
            policy_state.seed_freeze(&key, ts + freeze_secs, now);
        }
    }
    let policy = Arc::new(Mutex::new(policy_state));

    tokio::spawn(subscription_worker::run(
        config_path.clone(),
        paths.clone(),
        mihomo_paths.clone(),
        api.clone(),
        store.clone(),
        refresh.clone(),
        enabled_rx.clone(),
        shutdown_rx.clone(),
    ));
    tokio::spawn(geodata_worker::run(
        config_path.clone(),
        mihomo_paths.clone(),
        api.clone(),
        geodata_refresh.clone(),
        enabled_rx.clone(),
        restart_tx.clone(),
        shutdown_rx.clone(),
    ));
    tokio::spawn(server_health::run(
        config.clone(),
        api.clone(),
        store.clone(),
        notices.clone(),
        last_error.clone(),
        enabled_rx.clone(),
        shutdown_rx.clone(),
    ));

    let shared_endpoints = Arc::new(Mutex::new(endpoints));
    let learning_ctx = LearningContext {
        store: store.clone(),
        policy: policy.clone(),
        api: api.clone(),
        paths: mihomo_paths.clone(),
        endpoints: shared_endpoints.clone(),
        probe_proxy_port: vpnsplit_core::mihomo::probe_proxy_port(config.mixed_port),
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
        supervisor_enabled: enabled_tx,
        supervisor_restart: restart_tx,
        refresh: refresh.clone(),
        geodata_refresh,
        ipv6_guard,
        routing_guard,
        endpoints: shared_endpoints,
        config_path: config_path.clone(),
        daemon_paths: paths.clone(),
        started_at: chrono::Utc::now().timestamp(),
        traffic_sample: Arc::new(Mutex::new(None)),
        last_error,
        notices,
    };
    tokio::spawn(async move {
        if let Err(err) = control::run(control_state).await {
            error!(%err, "control socket failed");
        }
    });

    info!(configured = initial_enabled, "vpn-split daemon running");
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
    let _ = std::fs::set_permissions(paths.config_file(), std::fs::Permissions::from_mode(0o600));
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
    if !config.subscription_url.trim().is_empty() {
        let url = config.subscription_url.clone();
        let hwid = read_or_create_hwid(config, paths)?;
        let custom_ua = (!config.subscription_user_agent.trim().is_empty())
            .then_some(config.subscription_user_agent.as_str());
        let headers =
            SubscriptionHeaders::for_profile(config.subscription_profile, hwid, custom_ua);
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

pub fn read_or_create_hwid(config: &DaemonConfig, paths: &DaemonPaths) -> anyhow::Result<String> {
    if !config.hwid.trim().is_empty() {
        return Ok(config.hwid.trim().to_string());
    }
    read_or_create_device_id(paths)
}

pub fn read_or_create_device_id(paths: &DaemonPaths) -> anyhow::Result<String> {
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
