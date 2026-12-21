use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{watch, Notify};
use tracing::{info, warn};

use vpnsplit_core::apps::AppMatcher;
use vpnsplit_core::learning::{LearningPolicy, SqliteStore};
use vpnsplit_core::mihomo::{MihomoApi, MihomoPaths};
use vpnsplit_core::model::{AppRule, LearnedRule, Route, RuleSource};
use vpnsplit_core::paths::DaemonPaths;

use crate::config::DaemonConfig;
use crate::notices::NoticeStore;
use crate::subscription_info;

use crate::learning::refresh_providers;

#[derive(Clone)]
pub struct ControlState {
    pub store: Arc<Mutex<SqliteStore>>,
    pub policy: Arc<Mutex<LearningPolicy>>,
    pub api: MihomoApi,
    pub paths: MihomoPaths,
    pub socket: std::path::PathBuf,
    pub shutdown: watch::Sender<bool>,
    pub refresh: Arc<Notify>,
    pub config_path: PathBuf,
    pub daemon_paths: DaemonPaths,
    pub started_at: i64,
    pub traffic_sample: Arc<Mutex<Option<(i64, u64, u64)>>>,
    pub last_error: Arc<Mutex<Option<String>>>,
    pub notices: Arc<Mutex<NoticeStore>>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum Command {
    Status,
    UiStatus,
    Why { key: String },
    AppsUpdate { id: String, enabled: bool },
    ProcessesList,
    RoutingGet,
    RoutingSet {
        preset: Option<String>,
        app_scope: Option<String>,
        default_route: Option<String>,
        ru_direct: Option<bool>,
        learning: Option<String>,
        ipv6_block: Option<bool>,
    },
    SettingsGet,
    SettingsSet {
        subscription_url: Option<String>,
        refresh_hours: Option<u64>,
        direct_dns: Option<Vec<String>>,
        proxy_dns: Option<Vec<String>>,
        ipv6_block: Option<bool>,
    },
    SubscriptionInfo,
    LogsTail { lines: Option<usize> },
    Notifications {
        #[serde(default)]
        after: Option<u64>,
    },
    AppsList,
    AppsAdd {
        id: String,
        name: String,
        #[serde(default)]
        process_names: Vec<String>,
        #[serde(default)]
        process_path_regex: Vec<String>,
    },
    AppsDelete { id: String },
    DomainsList,
    DomainsAdd {
        key: String,
        route: String,
        #[serde(default)]
        pinned: Option<bool>,
    },
    DomainsAddMany {
        keys: Vec<String>,
        route: String,
        #[serde(default)]
        pinned: Option<bool>,
    },
    DomainsDelete { key: String },
    LearnedList,
    LearnedReset { key: String },
    LearnedResetAll,
    LearnedHistory {
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    ServersList,
    ServerSelect { group: String, name: String },
    RefreshSubscription,
    SetMode { mode: String },
    Connect,
    Disconnect,
    Pin { key: String, route: String },
    Unpin { key: String },
    Stop,
    AntigravityCleanupHosts,
}

#[derive(Debug, Serialize)]
struct Response {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Response {
    fn ok(data: Value) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    fn err(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(error.into()),
        }
    }
}

pub async fn run(state: ControlState) -> anyhow::Result<()> {
    let socket = state.socket.clone();
    let inherited = systemd_listener()?;
    let listener = if let Some(listener) = inherited {
        info!(path = %socket.display(), "control socket inherited from systemd");
        listener
    } else {
        if socket.exists() {
            std::fs::remove_file(&socket)?;
        }
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let listener = UnixListener::bind(&socket)?;
        allow_wheel(&socket);
        info!(path = %socket.display(), "control socket listening");
        listener
    };

    loop {
        let (stream, _) = listener.accept().await?;
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(err) = handle(stream, state).await {
                warn!(%err, "control connection failed");
            }
        });
    }
}

/// When started by `vpn-split.socket`, systemd owns the listening socket and
/// passes it as fd 3. This is what makes opening the UI start the service
/// without a polkit prompt.
fn systemd_listener() -> anyhow::Result<Option<UnixListener>> {
    let listen_fds = std::env::var("LISTEN_FDS").unwrap_or_default();
    let listen_pid = std::env::var("LISTEN_PID").unwrap_or_default();
    if listen_fds.trim() != "1" {
        return Ok(None);
    }
    if listen_pid.trim() != std::process::id().to_string() {
        return Ok(None);
    }
    #[cfg(unix)]
    {
        use std::os::unix::io::FromRawFd;
        let listener = unsafe { std::os::unix::net::UnixListener::from_raw_fd(3) };
        listener.set_nonblocking(true)?;
        return Ok(Some(UnixListener::from_std(listener)?));
    }
    #[allow(unreachable_code)]
    Ok(None)
}

/// Allow the local `wheel` group (the desktop user) to use the control
/// socket. The service still runs as root; this is the UI/CLI IPC path.
#[cfg(unix)]
fn allow_wheel(socket: &std::path::Path) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    let _ = std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o660));
    let Ok(path) = CString::new(socket.as_os_str().as_bytes()) else {
        return;
    };
    let Ok(name) = CString::new("wheel") else {
        return;
    };
    let gid = unsafe {
        let group = libc::getgrnam(name.as_ptr());
        if group.is_null() {
            0
        } else {
            (*group).gr_gid
        }
    };
    unsafe {
        libc::chown(path.as_ptr(), 0, gid);
    }
}

async fn handle(stream: UnixStream, state: ControlState) -> anyhow::Result<()> {
    let peer_uid = stream.peer_cred().map(|cred| cred.uid()).unwrap_or(0);
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    while let Some(line) = lines.next_line().await? {
        let response = match serde_json::from_str::<Command>(&line) {
            Ok(command) => dispatch(command, &state, peer_uid),
            Err(err) => Response::err(format!("invalid command: {err}")),
        };
        let mut payload = serde_json::to_vec(&response)?;
        payload.push(b'\n');
        write.write_all(&payload).await?;
    }
    Ok(())
}

fn dispatch(command: Command, state: &ControlState, peer_uid: u32) -> Response {
    match command {
        Command::UiStatus => ui_status(state),
        Command::AppsUpdate { id, enabled } => apps_update(state, &id, enabled),
        Command::ProcessesList => processes_list(state, peer_uid),
        Command::RoutingGet => routing_get(state),
        Command::RoutingSet {
            preset,
            app_scope,
            default_route,
            ru_direct,
            learning,
            ipv6_block,
        } => routing_set(
            state,
            preset.as_deref(),
            app_scope.as_deref(),
            default_route.as_deref(),
            ru_direct,
            learning.as_deref(),
            ipv6_block,
        ),
        Command::SettingsGet => settings_get(state),
        Command::SettingsSet {
            subscription_url,
            refresh_hours,
            direct_dns,
            proxy_dns,
            ipv6_block,
        } => settings_set(
            state,
            subscription_url,
            refresh_hours,
            direct_dns,
            proxy_dns,
            ipv6_block,
        ),
        Command::SubscriptionInfo => subscription_info_cmd(state),
        Command::LogsTail { lines } => logs_tail(state, lines.unwrap_or(200)),
        Command::Notifications { after } => {
            let (last_id, notices) = state
                .notices
                .lock()
                .expect("notices")
                .since(after);
            Response::ok(json!({ "last_id": last_id, "notices": notices }))
        }
        Command::Status => match state.api.configs() {
            Ok(configs) => Response::ok(json!({
                "configs": configs,
                "version": state.api.version().unwrap_or(Value::Null),
                "apps": state.store.lock().expect("store").list_apps().map(|v| v.len()).unwrap_or(0),
                "destinations": state.store.lock().expect("store").list_destinations().map(|v| v.len()).unwrap_or(0),
                "servers": state.store.lock().expect("store").list_servers().map(|v| v.len()).unwrap_or(0),
            })),
            Err(err) => Response::err(err.to_string()),
        },
        Command::Why { key } => {
            let rule = state
                .store
                .lock()
                .expect("store")
                .get_destination(&key)
                .ok()
                .flatten();
            let now = chrono::Utc::now().timestamp();
            let policy = state
                .policy
                .lock()
                .expect("policy")
                .state(&key)
                .map(|s| json!({
                    "current": s.current,
                    "pinned": s.pinned,
                    "manual": s.manual,
                    "failures": s.failures.len(),
                    "switches_24h": s.switches.iter().filter(|ts| now - **ts <= 24 * 60 * 60).count(),
                    "frozen_until": s.frozen_until,
                }));
            Response::ok(json!({ "rule": rule, "policy": policy }))
        }
        Command::AppsList => match state.store.lock().expect("store").list_apps() {
            Ok(apps) => Response::ok(json!({ "apps": apps })),
            Err(err) => Response::err(err.to_string()),
        },
        Command::AppsAdd {
            id,
            name,
            process_names,
            process_path_regex,
        } => {
            let app = AppRule {
                id,
                display_name: name,
                process_names,
                process_path_regex,
                enabled: true,
            };
            let result = {
                let store = state.store.lock().expect("store");
                store.upsert_app(&app)
            };
            match result {
                Ok(()) => {
                    if let Err(err) = refresh_apps(state) {
                        return Response::err(format!("app saved, provider refresh failed: {err}"));
                    }
                    Response::ok(json!({ "app": app }))
                }
                Err(err) => Response::err(err.to_string()),
            }
        }
        Command::AppsDelete { id } => {
            let result = {
                let store = state.store.lock().expect("store");
                store.delete_app(&id)
            };
            match result {
                Ok(()) => {
                    let _ = refresh_apps(state);
                    Response::ok(json!({ "deleted": id }))
                }
                Err(err) => Response::err(err.to_string()),
            }
        }
        Command::DomainsList => {
            match state.store.lock().expect("store").list_destinations() {
                Ok(rules) => Response::ok(json!({ "domains": rules })),
                Err(err) => Response::err(err.to_string()),
            }
        }
        Command::DomainsAdd { key, route, pinned } => {
            upsert_rule(state, &key, &route, pinned.unwrap_or(true))
        }
        Command::DomainsAddMany { keys, route, pinned } => {
            add_many(state, &keys, &route, pinned.unwrap_or(true))
        }
        Command::DomainsDelete { key } => delete_rule(state, &key),
        Command::LearnedList => {
            let rules = match state.store.lock().expect("store").list_destinations() {
                Ok(rules) => rules,
                Err(err) => return Response::err(err.to_string()),
            };
            let now = chrono::Utc::now().timestamp();
            let policy = state.policy.lock().expect("policy");
            let learned: Vec<_> = rules
                .into_iter()
                .filter(|r| r.source == RuleSource::Learned)
                .map(|rule| {
                    let frozen_until = policy
                        .state(&rule.key)
                        .and_then(|dest| dest.frozen_until)
                        .filter(|until| *until > now);
                    json!({
                        "key": rule.key,
                        "kind": rule.kind,
                        "route": rule.route,
                        "source": rule.source,
                        "pinned": rule.pinned,
                        "confidence": rule.confidence,
                        "last_error": rule.last_error,
                        "last_error_at": rule.last_error_at,
                        "updated_at": rule.updated_at,
                        "frozen": frozen_until.is_some(),
                        "frozen_until": frozen_until,
                        "switches_24h": policy.switches_24h(&rule.key, now),
                    })
                })
                .collect();
            Response::ok(json!({ "learned": learned }))
        }
        Command::LearnedResetAll => {
            let removed = match state.store.lock().expect("store").reset_learned() {
                Ok(removed) => removed,
                Err(err) => return Response::err(err.to_string()),
            };
            state.policy.lock().expect("policy").reset_learned_states();
            let refreshed = {
                let store = state.store.lock().expect("store");
                refresh_providers(&store, &state.api, &state.paths)
            };
            if let Err(err) = refreshed {
                return Response::err(format!("reset saved, provider refresh failed: {err}"));
            }
            Response::ok(json!({ "removed": removed }))
        }
        Command::LearnedHistory { key, limit } => {
            let events = state
                .store
                .lock()
                .expect("store")
                .list_events(key.as_deref(), limit.unwrap_or(100));
            match events {
                Ok(events) => Response::ok(json!({ "events": events })),
                Err(err) => Response::err(err.to_string()),
            }
        }
        Command::LearnedReset { key } => {
            let source = {
                let store = state.store.lock().expect("store");
                match store.get_destination(&key) {
                    Ok(Some(rule)) => rule.source,
                    Ok(None) => return Response::ok(json!({ "reset": key })),
                    Err(err) => return Response::err(err.to_string()),
                }
            };
            if source != RuleSource::Learned {
                return Response::err("only learned rules can be reset here; delete a manual pin from Domains");
            }
            let result = {
                let store = state.store.lock().expect("store");
                store.delete_destination(&key)
            };
            match result {
                Ok(()) => {
                    state.policy.lock().expect("policy").remove(&key);
                    let refreshed = {
                        let store = state.store.lock().expect("store");
                        refresh_providers(&store, &state.api, &state.paths)
                    };
                    if let Err(err) = refreshed {
                        return Response::err(format!("reset saved, provider refresh failed: {err}"));
                    }
                    Response::ok(json!({ "reset": key }))
                }
                Err(err) => Response::err(err.to_string()),
            }
        }
        Command::ServersList => {
            let stored = match state.store.lock().expect("store").list_servers() {
                Ok(servers) => servers,
                Err(err) => return Response::err(err.to_string()),
            };
            let provider = state.api.provider_proxies("servers").ok();
            let proxies = state.api.proxies().ok();
            let (selected, _, _) = active_proxy(proxies.as_ref());
            let mut servers = Vec::new();
            for server in stored {
                let runtime = provider
                    .as_ref()
                    .and_then(|p| p.get("proxies"))
                    .and_then(|p| p.as_array())
                    .and_then(|list| {
                        list.iter().find(|item| item.get("name").and_then(|n| n.as_str()) == Some(&server.id))
                    })
                    .cloned()
                    .unwrap_or(Value::Null);
                let selected_flag = selected.as_deref() == Some(server.id.as_str());
                servers.push(json!({
                    "id": server.id,
                    "display_name": server.display_name,
                    "uri": server.uri,
                    "runtime": runtime,
                    "selected": selected_flag,
                }));
            }
            Response::ok(json!({ "servers": servers }))
        }
        Command::ServerSelect { group, name } => {
            if group != "auto" && group != "manual" && group != "proxy" {
                return Response::err("group must be auto, manual or proxy");
            }
            match state.api.select_proxy(&group, &name) {
                Ok(()) => {
                    if group == "manual" || group == "auto" {
                        let _ = state.api.select_proxy("proxy", &group);
                    }
                    Response::ok(json!({ "group": group, "selected": name }))
                }
                Err(err) => Response::err(err.to_string()),
            }
        }
        Command::RefreshSubscription => {
            state.refresh.notify_one();
            Response::ok(json!({ "accepted": true }))
        }
        Command::SetMode { mode } => set_mode(state, &mode),
        Command::Connect => set_mode(state, "rule"),
        Command::Disconnect => set_mode(state, "direct"),
        Command::Pin { key, route } => upsert_manual(state, &key, &route),
        Command::Unpin { key } => delete_rule(state, &key),
        Command::Stop => {
            let _ = state.shutdown.send(true);
            Response::ok(json!({ "stopping": true }))
        }
        Command::AntigravityCleanupHosts => {
            match vpnsplit_core::antigravity::cleanup_legacy_hosts() {
                Ok(outcome) => match serde_json::to_value(outcome) {
                    Ok(value) => Response::ok(value),
                    Err(err) => Response::err(err.to_string()),
                },
                Err(err) => Response::err(err),
            }
        }
    }
}

fn set_mode(state: &ControlState, mode: &str) -> Response {
    if mode != "rule" && mode != "direct" {
        return Response::err("mode must be rule or direct");
    }
    match state.api.set_mode(mode) {
        Ok(()) => Response::ok(json!({ "mode": mode })),
        Err(err) => Response::err(err.to_string()),
    }
}

fn upsert_manual(state: &ControlState, key: &str, route: &str) -> Response {
    upsert_rule(state, key, route, true)
}

fn upsert_rule(state: &ControlState, key: &str, route: &str, pinned: bool) -> Response {
    let route = match route {
        "direct" => Route::Direct,
        "proxy" => Route::Proxy,
        _ => return Response::err("route must be direct or proxy"),
    };
    let (key, kind) = match vpnsplit_core::rules::normalize_rule_key(key) {
        Ok(value) => value,
        Err(error) => return Response::err(error),
    };
    let rule = LearnedRule {
        key: key.clone(),
        kind,
        route,
        source: RuleSource::Manual,
        pinned,
        confidence: 1.0,
        last_error: None,
        last_error_at: None,
        updated_at: chrono::Utc::now().timestamp(),
    };
    let result = {
        let store = state.store.lock().expect("store");
        store.upsert_destination(&rule)
    };
    if let Err(err) = result {
        return Response::err(err.to_string());
    }
    if pinned {
        state.policy.lock().expect("policy").pin(&key, route);
    }
    let refreshed = {
        let store = state.store.lock().expect("store");
        refresh_providers(&store, &state.api, &state.paths)
    };
    match refreshed {
        Ok(()) => Response::ok(json!({ "rule": rule })),
        Err(err) => Response::err(format!("rule saved, provider refresh failed: {err}")),
    }
}

fn add_many(state: &ControlState, keys: &[String], route: &str, pinned: bool) -> Response {
    let route = match route {
        "direct" => Route::Direct,
        "proxy" => Route::Proxy,
        _ => return Response::err("route must be direct or proxy"),
    };
    let now = chrono::Utc::now().timestamp();
    let mut added = Vec::new();
    let mut skipped = Vec::new();
    let mut failed = Vec::new();
    let mut seen = std::collections::HashSet::new();
    {
        let store = state.store.lock().expect("store");
        for raw in keys {
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let (key, kind) = match vpnsplit_core::rules::normalize_rule_key(raw) {
                Ok(value) => value,
                Err(error) => {
                    failed.push(json!({ "key": raw, "error": error }));
                    continue;
                }
            };
            if !seen.insert(key.clone()) {
                skipped.push(key);
                continue;
            }
            let rule = LearnedRule {
                key: key.clone(),
                kind,
                route,
                source: RuleSource::Manual,
                pinned,
                confidence: 1.0,
                last_error: None,
                last_error_at: None,
                updated_at: now,
            };
            match store.upsert_destination(&rule) {
                Ok(()) => added.push(key),
                Err(error) => failed.push(json!({ "key": key, "error": error.to_string() })),
            }
        }
    }
    if pinned {
        let mut policy = state.policy.lock().expect("policy");
        for key in &added {
            policy.pin(key, route);
        }
    }
    let refreshed = {
        let store = state.store.lock().expect("store");
        refresh_providers(&store, &state.api, &state.paths)
    };
    let response = json!({ "added": added, "skipped": skipped, "failed": failed });
    match refreshed {
        Ok(()) => Response::ok(response),
        Err(err) => Response::err(format!("rules saved, provider refresh failed: {err}")),
    }
}

fn delete_rule(state: &ControlState, key: &str) -> Response {
    let result = {
        let store = state.store.lock().expect("store");
        match store.get_destination(key) {
            Ok(Some(rule)) if rule.source == RuleSource::Manual => {
                store.delete_destination(key)
            }
            _ => store.set_pinned(key, false),
        }
    };
    if let Err(err) = result {
        return Response::err(err.to_string());
    }
    state.policy.lock().expect("policy").remove(key);
    let refreshed = {
        let store = state.store.lock().expect("store");
        refresh_providers(&store, &state.api, &state.paths)
    };
    match refreshed {
        Ok(()) => Response::ok(json!({ "deleted": key })),
        Err(err) => Response::err(format!("rule deleted, provider refresh failed: {err}")),
    }
}

fn refresh_apps(state: &ControlState) -> anyhow::Result<()> {
    let apps = state.store.lock().expect("store").list_apps()?;
    let payload = vpnsplit_core::rules::app_payload(&apps);
    vpnsplit_core::rules::write_provider(&state.paths.apps, &payload)?;
    state.api.update_rule_provider("apps")?;
    Ok(())
}

fn ui_status(state: &ControlState) -> Response {
    let config = match DaemonConfig::load(&state.config_path) {
        Ok(config) => config,
        Err(err) => return Response::err(err.to_string()),
    };
    let configs = state.api.configs().ok();
    let mode = configs
        .as_ref()
        .and_then(|c| c.get("mode"))
        .and_then(Value::as_str)
        .unwrap_or("rule");
    let proxies = state.api.proxies().ok();
    let (server_id, group, latency) = if mode == "direct" {
        (None, None, None)
    } else {
        active_proxy(proxies.as_ref())
    };
    let provider = state.api.provider_proxies("servers").ok();
    let latency = server_id
        .as_deref()
        .and_then(|id| provider_latency(provider.as_ref(), id))
        .or(latency);
    let server_name = server_id.as_ref().and_then(|id| {
        let store = state.store.lock().ok()?;
        let servers = store.list_servers().ok()?;
        servers
            .into_iter()
            .find(|server| &server.id == id)
            .map(|server| server.display_name)
    });
    let connections = state.api.connections().ok();
    let up_total = connections
        .as_ref()
        .and_then(|c| c.get("uploadTotal"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let down_total = connections
        .as_ref()
        .and_then(|c| c.get("downloadTotal"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let now = chrono::Utc::now().timestamp();
    let (up_rate, down_rate) = {
        let mut sample = state.traffic_sample.lock().expect("traffic sample");
        let rates = if let Some((last_at, last_up, last_down)) = *sample {
            let elapsed = now.saturating_sub(last_at).max(1) as u64;
            (
                up_total.saturating_sub(last_up) / elapsed,
                down_total.saturating_sub(last_down) / elapsed,
            )
        } else {
            (0, 0)
        };
        *sample = Some((now, up_total, down_total));
        rates
    };
    let tun_ok = std::path::Path::new("/sys/class/net")
        .join(&config.tun_device)
        .exists();
    let api_ok = state.api.version().is_ok();
    let uptime = now.saturating_sub(state.started_at);
    let connection = if mode == "direct" {
        "disconnected"
    } else if api_ok && (tun_ok || !config.tun_enable) {
        "connected"
    } else if uptime < 30 {
        "connecting"
    } else {
        "failed"
    };
    let version = state
        .api
        .version()
        .ok()
        .and_then(|value| value.get("version").cloned())
        .unwrap_or(Value::Null);

    Response::ok(json!({
        "connection": connection,
        "mode": mode,
        "preset": preset_label(&config),
        "server": server_name.or(server_id),
        "server_group": group,
        "latency_ms": latency,
        "traffic": {
            "up_total": up_total,
            "down_total": down_total,
            "up_rate": up_rate,
            "down_rate": down_rate,
        },
        "ipv6_blocked": config.ipv6_block,
        "fail_open": true,
        "tun_device": config.tun_device,
        "uptime_secs": uptime,
        "daemon_version": version,
        "last_error": state.last_error.lock().ok().and_then(|value| value.clone()),
    }))
}

fn provider_latency(provider: Option<&Value>, id: &str) -> Option<u32> {
    provider
        .and_then(|value| value.get("proxies"))
        .and_then(Value::as_array)
        .and_then(|proxies| {
            proxies
                .iter()
                .find(|proxy| proxy.get("name").and_then(Value::as_str) == Some(id))
        })
        .and_then(|proxy| proxy.get("history"))
        .and_then(Value::as_array)
        .and_then(|history| {
            history
                .iter()
                .rev()
                .find_map(|entry| entry.get("delay").and_then(Value::as_u64))
        })
        .filter(|delay| *delay > 0)
        .map(|delay| delay as u32)
}

fn active_proxy(proxies: Option<&Value>) -> (Option<String>, Option<String>, Option<u32>) {
    let Some(proxies) = proxies.and_then(|p| p.get("proxies")) else {
        return (None, None, None);
    };
    let Some(proxy) = proxies.get("proxy") else {
        return (None, None, None);
    };
    let group = proxy
        .get("now")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_string();
    let target = if group == "auto" || group == "manual" {
        proxies
            .get(&group)
            .and_then(|g| g.get("now"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    } else {
        group.clone()
    };
    let latency = proxies
        .get(&target)
        .and_then(|p| p.get("history"))
        .and_then(Value::as_array)
        .and_then(|history| history.last())
        .and_then(|entry| entry.get("delay"))
        .and_then(Value::as_u64)
        .map(|delay| delay as u32);
    (
        if target.is_empty() {
            None
        } else {
            Some(target)
        },
        Some(group),
        latency,
    )
}

fn apps_update(state: &ControlState, id: &str, enabled: bool) -> Response {
    let result = {
        let store = state.store.lock().expect("store");
        store.set_app_enabled(id, enabled)
    };
    match result {
        Ok(()) => {
            if let Err(err) = refresh_apps(state) {
                return Response::err(format!("app updated, provider refresh failed: {err}"));
            }
            Response::ok(json!({ "id": id, "enabled": enabled }))
        }
        Err(err) => Response::err(err.to_string()),
    }
}

fn processes_list(state: &ControlState, peer_uid: u32) -> Response {
    let apps = match state.store.lock().expect("store").list_apps() {
        Ok(apps) => apps,
        Err(err) => return Response::err(err.to_string()),
    };
    let matcher = AppMatcher::new(apps);
    let processes: Vec<Value> = vpnsplit_core::apps::scan_processes()
        .into_iter()
        .filter(|process| peer_uid == 0 || process.uid == peer_uid)
        .filter(|process| {
            !process.path.is_empty() && is_gui_process_path(&process.path)
        })
        .map(|process| {
            json!({
                "pid": process.pid,
                "name": process.name,
                "exe": process.path,
                "flatpak_id": flatpak_id_for_pid(process.pid),
                "helper": is_noise_process(&process.name),
                "already_added": matcher.matches(&process.name, &process.path),
            })
        })
        .collect();
    Response::ok(json!({ "processes": processes }))
}

fn flatpak_id_for_pid(pid: u32) -> Option<String> {
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let scope = cgroup
        .lines()
        .find_map(|line| line.rsplit('/').next())
        .filter(|scope| scope.starts_with("app-flatpak-"))?;
    let rest = scope.strip_prefix("app-flatpak-")?;
    let (id, instance) = rest.rsplit_once('-')?;
    if instance.chars().next()?.is_ascii_digit() && instance.ends_with(".scope") {
        Some(id.to_string())
    } else {
        None
    }
}

fn is_gui_process_path(path: &str) -> bool {
    (path.starts_with("/app/")
        || path.starts_with("/var/home/")
        || path.starts_with("/home/")
        || path.starts_with("/opt/")
        || path.starts_with("/tmp/.mount_")
        || path.starts_with("/usr/lib64/")
        || path.starts_with("/usr/share/"))
        && !path.starts_with("/usr/libexec/")
        && !path.starts_with("/usr/lib/systemd/")
}

fn is_noise_process(name: &str) -> bool {
    let name = name.trim();
    name.starts_with('(')
        || matches!(
            name,
            "AppRun.wrapped"
                | "RDD Process"
                | "Socket Process"
                | "Utility Process"
                | "Web Content"
                | "WebExtensions"
                | "gpu-process"
                | "zygote"
                | "bwrap"
                | "xdg-dbus-proxy"
        )
        || name.starts_with("Isolated ")
        || name.starts_with("Privileged Cont")
}

fn routing_get(state: &ControlState) -> Response {
    let config = match DaemonConfig::load(&state.config_path) {
        Ok(config) => config,
        Err(err) => return Response::err(err.to_string()),
    };
    Response::ok(json!({
        "preset": preset_label(&config),
        "app_scope": config.app_scope,
        "default_route": config.default_route,
        "ru_direct": config.ru_direct,
        "learning": config.learning,
        "ipv6_blocked": config.ipv6_block,
        "fail_open": true,
    }))
}

#[allow(clippy::too_many_arguments)]
fn routing_set(
    state: &ControlState,
    preset: Option<&str>,
    app_scope: Option<&str>,
    default_route: Option<&str>,
    ru_direct: Option<bool>,
    learning: Option<&str>,
    ipv6_block: Option<bool>,
) -> Response {
    let mut config = match DaemonConfig::load(&state.config_path) {
        Ok(config) => config,
        Err(err) => return Response::err(err.to_string()),
    };

    if let Some(preset) = preset {
        match preset {
            "selected" => {
                config.app_scope = vpnsplit_core::model::AppScope::Include;
                config.default_route = Route::Proxy;
            }
            "all_vpn" => {
                config.app_scope = vpnsplit_core::model::AppScope::All;
                config.default_route = Route::Proxy;
            }
            "all_except" => {
                config.app_scope = vpnsplit_core::model::AppScope::Exclude;
                config.default_route = Route::Proxy;
            }
            "direct_first" => {
                config.app_scope = vpnsplit_core::model::AppScope::Include;
                config.default_route = Route::Direct;
            }
            other => return Response::err(format!("unknown preset: {other}")),
        }
    }
    if let Some(scope) = app_scope {
        config.app_scope = match scope {
            "all" => vpnsplit_core::model::AppScope::All,
            "include" => vpnsplit_core::model::AppScope::Include,
            "exclude" => vpnsplit_core::model::AppScope::Exclude,
            other => return Response::err(format!("unknown app_scope: {other}")),
        };
    }
    if let Some(route) = default_route {
        config.default_route = match route {
            "proxy" => Route::Proxy,
            "direct" => Route::Direct,
            other => return Response::err(format!("unknown default_route: {other}")),
        };
    }
    if let Some(value) = ru_direct {
        config.ru_direct = value;
    }
    if let Some(learning) = learning {
        config.learning = match learning {
            "off" => vpnsplit_core::model::LearningMode::Off,
            "normal" => vpnsplit_core::model::LearningMode::Normal,
            "aggressive" => vpnsplit_core::model::LearningMode::Aggressive,
            other => return Response::err(format!("unknown learning mode: {other}")),
        };
    }
    if let Some(value) = ipv6_block {
        config.ipv6_block = value;
    }

    if let Err(err) = config.save(&state.config_path) {
        return Response::err(err.to_string());
    }
    restart_service();
    Response::ok(json!({ "restarting": true }))
}

fn settings_get(state: &ControlState) -> Response {
    let config = match DaemonConfig::load(&state.config_path) {
        Ok(config) => config,
        Err(err) => return Response::err(err.to_string()),
    };
    Response::ok(json!({
        "subscription_url_masked": subscription_info::mask_url(&config.subscription_url),
        "refresh_hours": config.subscription_refresh_hours,
        "direct_dns": config.direct_dns.join(", "),
        "proxy_dns": config.proxy_dns.join(", "),
        "ipv6_blocked": config.ipv6_block,
        "fail_open": true,
        "api_secret_set": !config.api_secret.is_empty(),
        "core_path": config.mihomo_bin.to_string_lossy(),
        "socket_path": state.socket.to_string_lossy(),
        "config_path": state.config_path.to_string_lossy(),
    }))
}

fn settings_set(
    state: &ControlState,
    subscription_url: Option<String>,
    refresh_hours: Option<u64>,
    direct_dns: Option<Vec<String>>,
    proxy_dns: Option<Vec<String>>,
    ipv6_block: Option<bool>,
) -> Response {
    let mut config = match DaemonConfig::load(&state.config_path) {
        Ok(config) => config,
        Err(err) => return Response::err(err.to_string()),
    };
    if let Some(url) = subscription_url {
        if !url.is_empty() {
            config.subscription_url = url;
        }
    }
    if let Some(hours) = refresh_hours {
        config.subscription_refresh_hours = hours.max(1);
    }
    if let Some(dns) = direct_dns {
        let dns: Vec<String> = dns.into_iter().filter(|item| !item.trim().is_empty()).collect();
        if !dns.is_empty() {
            config.direct_dns = dns;
        }
    }
    if let Some(dns) = proxy_dns {
        let dns: Vec<String> = dns.into_iter().filter(|item| !item.trim().is_empty()).collect();
        if !dns.is_empty() {
            config.proxy_dns = dns;
        }
    }
    if let Some(value) = ipv6_block {
        config.ipv6_block = value;
    }
    if let Err(err) = config.save(&state.config_path) {
        return Response::err(err.to_string());
    }
    restart_service();
    Response::ok(json!({ "restarting": true }))
}

fn subscription_info_cmd(state: &ControlState) -> Response {
    let Some(info) = subscription_info::read(&state.daemon_paths.subscription_info()) else {
        return Response::ok(json!({
            "used_bytes": 0,
            "total_bytes": 0,
            "expire_at": Value::Null,
            "updated_at": Value::Null,
            "url_masked": "",
            "server_count": 0,
        }));
    };
    let userinfo = info.get("userinfo").cloned().unwrap_or(Value::Null);
    let upload = userinfo.get("upload").and_then(Value::as_u64).unwrap_or(0);
    let download = userinfo.get("download").and_then(Value::as_u64).unwrap_or(0);
    let total = userinfo.get("total").and_then(Value::as_u64).unwrap_or(0);
    let expire = userinfo.get("expire").and_then(Value::as_u64).unwrap_or(0);
    Response::ok(json!({
        "used_bytes": upload.saturating_add(download),
        "total_bytes": total,
        "expire_at": if expire == 0 { Value::Null } else { Value::from(expire) },
        "updated_at": info.get("updated_at").cloned().unwrap_or(Value::Null),
        "url_masked": info.get("url_masked").cloned().unwrap_or(Value::String(String::new())),
        "server_count": info.get("server_count").cloned().unwrap_or(Value::from(0)),
    }))
}

fn logs_tail(state: &ControlState, lines: usize) -> Response {
    let path = state.paths.home.join("mihomo.log");
    let Ok(body) = std::fs::read_to_string(&path) else {
        return Response::ok(json!({ "logs": [] }));
    };
    let limit = lines.clamp(1, 1000);
    let entries: Vec<Value> = body
        .lines()
        .rev()
        .take(limit)
        .map(parse_log_line)
        .collect();
    Response::ok(json!({ "logs": entries }))
}

fn parse_log_line(line: &str) -> Value {
    let at = between(line, "time=\"", "\"").unwrap_or_default();
    let level = between(line, "level=", " ").unwrap_or("info");
    let message = between(line, "msg=\"", "\"").unwrap_or(line);
    let concise = concise_log_message(message);
    let kind = if message.contains("match ") || message.contains("RuleSet") {
        "rule"
    } else if message.contains("dial ") || message.contains("error") {
        "connection"
    } else if message.contains("AyuGram")
        || message.contains("Telegram")
        || message.contains("(zen,")
        || message.contains(" uid=")
    {
        "app"
    } else {
        "daemon"
    };
    let level = match level {
        "warning" | "warn" => "warning",
        "error" => "error",
        _ => "info",
    };
    json!({
        "at": at,
        "level": level,
        "kind": kind,
        "message": concise,
        "detail": message,
    })
}

fn concise_log_message(full: &str) -> String {
    if let Some((head, _)) = full.split_once(" error:") {
        return format!("Ошибка: {head}");
    }
    if let Some((_, rest)) = full.split_once("--> ") {
        let target = rest.split(" match ").next().unwrap_or(rest);
        let route = rest
            .split_once(" using ")
            .map(|(_, route)| route.trim())
            .unwrap_or("");
        if !route.is_empty() {
            return format!("{target} → {route}");
        }
        return target.to_string();
    }
    let short: String = full.chars().take(180).collect();
    if short.chars().count() < full.chars().count() {
        format!("{short}…")
    } else {
        short
    }
}

fn between<'a>(line: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let start = line.find(start)? + start.len();
    let rest = &line[start..];
    let end = rest.find(end)?;
    Some(&rest[..end])
}

fn preset_label(config: &DaemonConfig) -> &'static str {
    match (config.app_scope, config.default_route) {
        (vpnsplit_core::model::AppScope::All, _) => "all_vpn",
        (vpnsplit_core::model::AppScope::Exclude, _) => "all_except",
        (_, Route::Direct) => "direct_first",
        _ => "selected",
    }
}

fn restart_service() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let _ = std::process::Command::new("systemctl")
            .args(["restart", "vpn-split"])
            .status();
    });
}
