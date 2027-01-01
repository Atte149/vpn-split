use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{watch, Notify};
use tracing::{info, warn};

use vpnsplit_core::apps::AppMatcher;
use vpnsplit_core::learning::{LearningPolicy, ServerEndpoint, SqliteStore};
use vpnsplit_core::mihomo::{build_config, validate, write_all, MihomoApi, MihomoPaths};
use vpnsplit_core::model::{AppRule, LearnedRule, Route, RuleSource, SubscriptionProfile};
use vpnsplit_core::paths::DaemonPaths;
use vpnsplit_core::subscription::{self, SubscriptionHeaders, SubscriptionInput};

use crate::config::DaemonConfig;
use crate::guard;
use crate::notices::NoticeStore;
use crate::routing;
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
    pub supervisor_enabled: watch::Sender<bool>,
    pub supervisor_restart: watch::Sender<u64>,
    pub refresh: Arc<Notify>,
    pub geodata_refresh: Arc<Notify>,
    pub ipv6_guard: Arc<Mutex<Option<guard::Ipv6Guard>>>,
    pub routing_guard: Arc<Mutex<Option<routing::RoutingGuard>>>,
    pub endpoints: Arc<Mutex<Vec<ServerEndpoint>>>,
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
    Reload,
    Why {
        key: String,
    },
    AppsUpdate {
        id: String,
        enabled: bool,
    },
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
        hwid: Option<String>,
        subscription_profile: Option<String>,
        subscription_user_agent: Option<String>,
        refresh_hours: Option<u64>,
        direct_dns: Option<Vec<String>>,
        proxy_dns: Option<Vec<String>>,
        ipv6_block: Option<bool>,
        geodata_auto_update: Option<bool>,
        geodata_update_hours: Option<u64>,
    },
    SubscriptionInfo,
    SubscriptionValidate {
        input: String,
        #[serde(default)]
        hwid: Option<String>,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        user_agent: Option<String>,
    },
    SubscriptionSet {
        input: String,
        #[serde(default)]
        hwid: Option<String>,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        user_agent: Option<String>,
    },
    SubscriptionClear,
    ServersPingAll,
    GeodataUpdate,
    ExportRules,
    ImportRules {
        apps: Vec<AppRule>,
        domains: Vec<LearnedRule>,
    },
    Diagnostics,
    LogsTail {
        lines: Option<usize>,
    },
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
    AppsDelete {
        id: String,
    },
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
    DomainsDelete {
        key: String,
    },
    LearnedList,
    LearnedReset {
        key: String,
    },
    LearnedResetAll,
    LearnedHistory {
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    ServersList,
    ServerSelect {
        group: String,
        name: String,
    },
    RefreshSubscription,
    SetMode {
        mode: String,
    },
    Connect,
    Disconnect,
    Pin {
        key: String,
        route: String,
    },
    Unpin {
        key: String,
    },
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
        configure_socket_permissions(&socket);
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

/// Allow the desktop user's group to use the control socket. Prefers the
/// distro-independent `vpnsplit` group, falling back to `wheel` or `sudo`.
#[cfg(unix)]
fn configure_socket_permissions(socket: &std::path::Path) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    let _ = std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o660));
    let Ok(path) = CString::new(socket.as_os_str().as_bytes()) else {
        return;
    };
    let mut gid = 0;
    for group_name in ["vpnsplit", "wheel", "sudo"] {
        let Ok(name) = CString::new(group_name) else {
            continue;
        };
        let found = unsafe {
            let group = libc::getgrnam(name.as_ptr());
            if group.is_null() {
                None
            } else {
                Some((*group).gr_gid)
            }
        };
        if let Some(g) = found {
            gid = g;
            break;
        }
    }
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
            Ok(command) => {
                let state = state.clone();
                tokio::task::spawn_blocking(move || dispatch(command, &state, peer_uid))
                    .await
                    .unwrap_or_else(|err| Response::err(format!("internal error: {err}")))
            }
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
        Command::Reload => reload_cmd(state),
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
            hwid,
            subscription_profile,
            subscription_user_agent,
            refresh_hours,
            direct_dns,
            proxy_dns,
            ipv6_block,
            geodata_auto_update,
            geodata_update_hours,
        } => settings_set(
            state,
            subscription_url,
            hwid,
            subscription_profile,
            subscription_user_agent,
            refresh_hours,
            direct_dns,
            proxy_dns,
            ipv6_block,
            geodata_auto_update,
            geodata_update_hours,
        ),
        Command::SubscriptionInfo => subscription_info_cmd(state),
        Command::SubscriptionValidate {
            input,
            hwid,
            profile,
            user_agent,
        } => subscription_validate_cmd(
            state,
            &input,
            hwid.as_deref(),
            profile.as_deref(),
            user_agent.as_deref(),
        ),
        Command::SubscriptionSet {
            input,
            hwid,
            profile,
            user_agent,
        } => subscription_set_cmd(
            state,
            &input,
            hwid.as_deref(),
            profile.as_deref(),
            user_agent.as_deref(),
        ),
        Command::SubscriptionClear => subscription_clear_cmd(state),
        Command::ServersPingAll => servers_ping_all_cmd(state),
        Command::GeodataUpdate => {
            state.geodata_refresh.notify_one();
            Response::ok(json!({ "accepted": true }))
        }
        Command::ExportRules => export_rules_cmd(state),
        Command::ImportRules { apps, domains } => import_rules_cmd(state, apps, domains),
        Command::Diagnostics => diagnostics_cmd(state),
        Command::LogsTail { lines } => logs_tail(state, lines.unwrap_or(200)),
        Command::Notifications { after } => {
            let (last_id, notices) = state.notices.lock().expect("notices").since(after);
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
                    let _ = state.api.close_all_connections();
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
                    let _ = state.api.close_all_connections();
                    Response::ok(json!({ "deleted": id }))
                }
                Err(err) => Response::err(err.to_string()),
            }
        }
        Command::DomainsList => match state.store.lock().expect("store").list_destinations() {
            Ok(rules) => Response::ok(json!({ "domains": rules })),
            Err(err) => Response::err(err.to_string()),
        },
        Command::DomainsAdd { key, route, pinned } => {
            upsert_rule(state, &key, &route, pinned.unwrap_or(true))
        }
        Command::DomainsAddMany {
            keys,
            route,
            pinned,
        } => add_many(state, &keys, &route, pinned.unwrap_or(true)),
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
                return Response::err(
                    "only learned rules can be reset here; delete a manual pin from Domains",
                );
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
                        return Response::err(format!(
                            "reset saved, provider refresh failed: {err}"
                        ));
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
                        list.iter().find(|item| {
                            item.get("name").and_then(|n| n.as_str()) == Some(&server.id)
                        })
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
            Ok(Some(rule)) if rule.source == RuleSource::Manual => store.delete_destination(key),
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
    let server_count = state
        .store
        .lock()
        .ok()
        .and_then(|s| s.list_servers().ok())
        .map(|list| list.len())
        .unwrap_or(0);
    let configured = server_count > 0 && *state.supervisor_enabled.borrow();
    let uptime = now.saturating_sub(state.started_at);
    let connection = if !configured {
        "unconfigured"
    } else if mode == "direct" {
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
        "configured": configured,
        "nft_available": guard::nft_available(),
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
            let _ = state.api.close_all_connections();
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
        .filter(|process| !process.path.is_empty() && is_gui_process_path(&process.path))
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
    match reload_mihomo(state) {
        Ok(configured) => Response::ok(json!({ "reloaded": true, "configured": configured })),
        Err(err) => Response::err(err.to_string()),
    }
}

fn settings_get(state: &ControlState) -> Response {
    let config = match DaemonConfig::load(&state.config_path) {
        Ok(config) => config,
        Err(err) => return Response::err(err.to_string()),
    };
    let effective_hwid = if config.hwid.trim().is_empty() {
        std::fs::read_to_string(state.daemon_paths.device_id())
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    } else {
        config.hwid.clone()
    };
    Response::ok(json!({
        "subscription_url_masked": subscription_info::mask_url(&config.subscription_url),
        "subscription_url_set": !config.subscription_url.trim().is_empty(),
        "hwid": effective_hwid,
        "subscription_profile": config.subscription_profile.as_str(),
        "subscription_user_agent": config.subscription_user_agent,
        "refresh_hours": config.subscription_refresh_hours,
        "direct_dns": config.direct_dns.join(", "),
        "proxy_dns": config.proxy_dns.join(", "),
        "ipv6_blocked": config.ipv6_block,
        "geodata_auto_update": config.geodata_auto_update,
        "geodata_update_hours": config.geodata_update_hours,
        "nft_available": guard::nft_available(),
        "fail_open": true,
        "api_secret_set": !config.api_secret.is_empty(),
        "core_path": config.mihomo_bin.to_string_lossy(),
        "socket_path": state.socket.to_string_lossy(),
        "config_path": state.config_path.to_string_lossy(),
    }))
}

#[allow(clippy::too_many_arguments)]
fn settings_set(
    state: &ControlState,
    subscription_url: Option<String>,
    hwid: Option<String>,
    subscription_profile: Option<String>,
    subscription_user_agent: Option<String>,
    refresh_hours: Option<u64>,
    direct_dns: Option<Vec<String>>,
    proxy_dns: Option<Vec<String>>,
    ipv6_block: Option<bool>,
    geodata_auto_update: Option<bool>,
    geodata_update_hours: Option<u64>,
) -> Response {
    let mut config = match DaemonConfig::load(&state.config_path) {
        Ok(config) => config,
        Err(err) => return Response::err(err.to_string()),
    };
    if let Some(url) = subscription_url {
        if !url.trim().is_empty() {
            config.subscription_url = url.trim().to_string();
        }
    }
    if let Some(h) = hwid {
        config.hwid = h.trim().to_string();
    }
    if let Some(profile) = subscription_profile {
        config.subscription_profile = SubscriptionProfile::from_str_lossy(&profile);
    }
    if let Some(ua) = subscription_user_agent {
        config.subscription_user_agent = ua.trim().to_string();
    }
    if let Some(hours) = refresh_hours {
        config.subscription_refresh_hours = hours.max(1);
    }
    if let Some(dns) = direct_dns {
        let dns: Vec<String> = dns
            .into_iter()
            .filter(|item| !item.trim().is_empty())
            .collect();
        if !dns.is_empty() {
            config.direct_dns = dns;
        }
    }
    if let Some(dns) = proxy_dns {
        let dns: Vec<String> = dns
            .into_iter()
            .filter(|item| !item.trim().is_empty())
            .collect();
        if !dns.is_empty() {
            config.proxy_dns = dns;
        }
    }
    if let Some(value) = ipv6_block {
        config.ipv6_block = value;
    }
    if let Some(value) = geodata_auto_update {
        config.geodata_auto_update = value;
    }
    if let Some(hours) = geodata_update_hours {
        config.geodata_update_hours = hours.max(1);
    }
    if let Err(err) = config.save(&state.config_path) {
        return Response::err(err.to_string());
    }
    match reload_mihomo(state) {
        Ok(configured) => Response::ok(json!({ "reloaded": true, "configured": configured })),
        Err(err) => Response::err(err.to_string()),
    }
}

fn reload_cmd(state: &ControlState) -> Response {
    match reload_mihomo(state) {
        Ok(configured) => {
            if configured {
                let _ = state.api.close_all_connections();
            }
            Response::ok(json!({ "reloaded": true, "configured": configured }))
        }
        Err(err) => Response::err(err.to_string()),
    }
}

/// Rebuild mihomo configuration from the current `config.toml`, subscription
/// cache, and SQLite rules, validate it, apply guards, and hot-restart mihomo
/// inside the supervisor without stopping `vpnsplitd`.
fn reload_mihomo(state: &ControlState) -> anyhow::Result<bool> {
    let config = DaemonConfig::load(&state.config_path)?;
    let cache_path = state.daemon_paths.subscription_cache();
    let servers = if cache_path.exists() {
        let body = std::fs::read_to_string(&cache_path)?;
        match subscription::parse_body(&body, None) {
            Ok(sub) => sub.servers,
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };

    if servers.is_empty() {
        let _ = state.supervisor_enabled.send(false);
        *state.ipv6_guard.lock().expect("ipv6 guard") = None;
        *state.routing_guard.lock().expect("routing guard") = None;
        return Ok(false);
    }

    let (apps, learned) = {
        let store = state.store.lock().expect("store");
        let _ = store.clear_servers();
        for server in &servers {
            let _ = store.upsert_server(server);
        }
        (store.list_apps()?, store.list_destinations()?)
    };

    let generated = build_config(&servers, &apps, &learned, &config.mode(), &config.runtime())?;
    write_all(&state.paths, &generated, &servers, &apps, &learned)?;
    validate(&config.mihomo_bin, &state.paths).map_err(|e| anyhow::anyhow!("{e}"))?;

    // Sync IPv6 guard state.
    {
        let mut slot = state.ipv6_guard.lock().expect("ipv6 guard");
        if config.ipv6_block {
            if slot.is_none() {
                match guard::install_ipv6_block() {
                    Ok(g) => *slot = Some(g),
                    Err(err) => warn!(%err, "failed to install IPv6 guard on reload"),
                }
            }
        } else {
            *slot = None;
        }
    }

    // Sync LAN-socket routing guard state.
    {
        let mut slot = state.routing_guard.lock().expect("routing guard");
        if config.tun_enable {
            if slot.is_none() {
                match routing::install_rules() {
                    Ok(g) => *slot = Some(g),
                    Err(err) => warn!(%err, "failed to install routing rules on reload"),
                }
            }
        } else {
            *slot = None;
        }
    }

    *state.last_error.lock().expect("last_error") = None;
    state.policy.lock().expect("policy").config.mode = config.learning;
    *state.endpoints.lock().expect("endpoints") = servers
        .iter()
        .map(|s| ServerEndpoint::new(&s.host, s.port))
        .collect();
    let was_enabled = *state.supervisor_enabled.borrow();
    let _ = state.supervisor_enabled.send(true);
    if was_enabled {
        // Bump restart channel so structural changes (TUN, DNS, ports, proxies)
        // take effect cleanly.
        let next = state.supervisor_restart.borrow().wrapping_add(1);
        let _ = state.supervisor_restart.send(next);
    }
    Ok(true)
}

fn resolve_subscription_input(
    state: &ControlState,
    input: &str,
    hwid_override: Option<&str>,
    profile_override: Option<&str>,
    ua_override: Option<&str>,
) -> Result<
    (
        bool,
        String,
        subscription::Subscription,
        SubscriptionProfile,
        String,
        String,
    ),
    String,
> {
    let config = DaemonConfig::load(&state.config_path).map_err(|e| e.to_string())?;
    let profile = profile_override
        .map(SubscriptionProfile::from_str_lossy)
        .unwrap_or(config.subscription_profile);
    let user_agent = ua_override
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| config.subscription_user_agent.clone());
    let hwid = hwid_override
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| (!config.hwid.trim().is_empty()).then(|| config.hwid.trim().to_string()))
        .unwrap_or_else(|| {
            crate::read_or_create_device_id(&state.daemon_paths).unwrap_or_default()
        });

    let parsed = subscription::parse_input(input).map_err(|e| e.to_string())?;
    match parsed {
        SubscriptionInput::Url(url) => {
            let custom_ua = (!user_agent.trim().is_empty()).then_some(user_agent.as_str());
            let headers = SubscriptionHeaders::for_profile(profile, hwid.clone(), custom_ua);
            let sub = subscription::fetch(&url, &headers).map_err(|e| e.to_string())?;
            Ok((true, url, sub, profile, user_agent, hwid))
        }
        SubscriptionInput::Inline(sub) => {
            Ok((false, String::new(), sub, profile, user_agent, hwid))
        }
    }
}

fn subscription_preview_json(is_url: bool, url: &str, sub: &subscription::Subscription) -> Value {
    let mut protocols = std::collections::BTreeSet::new();
    for s in &sub.servers {
        protocols.insert(s.protocol.to_string());
    }
    let used = sub.userinfo.upload.saturating_add(sub.userinfo.download);
    json!({
        "is_url": is_url,
        "url_masked": subscription_info::mask_url(url),
        "server_count": sub.servers.len(),
        "protocols": protocols.into_iter().collect::<Vec<_>>(),
        "used_bytes": used,
        "total_bytes": sub.userinfo.total,
        "expire_at": if sub.userinfo.expire == 0 { Value::Null } else { Value::from(sub.userinfo.expire) },
    })
}

fn subscription_validate_cmd(
    state: &ControlState,
    input: &str,
    hwid: Option<&str>,
    profile: Option<&str>,
    user_agent: Option<&str>,
) -> Response {
    match resolve_subscription_input(state, input, hwid, profile, user_agent) {
        Ok((is_url, url, sub, _, _, _)) => {
            Response::ok(subscription_preview_json(is_url, &url, &sub))
        }
        Err(err) => Response::err(err),
    }
}

fn subscription_set_cmd(
    state: &ControlState,
    input: &str,
    hwid: Option<&str>,
    profile: Option<&str>,
    user_agent: Option<&str>,
) -> Response {
    let (is_url, url, sub, profile, user_agent, effective_hwid) =
        match resolve_subscription_input(state, input, hwid, profile, user_agent) {
            Ok(v) => v,
            Err(err) => return Response::err(err),
        };

    let mut config = match DaemonConfig::load(&state.config_path) {
        Ok(c) => c,
        Err(err) => return Response::err(err.to_string()),
    };
    config.subscription_url = if is_url { url.clone() } else { String::new() };
    config.subscription_profile = profile;
    config.subscription_user_agent = user_agent;
    if let Some(h) = hwid {
        config.hwid = h.trim().to_string();
    } else if config.hwid.trim().is_empty() && !effective_hwid.is_empty() {
        let _ = std::fs::write(state.daemon_paths.device_id(), &effective_hwid);
    }
    if let Err(err) = config.save(&state.config_path) {
        return Response::err(err.to_string());
    }
    if let Err(err) = std::fs::write(state.daemon_paths.subscription_cache(), &sub.raw_body) {
        return Response::err(err.to_string());
    }
    let _ = subscription_info::write(&state.daemon_paths, &sub, &config.subscription_url);

    if let Err(err) = reload_mihomo(state) {
        return Response::err(format!("subscription saved, reload failed: {err}"));
    }
    if is_url {
        state.refresh.notify_one();
    }
    Response::ok(subscription_preview_json(is_url, &url, &sub))
}

fn subscription_clear_cmd(state: &ControlState) -> Response {
    let mut config = match DaemonConfig::load(&state.config_path) {
        Ok(c) => c,
        Err(err) => return Response::err(err.to_string()),
    };
    config.subscription_url.clear();
    if let Err(err) = config.save(&state.config_path) {
        return Response::err(err.to_string());
    }
    let _ = std::fs::remove_file(state.daemon_paths.subscription_cache());
    let _ = std::fs::remove_file(state.daemon_paths.subscription_info());
    {
        let store = state.store.lock().expect("store");
        let _ = store.clear_servers();
    }
    let _ = reload_mihomo(state);
    Response::ok(json!({ "cleared": true }))
}

fn servers_ping_all_cmd(state: &ControlState) -> Response {
    if !*state.supervisor_enabled.borrow() {
        return Response::err("no servers configured");
    }
    match state.api.force_health_check("auto") {
        Ok(delays) => Response::ok(json!({ "delays": delays })),
        Err(err) => Response::err(err.to_string()),
    }
}

fn export_rules_cmd(state: &ControlState) -> Response {
    let store = state.store.lock().expect("store");
    let apps = match store.list_apps() {
        Ok(v) => v,
        Err(err) => return Response::err(err.to_string()),
    };
    let domains = match store.list_destinations() {
        Ok(v) => v
            .into_iter()
            .filter(|r| r.source == RuleSource::Manual || r.pinned)
            .collect::<Vec<_>>(),
        Err(err) => return Response::err(err.to_string()),
    };
    Response::ok(json!({
        "version": 1,
        "apps": apps,
        "domains": domains,
    }))
}

fn import_rules_cmd(
    state: &ControlState,
    apps: Vec<AppRule>,
    domains: Vec<LearnedRule>,
) -> Response {
    let (apps_count, domains_count) = {
        let store = state.store.lock().expect("store");
        let mut a = 0usize;
        for app in &apps {
            if store.upsert_app(app).is_ok() {
                a += 1;
            }
        }
        let mut d = 0usize;
        for rule in &domains {
            if store.upsert_destination(rule).is_ok() {
                d += 1;
            }
        }
        if *state.supervisor_enabled.borrow() {
            let _ = refresh_providers(&store, &state.api, &state.paths);
        }
        (a, d)
    };
    if *state.supervisor_enabled.borrow() {
        let _ = refresh_apps(state);
        let _ = state.api.close_all_connections();
    }
    Response::ok(json!({ "apps_imported": apps_count, "domains_imported": domains_count }))
}

fn diagnostics_cmd(state: &ControlState) -> Response {
    let config = DaemonConfig::load(&state.config_path).ok();
    let os_pretty = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                .map(|v| v.trim().trim_matches('"').to_string())
        })
        .unwrap_or_else(|| "Linux".into());
    let logs_raw = std::fs::read_to_string(state.paths.home.join("mihomo.log")).unwrap_or_default();
    let redacted_logs: Vec<String> = logs_raw
        .lines()
        .rev()
        .take(100)
        .map(redact_secrets)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let server_count = state
        .store
        .lock()
        .ok()
        .and_then(|s| s.list_servers().ok())
        .map(|v| v.len())
        .unwrap_or(0);
    Response::ok(json!({
        "daemon_pkg_version": env!("CARGO_PKG_VERSION"),
        "mihomo_version": state.api.version().ok().and_then(|v| v.get("version").cloned()).unwrap_or(Value::Null),
        "os": os_pretty,
        "configured": *state.supervisor_enabled.borrow(),
        "server_count": server_count,
        "nft_available": guard::nft_available(),
        "subscription_profile": config.as_ref().map(|c| c.subscription_profile.as_str()).unwrap_or("unknown"),
        "subscription_url_set": config.as_ref().map(|c| !c.subscription_url.trim().is_empty()).unwrap_or(false),
        "geodata_auto_update": config.as_ref().map(|c| c.geodata_auto_update).unwrap_or(false),
        "last_error": state.last_error.lock().ok().and_then(|v| v.clone()).map(|s| redact_secrets(&s)),
        "logs_tail": redacted_logs,
    }))
}

fn redact_secrets(input: &str) -> String {
    let mut out = input.to_string();
    for scheme in [
        "vless://",
        "hysteria2://",
        "hy2://",
        "trojan://",
        "vmess://",
        "ss://",
    ] {
        if let Some(idx) = out.find(scheme) {
            let end = out[idx..]
                .find(char::is_whitespace)
                .map(|e| idx + e)
                .unwrap_or(out.len());
            out.replace_range(idx..end, "<redacted-uri>");
        }
    }
    if let Ok(re_url) = regex::Regex::new(r"https?://[^\s\x22']+") {
        out = re_url
            .replace_all(&out, |caps: &regex::Captures<'_>| {
                let u = &caps[0];
                if u.contains("subscription") || u.contains("token") || u.contains("key=") {
                    "<redacted-url>".to_string()
                } else {
                    u.to_string()
                }
            })
            .into_owned();
    }
    if let Ok(re_uuid) = regex::Regex::new(
        r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}",
    ) {
        out = re_uuid.replace_all(&out, "<redacted-uuid>").into_owned();
    }
    out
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
    let download = userinfo
        .get("download")
        .and_then(Value::as_u64)
        .unwrap_or(0);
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
    let entries: Vec<Value> = body.lines().rev().take(limit).map(parse_log_line).collect();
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
