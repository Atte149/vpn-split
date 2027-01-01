use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use serde_json::Value;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::sync::{mpsc, watch, Semaphore};
use tracing::{info, warn};

use vpnsplit_core::learning::{
    classify_error, parse_line, Action, ErrorClass, LearningPolicy, Outcome, ServerEndpoint,
    SqliteStore,
};
use vpnsplit_core::mihomo::{MihomoApi, MihomoPaths};
use vpnsplit_core::model::{LearnedRule, Route, RuleKind, RuleSource};
use vpnsplit_core::rules::{
    rules_for_source_route, write_provider, LEARNED_DIRECT_IP_PROVIDER, LEARNED_DIRECT_PROVIDER,
    LEARNED_PROXY_IP_PROVIDER, LEARNED_PROXY_PROVIDER, MANUAL_DIRECT_PROVIDER,
    MANUAL_PROXY_PROVIDER,
};

const DPI_STALL_MS: i64 = 2500;
const PROXY_DPI_STALL_MS: i64 = 3500;
const DPI_RESET_MAX_AGE_MS: i64 = 15_000;
const OFFLINE_BURST_DOMAINS: usize = 6;
const OFFLINE_BURST_WINDOW_SECS: i64 = 10;
const OFFLINE_PAUSE_SECS: i64 = 20;

pub struct LearningContext {
    pub store: Arc<Mutex<SqliteStore>>,
    pub policy: Arc<Mutex<LearningPolicy>>,
    pub api: MihomoApi,
    pub paths: MihomoPaths,
    pub endpoints: Arc<Mutex<Vec<ServerEndpoint>>>,
    pub probe_proxy_port: u16,
    pub last_error: Arc<Mutex<Option<String>>>,
}

struct ProbeResult {
    key: String,
    from: Route,
    to: Route,
    success: bool,
    error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DpiEvent {
    key: String,
    route: Route,
    dest_ip: Option<String>,
    port: u16,
    reason: &'static str,
}

#[derive(Debug, Clone)]
struct TrackedConn {
    host: String,
    dest_ip: Option<String>,
    port: u16,
    is_direct: bool,
    first_seen_ms: i64,
    upload: u64,
    download: u64,
    flagged: bool,
    succeeded: bool,
}

#[derive(Default)]
struct DpiTracker {
    conns: HashMap<String, TrackedConn>,
}

impl DpiTracker {
    /// Update active connections snapshot. Returns `(successes, dpi_events)`.
    fn ingest(&mut self, value: &Value, now_ms: i64) -> (Vec<(String, Route)>, Vec<DpiEvent>) {
        let mut successes = Vec::new();
        let mut events = Vec::new();
        let mut seen = HashSet::new();

        let Some(connections) = value.get("connections").and_then(Value::as_array) else {
            return (successes, events);
        };

        for connection in connections {
            let Some(id) = connection.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(metadata) = connection.get("metadata") else {
                continue;
            };
            let network = metadata
                .get("network")
                .and_then(Value::as_str)
                .unwrap_or("tcp");
            if !network.eq_ignore_ascii_case("tcp") {
                continue;
            }
            let host_raw = metadata
                .get("host")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(host) = normalize_learned_domain(host_raw) else {
                continue;
            };
            let port = metadata
                .get("destinationPort")
                .and_then(Value::as_str)
                .and_then(|v| v.parse::<u16>().ok())
                .unwrap_or(443);
            let dest_ip = metadata
                .get("destinationIP")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| s.parse::<IpAddr>().is_ok())
                .map(ToOwned::to_owned);
            let is_direct = connection
                .get("chains")
                .and_then(Value::as_array)
                .and_then(|chains| chains.first())
                .and_then(Value::as_str)
                .map(|c| c.eq_ignore_ascii_case("DIRECT"))
                .unwrap_or(false);
            let upload = connection
                .get("upload")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let download = connection
                .get("download")
                .and_then(Value::as_u64)
                .unwrap_or(0);

            seen.insert(id.to_string());
            let entry = self
                .conns
                .entry(id.to_string())
                .or_insert_with(|| TrackedConn {
                    host: host.clone(),
                    dest_ip: dest_ip.clone(),
                    port,
                    is_direct,
                    first_seen_ms: now_ms,
                    upload,
                    download,
                    flagged: false,
                    succeeded: false,
                });
            entry.upload = upload;
            entry.download = download;
            if dest_ip.is_some() {
                entry.dest_ip = dest_ip;
            }

            let stall_ms = if entry.is_direct {
                DPI_STALL_MS
            } else {
                PROXY_DPI_STALL_MS
            };
            if download > 0 && !entry.succeeded {
                entry.succeeded = true;
                let route = if entry.is_direct {
                    Route::Direct
                } else {
                    Route::Proxy
                };
                successes.push((entry.host.clone(), route));
            } else if (entry.port == 443 || entry.port == 80)
                && entry.upload > 0
                && entry.download == 0
                && !entry.flagged
                && now_ms.saturating_sub(entry.first_seen_ms) >= stall_ms
            {
                entry.flagged = true;
                events.push(DpiEvent {
                    key: entry.host.clone(),
                    route: if entry.is_direct {
                        Route::Direct
                    } else {
                        Route::Proxy
                    },
                    dest_ip: entry.dest_ip.clone(),
                    port: entry.port,
                    reason: "dpi_stall",
                });
            }
        }

        // Detect instant TCP RST after ClientHello (connection vanished with upload > 0, download == 0).
        let vanished: Vec<String> = self
            .conns
            .keys()
            .filter(|id| !seen.contains(*id))
            .cloned()
            .collect();
        for id in vanished {
            if let Some(conn) = self.conns.remove(&id) {
                if (conn.port == 443 || conn.port == 80)
                    && conn.upload > 0
                    && conn.download == 0
                    && !conn.flagged
                    && now_ms.saturating_sub(conn.first_seen_ms) <= DPI_RESET_MAX_AGE_MS
                {
                    events.push(DpiEvent {
                        key: conn.host,
                        route: if conn.is_direct {
                            Route::Direct
                        } else {
                            Route::Proxy
                        },
                        dest_ip: conn.dest_ip,
                        port: conn.port,
                        reason: "dpi_rst",
                    });
                }
            }
        }

        (successes, events)
    }

    fn connection_ids_for(&self, key: &str) -> Vec<String> {
        self.conns
            .iter()
            .filter(|(_, conn)| conn.host == key)
            .map(|(id, _)| id.clone())
            .collect()
    }
}

struct Worker {
    ctx: LearningContext,
    map: IpDomainMap,
    dpi: DpiTracker,
    dedupe: HashMap<(String, String), i64>,
    direct_burst: VecDeque<(i64, String)>,
    offline_until: i64,
    inflight: HashSet<String>,
    frozen_logged: HashMap<String, i64>,
    probe_tx: mpsc::Sender<ProbeResult>,
    semaphore: Arc<Semaphore>,
}

pub async fn run(
    ctx: LearningContext,
    mut rx: mpsc::Receiver<String>,
    mut shutdown: watch::Receiver<bool>,
) {
    let (map_tx, mut map_rx) = mpsc::channel(16);
    let (probe_tx, mut probe_rx) = mpsc::channel(32);
    spawn_connections_poller(ctx.api.clone(), map_tx, shutdown.clone());

    let mut worker = Worker {
        ctx,
        map: IpDomainMap::default(),
        dpi: DpiTracker::default(),
        dedupe: HashMap::new(),
        direct_burst: VecDeque::new(),
        offline_until: 0,
        inflight: HashSet::new(),
        frozen_logged: HashMap::new(),
        probe_tx,
        semaphore: Arc::new(Semaphore::new(4)),
    };

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            value = map_rx.recv() => {
                if let Some(value) = value {
                    let now_ms = Utc::now().timestamp_millis();
                    let now = now_ms / 1000;
                    worker.map.ingest(&value, now);
                    let (successes, dpi_events) = worker.dpi.ingest(&value, now_ms);
                    for (key, route) in successes {
                        worker
                            .ctx
                            .policy
                            .lock()
                            .expect("policy")
                            .on_success(&key, route, now);
                    }
                    for event in dpi_events {
                        worker.handle_dpi_event(event, now).await;
                    }
                }
            }
            result = probe_rx.recv() => {
                if let Some(result) = result {
                    worker.inflight.remove(&result.key);
                    worker.handle_probe(result).await;
                }
            }
            line = rx.recv() => {
                match line {
                    Some(line) => worker.handle_line(&line).await,
                    None => break,
                }
            }
        }
    }
}

impl Worker {
    fn note_direct_failure_burst(&mut self, key: &str, now: i64) -> bool {
        if now < self.offline_until {
            return true;
        }
        while let Some((ts, _)) = self.direct_burst.front() {
            if now - *ts > OFFLINE_BURST_WINDOW_SECS {
                self.direct_burst.pop_front();
            } else {
                break;
            }
        }
        self.direct_burst.push_back((now, key.to_string()));
        let distinct: HashSet<&str> = self.direct_burst.iter().map(|(_, k)| k.as_str()).collect();
        if distinct.len() >= OFFLINE_BURST_DOMAINS {
            self.offline_until = now + OFFLINE_PAUSE_SECS;
            warn!(
                distinct = distinct.len(),
                pause_secs = OFFLINE_PAUSE_SECS,
                "burst of direct failures detected; pausing learning briefly"
            );
            return true;
        }
        false
    }

    async fn handle_dpi_event(&mut self, event: DpiEvent, now: i64) {
        let signature = (event.key.clone(), event.reason.to_string());
        if let Some(last) = self.dedupe.get(&signature) {
            if now - *last < 3 {
                return;
            }
        }
        self.dedupe.insert(signature, now);

        if event.route == Route::Direct && self.note_direct_failure_burst(&event.key, now) {
            return;
        }

        let is_ru = is_ru_key(&event.key);
        let action = self.ctx.policy.lock().expect("policy").on_dpi_suspect(
            &event.key,
            event.route,
            is_ru,
            now,
        );

        self.record(
            &event.key,
            event.route,
            "failure",
            Some(event.reason),
            event.dest_ip.as_deref(),
            None,
            now,
        );

        if let Action::Probe { from, to } = action {
            self.spawn_probe(
                event.key,
                event.dest_ip,
                event.port,
                from,
                to,
                event.reason.to_string(),
            );
        } else if let Action::Freeze { until } = action {
            self.log_freeze(&event.key, event.route, until, now);
        }
    }

    async fn handle_line(&mut self, line: &str) {
        let Some(event) = parse_line(line) else {
            return;
        };
        // Only learn from TCP; UDP/QUIC timeouts are noisy and break rule accuracy.
        if !event.network.eq_ignore_ascii_case("tcp") {
            return;
        }
        // Real Outcome::Success comes from /connections (download > 0), NOT from
        // the `match ... using DIRECT` dial log line (which fires before TLS!).
        if event.outcome != Outcome::Failure {
            return;
        }

        let now = Utc::now().timestamp();
        let Some(key) = self.resolve_key(&event.destination, now) else {
            return;
        };
        let port = split_host_port(&event.destination)
            .map(|(_, p)| p)
            .unwrap_or(443);
        let dest_ip = split_host_port(&event.destination)
            .map(|(h, _)| h)
            .filter(|h| h.parse::<IpAddr>().is_ok());

        let current = if event.outbound.eq_ignore_ascii_case("DIRECT") {
            Route::Direct
        } else {
            Route::Proxy
        };

        let error = event.error.clone().unwrap_or_default();
        let signature = (key.clone(), error.clone());
        if let Some(last) = self.dedupe.get(&signature) {
            if now - *last < 3 {
                return;
            }
        }
        self.dedupe.insert(signature, now);
        if self.dedupe.len() > 2048 {
            self.dedupe.retain(|_, ts| now - *ts < 300);
        }

        let endpoints = self.ctx.endpoints.lock().expect("endpoints").clone();
        let class = classify_error(&error, &endpoints);
        // Ignore DNS / unknown errors (dead domains, tracker blocks) except proxy-hop.
        if !matches!(
            class,
            ErrorClass::Timeout
                | ErrorClass::Reset
                | ErrorClass::Tls
                | ErrorClass::Refused
                | ErrorClass::ProxyHop
        ) {
            return;
        }
        if current == Route::Direct
            && class != ErrorClass::ProxyHop
            && self.note_direct_failure_burst(&key, now)
        {
            return;
        }

        let is_ru = is_ru_key(&key);
        let action = self
            .ctx
            .policy
            .lock()
            .expect("policy")
            .on_failure(&key, current, is_ru, class, now);

        self.record(
            &key,
            current,
            "failure",
            Some(&format!("{class:?}")),
            Some(&event.destination),
            Some(&event.process),
            now,
        );
        self.set_last_error(format!("{key}: {error}"));

        match action {
            Action::None => {}
            Action::ServerHealth => {
                self.record(
                    &key,
                    current,
                    "server_health",
                    Some("ProxyHop"),
                    Some(&event.destination),
                    Some(&event.process),
                    now,
                );
                info!(%key, "proxy-hop failure: checking server health");
                let api = self.ctx.api.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = api.force_health_check("auto");
                    let _ = api.force_health_check("proxy");
                });
            }
            Action::Probe { from, to } => {
                self.spawn_probe(key, dest_ip, port, from, to, error);
            }
            Action::Freeze { until } => {
                self.log_freeze(&key, current, until, now);
            }
            Action::Persist { .. } => {}
        }
    }

    fn spawn_probe(
        &mut self,
        key: String,
        dest_ip: Option<String>,
        port: u16,
        from: Route,
        to: Route,
        error: String,
    ) {
        if !self.inflight.insert(key.clone()) {
            return;
        }
        let api = self.ctx.api.clone();
        let tx = self.probe_tx.clone();
        let semaphore = self.semaphore.clone();
        let probe_proxy_port = self.ctx.probe_proxy_port;
        let probe_key = key.clone();
        tokio::spawn(async move {
            let _permit = semaphore.acquire_owned().await.ok();
            let host_for_probe = probe_key.clone();
            let success = tokio::task::spawn_blocking(move || {
                probe_route(
                    &api,
                    probe_proxy_port,
                    &host_for_probe,
                    dest_ip.as_deref(),
                    port,
                    to,
                )
            })
            .await
            .unwrap_or(false);
            let _ = tx
                .send(ProbeResult {
                    key: probe_key,
                    from,
                    to,
                    success,
                    error: Some(error),
                })
                .await;
        });
    }

    async fn handle_probe(&mut self, result: ProbeResult) {
        let now = Utc::now().timestamp();
        let action = self.ctx.policy.lock().expect("policy").on_probe_result(
            &result.key,
            result.from,
            result.to,
            result.success,
            now,
        );
        self.record(
            &result.key,
            result.to,
            if result.success {
                "probe_ok"
            } else {
                "probe_fail"
            },
            None,
            None,
            None,
            now,
        );

        match action {
            Action::Persist { route } => {
                let rule = LearnedRule {
                    key: result.key.clone(),
                    kind: RuleKind::Domain,
                    route,
                    source: RuleSource::Learned,
                    pinned: false,
                    confidence: 0.75,
                    last_error: result.error.clone(),
                    last_error_at: Some(now),
                    updated_at: now,
                };
                let applied = {
                    let store = self.ctx.store.lock().expect("store");
                    store.apply_learned(&rule)
                };
                match applied {
                    Ok(true) => {
                        if let Err(err) = self.refresh_providers().await {
                            warn!(%err, "failed to refresh rule providers");
                        }
                        // Close stalled connections for this domain so browsers retry immediately.
                        let ids = self.dpi.connection_ids_for(&result.key);
                        if !ids.is_empty() {
                            let api = self.ctx.api.clone();
                            tokio::task::spawn_blocking(move || {
                                for id in ids {
                                    let _ = api.close_connection(&id);
                                }
                            });
                        }
                        self.record(&result.key, route, "switch", None, None, None, now);
                        if route == Route::Direct {
                            let cooldown_secs =
                                self.ctx.policy.lock().expect("policy").config.freeze_secs;
                            info!(
                                key = %result.key,
                                ?route,
                                cooldown_secs,
                                "learned route switched back to direct with cooldown"
                            );
                        } else {
                            self.frozen_logged.remove(&result.key);
                            info!(key = %result.key, ?route, "learned route switched");
                        }
                    }
                    Ok(false) => {
                        info!(
                            key = %result.key,
                            "learned route skipped: manual or pinned rule"
                        );
                    }
                    Err(err) => warn!(%err, "failed to persist learned rule"),
                }
            }
            Action::Freeze { until } => {
                self.log_freeze(&result.key, result.to, until, now);
            }
            Action::None | Action::ServerHealth | Action::Probe { .. } => {}
        }
    }

    fn resolve_key(&self, destination: &str, now: i64) -> Option<String> {
        if let Some(host) = self.map.resolve(destination, now) {
            return normalize_learned_domain(&host);
        }
        let (host, _) = split_host_port(destination)?;
        normalize_learned_domain(&host)
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &self,
        key: &str,
        route: Route,
        outcome: &str,
        error_class: Option<&str>,
        destination: Option<&str>,
        process: Option<&str>,
        ts: i64,
    ) {
        let store = self.ctx.store.lock().expect("store");
        let _ =
            store.record_learning_event(key, route, outcome, error_class, destination, process, ts);
    }

    fn set_last_error(&self, message: String) {
        if let Ok(mut slot) = self.ctx.last_error.lock() {
            *slot = Some(message);
        }
    }

    fn log_freeze(&mut self, key: &str, route: Route, until: i64, now: i64) {
        if self.frozen_logged.get(key).copied() != Some(until) {
            self.frozen_logged.insert(key.to_string(), until);
            warn!(%key, until, "destination is on cooldown");
            self.record(key, route, "freeze", None, None, None, now);
            self.set_last_error(format!("{key}: пауза обучения до {until}"));
        }
    }

    async fn refresh_providers(&self) -> anyhow::Result<()> {
        let store = self.ctx.store.clone();
        let api = self.ctx.api.clone();
        let paths = self.ctx.paths.clone();
        tokio::task::spawn_blocking(move || {
            let store = store.lock().expect("store");
            refresh_providers(&store, &api, &paths)
        })
        .await?
    }
}

pub fn refresh_providers(
    store: &SqliteStore,
    api: &MihomoApi,
    paths: &MihomoPaths,
) -> anyhow::Result<()> {
    let rules = store.list_destinations()?;
    write_provider(
        &paths.manual_direct,
        &rules_for_source_route(&rules, RuleSource::Manual, Route::Direct, RuleKind::Domain),
    )?;
    write_provider(
        &paths.manual_proxy,
        &rules_for_source_route(&rules, RuleSource::Manual, Route::Proxy, RuleKind::Domain),
    )?;
    write_provider(
        &paths.learned_direct,
        &rules_for_source_route(&rules, RuleSource::Learned, Route::Direct, RuleKind::Domain),
    )?;
    write_provider(
        &paths.learned_proxy,
        &rules_for_source_route(&rules, RuleSource::Learned, Route::Proxy, RuleKind::Domain),
    )?;
    let mut direct_ips =
        rules_for_source_route(&rules, RuleSource::Manual, Route::Direct, RuleKind::Ip);
    direct_ips.extend(rules_for_source_route(
        &rules,
        RuleSource::Learned,
        Route::Direct,
        RuleKind::Ip,
    ));
    write_provider(&paths.learned_direct_ip, &direct_ips)?;
    let mut proxy_ips =
        rules_for_source_route(&rules, RuleSource::Manual, Route::Proxy, RuleKind::Ip);
    proxy_ips.extend(rules_for_source_route(
        &rules,
        RuleSource::Learned,
        Route::Proxy,
        RuleKind::Ip,
    ));
    write_provider(&paths.learned_proxy_ip, &proxy_ips)?;

    for provider in [
        MANUAL_DIRECT_PROVIDER,
        MANUAL_PROXY_PROVIDER,
        LEARNED_DIRECT_PROVIDER,
        LEARNED_PROXY_PROVIDER,
        LEARNED_DIRECT_IP_PROVIDER,
        LEARNED_PROXY_IP_PROVIDER,
    ] {
        api.update_rule_provider(provider)?;
    }
    Ok(())
}

fn spawn_connections_poller(
    api: MihomoApi,
    tx: mpsc::Sender<Value>,
    mut shutdown: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                _ = interval.tick() => {}
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
            if *shutdown.borrow() {
                break;
            }
            let api = api.clone();
            let Ok(Ok(value)) = tokio::task::spawn_blocking(move || api.connections()).await else {
                continue;
            };
            if tx.send(value).await.is_err() {
                break;
            }
        }
    });
}

#[derive(Default)]
struct IpDomainMap {
    entries: HashMap<(String, Option<u16>), (String, i64)>,
}

impl IpDomainMap {
    fn ingest(&mut self, value: &Value, now: i64) {
        let Some(connections) = value.get("connections").and_then(Value::as_array) else {
            return;
        };
        for connection in connections {
            let Some(metadata) = connection.get("metadata") else {
                continue;
            };
            let host = metadata
                .get("host")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .trim_end_matches('.')
                .to_ascii_lowercase();
            if !is_domain(&host) {
                continue;
            }
            let ip = metadata
                .get("destinationIP")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if ip.parse::<IpAddr>().is_err() {
                continue;
            }
            let port = metadata
                .get("destinationPort")
                .and_then(Value::as_str)
                .and_then(|value| value.parse::<u16>().ok());
            self.entries.insert((ip.clone(), port), (host.clone(), now));
            self.entries.insert((ip, None), (host, now));
        }
        if self.entries.len() > 4096 {
            self.entries.retain(|_, (_, ts)| now - *ts <= 900);
        }
    }

    fn resolve(&self, destination: &str, now: i64) -> Option<String> {
        let (host, port) = split_host_port(destination)?;
        if is_domain(&host) {
            return Some(host);
        }
        if host.parse::<IpAddr>().is_err() {
            return None;
        }
        for key in [(host.clone(), Some(port)), (host.clone(), None)] {
            if let Some((domain, ts)) = self.entries.get(&key) {
                if now - *ts <= 900 {
                    return Some(domain.clone());
                }
            }
        }
        None
    }
}

fn normalize_learned_domain(raw: &str) -> Option<String> {
    let host = raw
        .trim()
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if is_domain(&host) {
        Some(host)
    } else {
        None
    }
}

fn is_domain(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || host.parse::<IpAddr>().is_ok() {
        return false;
    }
    if host.ends_with(".local")
        || host.ends_with(".lan")
        || host.ends_with(".arpa")
        || host.ends_with(".invalid")
        || host.ends_with(".test")
        || host == "localhost"
    {
        return false;
    }
    host.contains('.')
        && host
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '.' || ch == '_')
}

fn split_host_port(destination: &str) -> Option<(String, u16)> {
    let destination = destination.trim();
    if destination.is_empty() {
        return None;
    }
    if let Some(rest) = destination.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        let port = rest
            .strip_prefix(':')
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(443);
        return Some((host.to_string(), port));
    }
    if let Some((host, port)) = destination.rsplit_once(':') {
        if !host.contains(':') {
            if let Ok(port) = port.parse::<u16>() {
                return Some((host.to_string(), port));
            }
        }
    }
    Some((destination.to_string(), 443))
}

/// Real paired probe against the target domain.
///
/// For `Route::Proxy` (`Direct -> Proxy`), succeeds ONLY when:
/// 1. Direct TLS/HTTP handshake through the physical interface FAILS, AND
/// 2. Proxy TLS/HTTP handshake through mihomo's dedicated `probe-proxy` listener SUCCEEDS.
fn probe_route(
    api: &MihomoApi,
    probe_proxy_port: u16,
    host: &str,
    dest_ip: Option<&str>,
    port: u16,
    route: Route,
) -> bool {
    match route {
        Route::Proxy => {
            if probe_direct(api, host, dest_ip, port, Duration::from_millis(2500)) {
                info!(%host, port, "direct probe succeeded; keeping domain direct");
                return false;
            }
            let ok = probe_via_proxy(probe_proxy_port, host, port, Duration::from_millis(3500));
            info!(%host, port, proxy_ok = ok, "paired DPI probe completed");
            ok
        }
        Route::Direct => probe_direct(api, host, dest_ip, port, Duration::from_millis(2500)),
        Route::Block => false,
    }
}

fn probe_direct(
    api: &MihomoApi,
    host: &str,
    dest_ip: Option<&str>,
    port: u16,
    timeout: Duration,
) -> bool {
    let Some(interface) = physical_interface() else {
        return false;
    };
    let ip = dest_ip.and_then(|s| s.parse::<IpAddr>().ok()).or_else(|| {
        api.dns_lookup(host)
            .ok()
            .and_then(|ips| ips.into_iter().next())
    });
    let Some(ip) = ip else {
        return false;
    };

    let domain = if ip.is_ipv4() {
        Domain::IPV4
    } else {
        Domain::IPV6
    };
    let Ok(socket) = Socket::new(domain, Type::STREAM, Some(Protocol::TCP)) else {
        return false;
    };
    if socket.bind_device(Some(interface.as_bytes())).is_err() {
        return false;
    }
    let address = SocketAddr::new(ip, port);
    if socket.connect_timeout(&address.into(), timeout).is_err() {
        return false;
    }
    let mut stream: TcpStream = socket.into();
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    verify_handshake(&mut stream, host, port)
}

fn probe_via_proxy(proxy_port: u16, host: &str, port: u16, timeout: Duration) -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], proxy_port).into();
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let req = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut hdr = [0u8; 512];
    let mut filled = 0usize;
    loop {
        if filled >= hdr.len() {
            return false;
        }
        match stream.read(&mut hdr[filled..]) {
            Ok(0) => return false,
            Ok(n) => {
                filled += n;
                if hdr[..filled].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => return false,
        }
    }
    let head = String::from_utf8_lossy(&hdr[..filled]);
    let status_line = head.lines().next().unwrap_or("");
    if !status_line.contains(" 200") {
        return false;
    }
    verify_handshake(&mut stream, host, port)
}

fn verify_handshake(stream: &mut TcpStream, host: &str, port: u16) -> bool {
    if port == 80 {
        let req = format!("HEAD / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        if stream.write_all(req.as_bytes()).is_err() {
            return false;
        }
        let mut buf = [0u8; 16];
        match stream.read(&mut buf) {
            Ok(n) if n >= 5 => buf[..n].starts_with(b"HTTP/"),
            _ => false,
        }
    } else {
        let hello = build_tls_client_hello(host);
        if stream.write_all(&hello).is_err() {
            return false;
        }
        let mut hdr = [0u8; 5];
        match stream.read_exact(&mut hdr) {
            // TLS Handshake record (0x16), legacy version TLS 1.0-1.3 (0x03 0x01..=0x03).
            Ok(()) => hdr[0] == 0x16 && hdr[1] == 0x03 && (0x01..=0x03).contains(&hdr[2]),
            Err(_) => false,
        }
    }
}

/// Build a minimal standards-compliant TLS 1.2/1.3 ClientHello with SNI.
pub fn build_tls_client_hello(host: &str) -> Vec<u8> {
    let host_bytes = host.as_bytes();
    let mut extensions = Vec::with_capacity(64 + host_bytes.len());

    // Extension 0x0000: server_name (SNI)
    if !host_bytes.is_empty() && host_bytes.len() <= 253 {
        let sni_name_len = host_bytes.len();
        let sni_list_len = 1 + 2 + sni_name_len;
        let ext_len = 2 + sni_list_len;
        extensions.extend_from_slice(&0x0000u16.to_be_bytes());
        extensions.extend_from_slice(&(ext_len as u16).to_be_bytes());
        extensions.extend_from_slice(&(sni_list_len as u16).to_be_bytes());
        extensions.push(0x00); // host_name
        extensions.extend_from_slice(&(sni_name_len as u16).to_be_bytes());
        extensions.extend_from_slice(host_bytes);
    }

    // Extension 0x000a: supported_groups (x25519, secp256r1)
    extensions.extend_from_slice(&[0x00, 0x0a, 0x00, 0x06, 0x00, 0x04, 0x00, 0x1d, 0x00, 0x17]);
    // Extension 0x000b: ec_point_formats (uncompressed)
    extensions.extend_from_slice(&[0x00, 0x0b, 0x00, 0x02, 0x01, 0x00]);
    // Extension 0x000d: signature_algorithms
    extensions.extend_from_slice(&[
        0x00, 0x0d, 0x00, 0x0c, 0x00, 0x0a, 0x04, 0x03, 0x08, 0x04, 0x04, 0x01, 0x05, 0x03, 0x08,
        0x05,
    ]);
    // Extension 0x0017: extended_master_secret
    extensions.extend_from_slice(&[0x00, 0x17, 0x00, 0x00]);

    let mut body = Vec::with_capacity(128 + extensions.len());
    // ClientHello legacy version TLS 1.2 (avoids TLS 1.3 missing_extension alert
    // when no ephemeral key_share is sent).
    body.extend_from_slice(&[0x03, 0x03]);
    // 32-byte random
    let random = uuid::Uuid::new_v4();
    let random2 = uuid::Uuid::new_v4();
    body.extend_from_slice(random.as_bytes());
    body.extend_from_slice(random2.as_bytes());
    // Session ID length = 0
    body.push(0x00);
    // Cipher suites (modern TLS 1.2 ECDHE suites)
    let suites: [u8; 12] = [
        0xc0, 0x2b, // TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256
        0xc0, 0x2f, // TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256
        0xc0, 0x2c, // TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384
        0xc0, 0x30, // TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384
        0xcc, 0xa9, // TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256
        0xcc, 0xa8, // TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256
    ];
    body.extend_from_slice(&(suites.len() as u16).to_be_bytes());
    body.extend_from_slice(&suites);
    // Compression methods: null
    body.extend_from_slice(&[0x01, 0x00]);
    // Extensions
    body.extend_from_slice(&(extensions.len() as u16).to_be_bytes());
    body.extend_from_slice(&extensions);

    // Handshake header: ClientHello (0x01) + 24-bit length
    let mut handshake = Vec::with_capacity(4 + body.len());
    handshake.push(0x01);
    let len = body.len() as u32;
    handshake.push(((len >> 16) & 0xff) as u8);
    handshake.push(((len >> 8) & 0xff) as u8);
    handshake.push((len & 0xff) as u8);
    handshake.extend_from_slice(&body);

    // TLS record header: Handshake (0x16), legacy TLS 1.0 (0x03 0x01) + 16-bit length
    let mut record = Vec::with_capacity(5 + handshake.len());
    record.push(0x16);
    record.extend_from_slice(&[0x03, 0x01]);
    record.extend_from_slice(&(handshake.len() as u16).to_be_bytes());
    record.extend_from_slice(&handshake);
    record
}

fn physical_interface() -> Option<String> {
    let output = Command::new("ip")
        .args(["route", "get", "1.1.1.1", "table", "main"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut parts = text.split_whitespace();
    while let Some(part) = parts.next() {
        if part == "dev" {
            return parts.next().map(ToOwned::to_owned);
        }
    }
    None
}

/// Lightweight RU classifier. Production uses mihomo's `GEOSITE` for routing;
/// this only decides whether the *learning policy* should be conservative.
fn is_ru_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.ends_with(".ru")
        || key.ends_with(".su")
        || key.ends_with(".xn--p1ai")
        || key.ends_with(".рф")
        || key.ends_with("yandex.ru")
        || key.ends_with("vk.com")
        || key.ends_with("mail.ru")
        || key.ends_with("gosuslugi.ru")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_hosts_and_ports() {
        assert_eq!(
            split_host_port("example.com:443"),
            Some(("example.com".into(), 443))
        );
        assert_eq!(split_host_port("1.2.3.4"), Some(("1.2.3.4".into(), 443)));
        assert_eq!(
            split_host_port("[2001:db8::1]:8443"),
            Some(("2001:db8::1".into(), 8443))
        );
    }

    #[test]
    fn rejects_internal_names() {
        assert!(!is_domain("localhost"));
        assert!(!is_domain("printer.local"));
        assert!(!is_domain("1.2.3.4"));
        assert!(is_domain("example.com"));
    }

    #[test]
    fn maps_ip_to_sniffed_host() {
        let value = serde_json::json!({
            "connections": [{
                "metadata": {
                    "host": "api.github.com",
                    "destinationIP": "140.82.121.6",
                    "destinationPort": "443"
                }
            }]
        });
        let mut map = IpDomainMap::default();
        map.ingest(&value, 100);
        assert_eq!(
            map.resolve("140.82.121.6:443", 101),
            Some("api.github.com".into())
        );
        assert_eq!(
            map.resolve("140.82.121.6:8443", 101),
            Some("api.github.com".into())
        );
    }

    #[test]
    fn builds_valid_tls_client_hello_with_sni() {
        let hello = build_tls_client_hello("x.com");
        assert_eq!(hello[0], 0x16);
        assert_eq!(hello[1], 0x03);
        assert_eq!(hello[2], 0x01);
        let record_len = u16::from_be_bytes([hello[3], hello[4]]) as usize;
        assert_eq!(record_len, hello.len() - 5);
        assert_eq!(hello[5], 0x01); // ClientHello
        assert!(hello.windows(5).any(|w| w == b"x.com"));
    }

    #[test]
    fn dpi_tracker_detects_stall_and_reset_and_clears_on_download() {
        let mut tracker = DpiTracker::default();
        let snap1 = serde_json::json!({
            "connections": [{
                "id": "c1",
                "metadata": {
                    "network": "tcp",
                    "host": "x.com",
                    "destinationIP": "104.244.42.1",
                    "destinationPort": "443"
                },
                "chains": ["DIRECT"],
                "upload": 517,
                "download": 0
            }]
        });
        let (ok, ev) = tracker.ingest(&snap1, 1000);
        assert!(ok.is_empty());
        assert!(ev.is_empty());

        // Still zero download after 3s -> dpi_stall
        let (ok, ev) = tracker.ingest(&snap1, 4000);
        assert!(ok.is_empty());
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].key, "x.com");
        assert_eq!(ev[0].reason, "dpi_stall");

        // Instant RST case: new connection vanishes with upload > 0, download == 0
        let snap2 = serde_json::json!({
            "connections": [{
                "id": "c2",
                "metadata": {
                    "network": "tcp",
                    "host": "blocked.example",
                    "destinationIP": "1.2.3.4",
                    "destinationPort": "443"
                },
                "chains": ["DIRECT"],
                "upload": 400,
                "download": 0
            }]
        });
        tracker.ingest(&snap2, 5000);
        let (_, ev) = tracker.ingest(&serde_json::json!({"connections": []}), 5500);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].key, "blocked.example");
        assert_eq!(ev[0].reason, "dpi_rst");

        // Download > 0 reports real success
        let snap3 = serde_json::json!({
            "connections": [{
                "id": "c3",
                "metadata": {
                    "network": "tcp",
                    "host": "ok.example",
                    "destinationIP": "5.6.7.8",
                    "destinationPort": "443"
                },
                "chains": ["DIRECT"],
                "upload": 500,
                "download": 2048
            }]
        });
        let (ok, ev) = tracker.ingest(&snap3, 6000);
        assert_eq!(ok, vec![("ok.example".to_string(), Route::Direct)]);
        assert!(ev.is_empty());
    }

    #[test]
    fn dpi_tracker_detects_stall_and_reset_on_proxy() {
        let mut tracker = DpiTracker::default();
        let snap1 = serde_json::json!({
            "connections": [{
                "id": "p1",
                "metadata": {
                    "network": "tcp",
                    "host": "proxy-stall.example",
                    "destinationIP": "9.9.9.9",
                    "destinationPort": "443"
                },
                "chains": ["srv-01", "proxy"],
                "upload": 512,
                "download": 0
            }]
        });
        let (_, ev) = tracker.ingest(&snap1, 1000);
        assert!(ev.is_empty());
        // Not yet past PROXY_DPI_STALL_MS (3500ms)
        let (_, ev) = tracker.ingest(&snap1, 3800);
        assert!(ev.is_empty());
        let (_, ev) = tracker.ingest(&snap1, 4600);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].key, "proxy-stall.example");
        assert_eq!(ev[0].route, Route::Proxy);
        assert_eq!(ev[0].reason, "dpi_stall");

        let snap2 = serde_json::json!({
            "connections": [{
                "id": "p2",
                "metadata": {
                    "network": "tcp",
                    "host": "proxy-rst.example",
                    "destinationIP": "8.8.4.4",
                    "destinationPort": "443"
                },
                "chains": ["srv-01", "proxy"],
                "upload": 300,
                "download": 0
            }]
        });
        tracker.ingest(&snap2, 5000);
        let (_, ev) = tracker.ingest(&serde_json::json!({"connections": []}), 5400);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].key, "proxy-rst.example");
        assert_eq!(ev[0].route, Route::Proxy);
        assert_eq!(ev[0].reason, "dpi_rst");
    }
}
