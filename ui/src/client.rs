//! Daemon client abstraction.
//!
//! The UI only knows this trait. MockDaemonClient backs local development with
//! in-memory data; UnixSocketDaemonClient talks to vpnsplitd over its control
//! socket. The application defaults to the real client and falls back to the
//! mock only when VPNSPLIT_CLIENT=mock is requested explicitly.

use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::model::*;

pub type Result<T> = std::result::Result<T, ClientError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Unavailable,
    Protocol,
    Rejected,
    Unsupported,
}

#[derive(Debug, Clone)]
pub struct ClientError {
    pub kind: ErrorKind,
    pub message: String,
}

impl ClientError {
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Unavailable,
            message: message.into(),
        }
    }

    pub fn protocol(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Protocol,
            message: message.into(),
        }
    }

    pub fn rejected(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Rejected,
            message: message.into(),
        }
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Unsupported,
            message: message.into(),
        }
    }

    pub fn headline(&self) -> &'static str {
        match self.kind {
            ErrorKind::Unavailable => "Демон недоступен",
            ErrorKind::Protocol => "Ошибка протокола",
            ErrorKind::Rejected => "Запрос отклонён",
            ErrorKind::Unsupported => "Пока не поддерживается",
        }
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.headline(), self.message)
    }
}

impl std::error::Error for ClientError {}

/// Every screen talks to the daemon through this trait.
#[async_trait(?Send)]
pub trait DaemonClient {
    async fn status(&self) -> Result<Status>;

    async fn list_apps(&self) -> Result<Vec<AppEntry>>;
    async fn add_app(&self, app: NewApp) -> Result<AppEntry>;
    async fn set_app_enabled(&self, id: &str, enabled: bool) -> Result<()>;
    async fn remove_app(&self, id: &str) -> Result<()>;
    async fn list_processes(&self) -> Result<Vec<ProcessInfo>>;

    async fn list_domains(&self) -> Result<Vec<DestinationRule>>;
    async fn list_learned(&self) -> Result<Vec<LearnedEntry>>;
    async fn learned_history(&self, key: Option<&str>, limit: usize) -> Result<Vec<LearningEvent>>;
    async fn reset_all_learned(&self) -> Result<usize>;
    async fn add_domains(&self, keys: Vec<String>, route: Route) -> Result<BulkAddResult>;
    async fn add_domain(&self, domain: NewDomain) -> Result<DestinationRule>;
    async fn pin(&self, key: &str, route: Route) -> Result<()>;
    async fn unpin(&self, key: &str) -> Result<()>;
    async fn remove_domain(&self, rule: &DestinationRule) -> Result<()>;

    async fn list_servers(&self) -> Result<Vec<ServerEntry>>;
    async fn select_server(&self, id: &str) -> Result<()>;
    async fn set_server_group(&self, group: &str) -> Result<()>;
    async fn ping_all_servers(&self) -> Result<()>;
    async fn subscription(&self) -> Result<SubscriptionInfo>;
    async fn refresh_subscription(&self) -> Result<SubscriptionInfo>;
    async fn validate_subscription(
        &self,
        input: &str,
        hwid: Option<&str>,
        profile: Option<&str>,
        user_agent: Option<&str>,
    ) -> Result<SubscriptionPreview>;
    async fn set_subscription(
        &self,
        input: &str,
        hwid: Option<&str>,
        profile: Option<&str>,
        user_agent: Option<&str>,
    ) -> Result<SubscriptionPreview>;
    async fn clear_subscription(&self) -> Result<()>;

    async fn routing(&self) -> Result<RoutingSettings>;
    async fn update_routing(&self, settings: RoutingSettings) -> Result<()>;

    async fn logs(&self) -> Result<Vec<LogEntry>>;

    async fn settings(&self) -> Result<AppSettings>;
    async fn save_settings(&self, settings: AppSettings) -> Result<()>;

    async fn connect(&self) -> Result<()>;
    async fn disconnect(&self) -> Result<()>;
    async fn reload_core(&self) -> Result<()>;
    async fn update_geodata(&self) -> Result<()>;
    async fn export_rules(&self) -> Result<String>;
    async fn import_rules(&self, json: &str) -> Result<()>;
    async fn diagnostics(&self) -> Result<String>;
}

/// JSON line protocol client for the root daemon.
///
/// The control socket speaks newline-delimited JSON and accepts several
/// requests per connection. This client opens one connection per call, which
/// keeps error handling and timeouts simple.
pub struct UnixSocketDaemonClient {
    socket: PathBuf,
    requests: async_channel::Sender<(Value, async_channel::Sender<Result<Value>>)>,
}

#[allow(dead_code)] // constructors kept for tests and future embedding
impl UnixSocketDaemonClient {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self::build(socket.into(), None, Duration::from_secs(20))
    }

    /// VPNSPLIT_SOCKET overrides the socket path. VPNSPLIT_API_SECRET is sent
    /// as an "auth" field.
    pub fn from_env() -> Self {
        let socket =
            std::env::var("VPNSPLIT_SOCKET").unwrap_or_else(|_| DEFAULT_SOCKET.to_string());
        let secret = std::env::var("VPNSPLIT_API_SECRET").ok();
        Self::build(socket.into(), secret, Duration::from_secs(20))
    }

    fn build(socket: PathBuf, secret: Option<String>, timeout: Duration) -> Self {
        let (requests, receiver) = async_channel::unbounded::<(Value, async_channel::Sender<Result<Value>>)>();
        let worker_socket = socket.clone();
        let _ = std::thread::Builder::new()
            .name("vpnsplit-ipc".into())
            .spawn(move || {
                while let Ok((command, reply)) = receiver.recv_blocking() {
                    let result = do_call(&worker_socket, secret.as_deref(), timeout, command);
                    let _ = reply.send_blocking(result);
                }
            });
        Self { socket, requests }
    }

    pub fn socket_path(&self) -> &std::path::Path {
        &self.socket
    }

    /// Send one command from a background thread; the GTK main loop never
    /// blocks on socket I/O or on a service that is still starting.
    async fn call(&self, command: Value) -> Result<Value> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.requests
            .send((command, reply_tx))
            .await
            .map_err(|_| ClientError::unavailable("IPC worker stopped"))?;
        reply_rx
            .recv()
            .await
            .map_err(|_| ClientError::unavailable("IPC worker stopped"))?
    }
}

pub(crate) fn do_call(
    socket: &std::path::Path,
    secret: Option<&str>,
    timeout: Duration,
    mut command: Value,
) -> Result<Value> {
    if let Some(secret) = secret {
        if let Some(object) = command.as_object_mut() {
            object.insert("auth".to_string(), Value::String(secret.to_string()));
        }
    }

    let mut stream = UnixStream::connect(socket).map_err(|err| {
        ClientError::unavailable(format!(
            "не удалось подключиться к {}: {err}",
            socket.display()
        ))
    })?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|err| ClientError::unavailable(err.to_string()))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|err| ClientError::unavailable(err.to_string()))?;

    let mut request =
        serde_json::to_vec(&command).map_err(|err| ClientError::protocol(err.to_string()))?;
    request.push(b'\n');
    stream
        .write_all(&request)
        .map_err(|err| ClientError::unavailable(format!("ошибка записи: {err}")))?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|err| ClientError::unavailable(format!("ошибка чтения: {err}")))?;

    if line.trim().is_empty() {
        return Err(ClientError::protocol(
            "демон закрыл соединение без ответа",
        ));
    }

    let value: Value = serde_json::from_str(&line)
        .map_err(|err| ClientError::protocol(format!("некорректный JSON: {err}")))?;

    let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if !ok {
        let message = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("демон вернул ошибку без описания");
        return Err(ClientError::rejected(message));
    }

    Ok(value.get("data").cloned().unwrap_or(Value::Null))
}

#[async_trait(?Send)]
impl DaemonClient for UnixSocketDaemonClient {
    async fn status(&self) -> Result<Status> {
        let data = self.call(json!({ "cmd": "ui_status" })).await?;
        let connection = match data
            .get("connection")
            .and_then(Value::as_str)
            .unwrap_or("disconnected")
        {
            "unconfigured" => ConnectionState::Unconfigured,
            "connected" => ConnectionState::Connected,
            "connecting" => ConnectionState::Connecting,
            "reconnecting" => ConnectionState::Reconnecting,
            "stopping" => ConnectionState::Stopping,
            "failed" => ConnectionState::Failed,
            _ => ConnectionState::Disconnected,
        };
        let preset = preset_from_wire(
            data.get("preset")
                .and_then(Value::as_str)
                .unwrap_or("selected"),
        );
        let traffic = data.get("traffic").cloned().unwrap_or(Value::Null);
        Ok(Status {
            connection,
            configured: data
                .get("configured")
                .and_then(Value::as_bool)
                .unwrap_or(connection != ConnectionState::Unconfigured),
            nft_available: data
                .get("nft_available")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            preset,
            server: string_opt(&data, "server"),
            server_group: string_opt(&data, "server_group"),
            latency_ms: data
                .get("latency_ms")
                .and_then(Value::as_u64)
                .map(|value| value as u32),
            traffic: TrafficStats {
                up_total: traffic
                    .get("up_total")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                down_total: traffic
                    .get("down_total")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                up_rate: traffic
                    .get("up_rate")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                down_rate: traffic
                    .get("down_rate")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            },
            ipv6_blocked: data
                .get("ipv6_blocked")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            fail_open: data
                .get("fail_open")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            tun_device: data
                .get("tun_device")
                .and_then(Value::as_str)
                .unwrap_or("vpnsplit0")
                .to_string(),
            uptime_secs: data.get("uptime_secs").and_then(Value::as_u64),
            daemon_version: string_opt(&data, "daemon_version"),
            last_error: string_opt(&data, "last_error"),
        })
    }

    async fn list_apps(&self) -> Result<Vec<AppEntry>> {
        let data = self.call(json!({ "cmd": "apps_list" })).await?;
        Ok(data
            .get("apps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(app_from_value)
            .collect())
    }

    async fn add_app(&self, app: NewApp) -> Result<AppEntry> {
        let id = if app.id.is_empty() {
            slugify(&app.display_name)
        } else {
            app.id.clone()
        };
        let data = self.call(json!({
            "cmd": "apps_add",
            "id": id,
            "name": app.display_name,
            "process_names": app.process_names,
            "process_path_regex": app.path_regex,
        })).await?;
        if let Some(value) = data.get("app") {
            return Ok(app_from_value(value));
        }
        Ok(AppEntry {
            id,
            display_name: app.display_name,
            process_names: app.process_names,
            path_regex: app.path_regex,
            enabled: true,
            source: AppSource::Manual,
            last_seen: None,
        })
    }

    async fn set_app_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        self.call(json!({ "cmd": "apps_update", "id": id, "enabled": enabled })).await?;
        Ok(())
    }

    async fn remove_app(&self, id: &str) -> Result<()> {
        self.call(json!({ "cmd": "apps_delete", "id": id })).await?;
        Ok(())
    }

    async fn list_processes(&self) -> Result<Vec<ProcessInfo>> {
        let data = self.call(json!({ "cmd": "processes_list" })).await?;
        Ok(data
            .get("processes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|value| ProcessInfo {
                pid: value.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32,
                name: value
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                exe: value
                    .get("exe")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                flatpak_id: string_opt(value, "flatpak_id"),
                helper: value
                    .get("helper")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                already_added: value
                    .get("already_added")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
            .collect())
    }

    async fn list_domains(&self) -> Result<Vec<DestinationRule>> {
        let data = self.call(json!({ "cmd": "domains_list" })).await?;
        Ok(data
            .get("domains")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(destination_from_value)
            .collect())
    }

    async fn list_learned(&self) -> Result<Vec<LearnedEntry>> {
        let data = self.call(json!({ "cmd": "learned_list" })).await?;
        Ok(data
            .get("learned")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(learned_from_value)
            .collect())
    }

    async fn learned_history(&self, key: Option<&str>, limit: usize) -> Result<Vec<LearningEvent>> {
        let mut command = json!({ "cmd": "learned_history", "limit": limit });
        if let Some(key) = key {
            command["key"] = Value::String(key.to_string());
        }
        let data = self.call(command).await?;
        Ok(data
            .get("events")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(learning_event_from_value)
            .collect())
    }

    async fn reset_all_learned(&self) -> Result<usize> {
        let data = self.call(json!({ "cmd": "learned_reset_all" })).await?;
        Ok(data
            .get("removed")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize)
    }

    async fn add_domains(&self, keys: Vec<String>, route: Route) -> Result<BulkAddResult> {
        let data = self.call(json!({
            "cmd": "domains_add_many",
            "keys": keys,
            "route": route.as_str(),
            "pinned": true,
        })).await?;
        let mut result = BulkAddResult::default();
        if let Some(added) = data.get("added").and_then(Value::as_array) {
            result.added = added
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect();
        }
        if let Some(skipped) = data.get("skipped").and_then(Value::as_array) {
            result.skipped = skipped
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect();
        }
        if let Some(failed) = data.get("failed").and_then(Value::as_array) {
            result.failed = failed
                .iter()
                .filter_map(|item| {
                    Some((
                        item.get("key")?.as_str()?.to_string(),
                        item.get("error")?.as_str()?.to_string(),
                    ))
                })
                .collect();
        }
        Ok(result)
    }

    async fn add_domain(&self, domain: NewDomain) -> Result<DestinationRule> {
        if domain.route == Route::Block {
            return Err(ClientError::unsupported(
                "блокировка направлений пока не поддерживается",
            ));
        }
        let data = self.call(json!({
            "cmd": "domains_add",
            "key": domain.key,
            "route": domain.route.as_str(),
            "pinned": domain.pinned,
        })).await?;
        if let Some(rule) = data.get("rule") {
            return Ok(destination_from_value(rule));
        }
        Ok(DestinationRule {
            kind: if domain.key.parse::<std::net::IpAddr>().is_ok() {
                RuleKind::Ip
            } else {
                RuleKind::Domain
            },
            key: domain.key,
            route: domain.route,
            source: RuleSource::Manual,
            pinned: domain.pinned,
            confidence: 1.0,
            last_error: None,
            last_error_at: None,
            updated_at: 0,
        })
    }

    async fn pin(&self, key: &str, route: Route) -> Result<()> {
        if route == Route::Block {
            return Err(ClientError::unsupported(
                "блокировка направлений пока не поддерживается",
            ));
        }
        self.call(json!({ "cmd": "pin", "key": key, "route": route.as_str() })).await?;
        Ok(())
    }

    async fn unpin(&self, key: &str) -> Result<()> {
        self.call(json!({ "cmd": "unpin", "key": key })).await?;
        Ok(())
    }

    async fn remove_domain(&self, rule: &DestinationRule) -> Result<()> {
        let command = if rule.source == RuleSource::Manual {
            json!({ "cmd": "domains_delete", "key": rule.key })
        } else {
            json!({ "cmd": "learned_reset", "key": rule.key })
        };
        self.call(command).await?;
        Ok(())
    }

    async fn list_servers(&self) -> Result<Vec<ServerEntry>> {
        let data = self.call(json!({ "cmd": "servers_list" })).await?;
        let mut servers: Vec<ServerEntry> = data
            .get("servers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(server_from_value)
            .collect();
        servers.sort_by(|left, right| {
            right
                .available
                .cmp(&left.available)
                .then_with(|| match (left.latency_ms, right.latency_ms) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => left.display_name.cmp(&right.display_name),
                })
        });
        Ok(servers)
    }

    async fn select_server(&self, id: &str) -> Result<()> {
        self.call(json!({
            "cmd": "server_select",
            "group": "manual",
            "name": id,
        })).await?;
        Ok(())
    }

    async fn set_server_group(&self, group: &str) -> Result<()> {
        self.call(json!({
            "cmd": "server_select",
            "group": "proxy",
            "name": group,
        })).await?;
        Ok(())
    }

    async fn ping_all_servers(&self) -> Result<()> {
        self.call(json!({ "cmd": "servers_ping_all" })).await?;
        Ok(())
    }

    async fn subscription(&self) -> Result<SubscriptionInfo> {
        let data = self.call(json!({ "cmd": "subscription_info" })).await?;
        Ok(subscription_from_value(&data))
    }

    async fn refresh_subscription(&self) -> Result<SubscriptionInfo> {
        self.call(json!({ "cmd": "refresh_subscription" })).await?;
        self.subscription().await
    }

    async fn validate_subscription(
        &self,
        input: &str,
        hwid: Option<&str>,
        profile: Option<&str>,
        user_agent: Option<&str>,
    ) -> Result<SubscriptionPreview> {
        let data = self
            .call(json!({
                "cmd": "subscription_validate",
                "input": input,
                "hwid": hwid,
                "profile": profile,
                "user_agent": user_agent,
            }))
            .await?;
        Ok(preview_from_value(&data))
    }

    async fn set_subscription(
        &self,
        input: &str,
        hwid: Option<&str>,
        profile: Option<&str>,
        user_agent: Option<&str>,
    ) -> Result<SubscriptionPreview> {
        let data = self
            .call(json!({
                "cmd": "subscription_set",
                "input": input,
                "hwid": hwid,
                "profile": profile,
                "user_agent": user_agent,
            }))
            .await?;
        Ok(preview_from_value(&data))
    }

    async fn clear_subscription(&self) -> Result<()> {
        self.call(json!({ "cmd": "subscription_clear" })).await?;
        Ok(())
    }

    async fn routing(&self) -> Result<RoutingSettings> {
        let data = self.call(json!({ "cmd": "routing_get" })).await?;
        Ok(RoutingSettings {
            preset: preset_from_wire(
                data.get("preset")
                    .and_then(Value::as_str)
                    .unwrap_or("selected"),
            ),
            ru_direct: data
                .get("ru_direct")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            learning: learning_from_wire(
                data.get("learning")
                    .and_then(Value::as_str)
                    .unwrap_or("normal"),
            ),
            default_route: route_from_wire(
                data.get("default_route")
                    .and_then(Value::as_str)
                    .unwrap_or("proxy"),
            ),
            ipv6_blocked: data
                .get("ipv6_blocked")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            fail_open: data
                .get("fail_open")
                .and_then(Value::as_bool)
                .unwrap_or(true),
        })
    }

    async fn update_routing(&self, settings: RoutingSettings) -> Result<()> {
        self.call(json!({
            "cmd": "routing_set",
            "preset": preset_to_wire(settings.preset),
            "ru_direct": settings.ru_direct,
            "learning": learning_to_wire(settings.learning),
            "default_route": settings.default_route.as_str(),
            "ipv6_block": settings.ipv6_blocked,
        })).await?;
        Ok(())
    }

    async fn logs(&self) -> Result<Vec<LogEntry>> {
        let data = self.call(json!({ "cmd": "logs_tail", "lines": 300 })).await?;
        Ok(data
            .get("logs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|value| LogEntry {
                at: value
                    .get("at")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                level: match value.get("level").and_then(Value::as_str).unwrap_or("info") {
                    "error" => LogLevel::Error,
                    "warning" | "warn" => LogLevel::Warning,
                    _ => LogLevel::Info,
                },
                kind: match value.get("kind").and_then(Value::as_str).unwrap_or("daemon") {
                    "connection" => LogKind::Connection,
                    "rule" => LogKind::Rule,
                    "app" => LogKind::App,
                    "subscription" => LogKind::Subscription,
                    _ => LogKind::Daemon,
                },
                message: value
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                detail: value
                    .get("detail")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
            .collect())
    }

    async fn settings(&self) -> Result<AppSettings> {
        let data = self.call(json!({ "cmd": "settings_get" })).await?;
        Ok(AppSettings {
            subscription_url_masked: string_opt(&data, "subscription_url_masked")
                .unwrap_or_default(),
            subscription_url_set: data
                .get("subscription_url_set")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            hwid: string_opt(&data, "hwid").unwrap_or_default(),
            subscription_profile: string_opt(&data, "subscription_profile")
                .unwrap_or_else(|| "incy".to_string()),
            subscription_user_agent: string_opt(&data, "subscription_user_agent")
                .unwrap_or_default(),
            refresh_hours: data
                .get("refresh_hours")
                .and_then(Value::as_u64)
                .unwrap_or(6) as u32,
            direct_dns: string_opt(&data, "direct_dns").unwrap_or_default(),
            proxy_dns: string_opt(&data, "proxy_dns").unwrap_or_default(),
            ipv6_blocked: data
                .get("ipv6_blocked")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            geodata_auto_update: data
                .get("geodata_auto_update")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            geodata_update_hours: data
                .get("geodata_update_hours")
                .and_then(Value::as_u64)
                .unwrap_or(168) as u32,
            nft_available: data
                .get("nft_available")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            fail_open: data
                .get("fail_open")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            api_secret_set: data
                .get("api_secret_set")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            core_path: string_opt(&data, "core_path").unwrap_or_default(),
            socket_path: string_opt(&data, "socket_path").unwrap_or_default(),
            config_path: string_opt(&data, "config_path").unwrap_or_default(),
        })
    }

    async fn save_settings(&self, settings: AppSettings) -> Result<()> {
        self.call(json!({
            "cmd": "settings_set",
            "hwid": settings.hwid,
            "subscription_profile": settings.subscription_profile,
            "subscription_user_agent": settings.subscription_user_agent,
            "refresh_hours": settings.refresh_hours,
            "direct_dns": split_dns(&settings.direct_dns),
            "proxy_dns": split_dns(&settings.proxy_dns),
            "ipv6_block": settings.ipv6_blocked,
            "geodata_auto_update": settings.geodata_auto_update,
            "geodata_update_hours": settings.geodata_update_hours,
        })).await?;
        Ok(())
    }

    async fn connect(&self) -> Result<()> {
        self.call(json!({ "cmd": "set_mode", "mode": "rule" })).await?;
        Ok(())
    }

    async fn disconnect(&self) -> Result<()> {
        self.call(json!({ "cmd": "set_mode", "mode": "direct" })).await?;
        Ok(())
    }

    async fn reload_core(&self) -> Result<()> {
        self.call(json!({ "cmd": "reload" })).await?;
        Ok(())
    }

    async fn update_geodata(&self) -> Result<()> {
        self.call(json!({ "cmd": "geodata_update" })).await?;
        Ok(())
    }

    async fn export_rules(&self) -> Result<String> {
        let data = self.call(json!({ "cmd": "export_rules" })).await?;
        serde_json::to_string_pretty(&data)
            .map_err(|e| ClientError::protocol(e.to_string()))
    }

    async fn import_rules(&self, json_str: &str) -> Result<()> {
        let value: Value = serde_json::from_str(json_str)
            .map_err(|e| ClientError::protocol(format!("некорректный JSON: {e}")))?;
        let apps = value.get("apps").cloned().unwrap_or_else(|| json!([]));
        let domains = value.get("domains").cloned().unwrap_or_else(|| json!([]));
        self.call(json!({
            "cmd": "import_rules",
            "apps": apps,
            "domains": domains,
        }))
        .await?;
        Ok(())
    }

    async fn diagnostics(&self) -> Result<String> {
        let data = self.call(json!({ "cmd": "diagnostics" })).await?;
        serde_json::to_string_pretty(&data)
            .map_err(|e| ClientError::protocol(e.to_string()))
    }
}

fn preview_from_value(value: &Value) -> SubscriptionPreview {
    SubscriptionPreview {
        is_url: value.get("is_url").and_then(Value::as_bool).unwrap_or(false),
        url_masked: value
            .get("url_masked")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        server_count: value
            .get("server_count")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        protocols: string_array(value, "protocols"),
        used_bytes: value
            .get("used_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_bytes: value
            .get("total_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        expire_at: value.get("expire_at").and_then(Value::as_i64),
    }
}

fn string_opt(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn app_from_value(value: &Value) -> AppEntry {
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let source = if id == "ayugram" || id == "telegram" {
        AppSource::Seed
    } else {
        AppSource::Manual
    };
    AppEntry {
        id,
        display_name: value
            .get("display_name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        process_names: string_array(value, "process_names"),
        path_regex: string_array(value, "process_path_regex"),
        enabled: value
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        source,
        last_seen: None,
    }
}

fn learned_from_value(value: &Value) -> LearnedEntry {
    LearnedEntry {
        key: value
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        route: route_from_wire(
            value
                .get("route")
                .and_then(Value::as_str)
                .unwrap_or("direct"),
        ),
        confidence: value
            .get("confidence")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        last_error: string_opt(value, "last_error"),
        last_error_at: value.get("last_error_at").and_then(Value::as_i64),
        updated_at: value.get("updated_at").and_then(Value::as_i64).unwrap_or(0),
        frozen: value.get("frozen").and_then(Value::as_bool).unwrap_or(false),
        frozen_until: value.get("frozen_until").and_then(Value::as_i64),
        switches_24h: value
            .get("switches_24h")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
    }
}

fn learning_event_from_value(value: &Value) -> LearningEvent {
    LearningEvent {
        key: value
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        route: value.get("route").and_then(Value::as_str).map(route_from_wire),
        outcome: value
            .get("outcome")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string(),
        error_class: string_opt(value, "error_class"),
        destination: string_opt(value, "destination"),
        process: string_opt(value, "process"),
        ts: value.get("ts").and_then(Value::as_i64).unwrap_or(0),
    }
}

fn destination_from_value(value: &Value) -> DestinationRule {
    DestinationRule {
        key: value
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        kind: match value.get("kind").and_then(Value::as_str).unwrap_or("domain") {
            "ip" => RuleKind::Ip,
            _ => RuleKind::Domain,
        },
        route: route_from_wire(
            value
                .get("route")
                .and_then(Value::as_str)
                .unwrap_or("direct"),
        ),
        source: match value
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("learned")
        {
            "manual" => RuleSource::Manual,
            "geosite" => RuleSource::GeoSite,
            "default" => RuleSource::Default,
            _ => RuleSource::Learned,
        },
        pinned: value
            .get("pinned")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        confidence: value
            .get("confidence")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        last_error: string_opt(value, "last_error"),
        last_error_at: value.get("last_error_at").and_then(Value::as_i64),
        updated_at: value
            .get("updated_at")
            .and_then(Value::as_i64)
            .unwrap_or(0),
    }
}

fn server_from_value(value: &Value) -> ServerEntry {
    let runtime = value.get("runtime").cloned().unwrap_or(Value::Null);
    let placeholder = runtime.is_null()
        || runtime.get("type").and_then(Value::as_str).is_none()
        || value
            .get("uri")
            .and_then(Value::as_str)
            .map(|uri| uri.contains("virtual"))
            .unwrap_or(false);
    let latency_ms = runtime
        .get("history")
        .and_then(Value::as_array)
        .and_then(|history| {
            history
                .iter()
                .rev()
                .find_map(|entry| entry.get("delay").and_then(Value::as_u64))
        })
        .filter(|delay| *delay > 0)
        .map(|delay| delay as u32);
    let alive = runtime
        .get("alive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let uri = value.get("uri").and_then(Value::as_str).unwrap_or_default();
    let (host, port) = parse_server_uri(uri);
    ServerEntry {
        id: value
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        display_name: value
            .get("display_name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        protocol: match runtime
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
        {
            "Vless" => "VLESS".to_string(),
            "Hysteria2" => "Hysteria2".to_string(),
            "Trojan" => "Trojan".to_string(),
            "Vmess" => "VMess".to_string(),
            other => other.to_string(),
        },
        host,
        port,
        group: "подписка".to_string(),
        latency_ms,
        available: alive || latency_ms.is_some(),
        selected: value
            .get("selected")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        placeholder,
    }
}

fn parse_server_uri(uri: &str) -> (String, u16) {
    let Some(authority) = uri.split("://").nth(1) else {
        return (String::new(), 0);
    };
    let authority = authority.split(['/', '?', '#']).next().unwrap_or(authority);
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if let Some(rest) = authority.strip_prefix('[') {
        if let Some((host, tail)) = rest.split_once(']') {
            let port = tail
                .strip_prefix(':')
                .and_then(|value| value.parse::<u16>().ok())
                .unwrap_or(0);
            return (host.to_string(), port);
        }
    }
    match authority.rsplit_once(':') {
        Some((host, port)) => (
            host.to_string(),
            port.parse::<u16>().unwrap_or(0),
        ),
        None => (authority.to_string(), 0),
    }
}

fn subscription_from_value(value: &Value) -> SubscriptionInfo {
    SubscriptionInfo {
        used_bytes: value
            .get("used_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_bytes: value
            .get("total_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        expire_at: value.get("expire_at").and_then(Value::as_i64),
        updated_at: value.get("updated_at").and_then(Value::as_i64),
        url_masked: value
            .get("url_masked")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        server_count: value
            .get("server_count")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
    }
}

fn string_array(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| entry.as_str().map(str::to_string))
        .collect()
}

fn route_from_wire(value: &str) -> Route {
    match value {
        "proxy" => Route::Proxy,
        "block" => Route::Block,
        _ => Route::Direct,
    }
}

fn preset_from_wire(value: &str) -> ModePreset {
    match value {
        "all_vpn" => ModePreset::AllVpn,
        "all_except" => ModePreset::AllExcept,
        "direct_first" => ModePreset::DirectFirst,
        _ => ModePreset::Selected,
    }
}

fn preset_to_wire(value: ModePreset) -> &'static str {
    match value {
        ModePreset::Selected => "selected",
        ModePreset::AllVpn => "all_vpn",
        ModePreset::AllExcept => "all_except",
        ModePreset::DirectFirst => "direct_first",
    }
}

fn learning_from_wire(value: &str) -> LearningMode {
    match value {
        "off" => LearningMode::Off,
        "aggressive" => LearningMode::Aggressive,
        _ => LearningMode::Normal,
    }
}

fn learning_to_wire(value: LearningMode) -> &'static str {
    match value {
        LearningMode::Off => "off",
        LearningMode::Normal => "normal",
        LearningMode::Aggressive => "aggressive",
    }
}

fn split_dns(value: &str) -> Vec<String> {
    value
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_server_uri() {
        assert_eq!(
            parse_server_uri("vless://de.example.com:443"),
            ("de.example.com".to_string(), 443)
        );
        assert_eq!(
            parse_server_uri("hysteria2://[2001:db8::1]:8443?x=1"),
            ("2001:db8::1".to_string(), 8443)
        );
    }

    #[test]
    fn splits_dns_lists() {
        assert_eq!(
            split_dns("https://1.1.1.1/dns-query, tls://8.8.8.8"),
            vec![
                "https://1.1.1.1/dns-query".to_string(),
                "tls://8.8.8.8".to_string()
            ]
        );
    }
}
