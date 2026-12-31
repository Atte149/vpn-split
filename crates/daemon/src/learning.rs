use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use serde_json::Value;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::sync::{mpsc, watch, Semaphore};
use tracing::{info, warn};

use vpnsplit_core::learning::{
    classify_error, parse_line, Action, LearningPolicy, Outcome, ServerEndpoint, SqliteStore,
};
use vpnsplit_core::mihomo::{MihomoApi, MihomoPaths};
use vpnsplit_core::model::{LearnedRule, Route, RuleKind, RuleSource};
use vpnsplit_core::rules::{
    rules_for_source_route, write_provider, LEARNED_DIRECT_IP_PROVIDER, LEARNED_DIRECT_PROVIDER,
    LEARNED_PROXY_IP_PROVIDER, LEARNED_PROXY_PROVIDER, MANUAL_DIRECT_PROVIDER,
    MANUAL_PROXY_PROVIDER,
};

pub struct LearningContext {
    pub store: Arc<Mutex<SqliteStore>>,
    pub policy: Arc<Mutex<LearningPolicy>>,
    pub api: MihomoApi,
    pub paths: MihomoPaths,
    pub endpoints: Vec<ServerEndpoint>,
    pub last_error: Arc<Mutex<Option<String>>>,
}

struct ProbeResult {
    key: String,
    from: Route,
    to: Route,
    success: bool,
    error: Option<String>,
}

struct Worker {
    ctx: LearningContext,
    map: IpDomainMap,
    dedupe: HashMap<(String, String), i64>,
    inflight: HashSet<String>,
    frozen_logged: HashSet<String>,
    probe_tx: mpsc::Sender<ProbeResult>,
    semaphore: Arc<Semaphore>,
}

pub async fn run(
    ctx: LearningContext,
    mut rx: mpsc::Receiver<String>,
    mut shutdown: watch::Receiver<bool>,
) {
    let (map_tx, mut map_rx) = mpsc::channel(8);
    let (probe_tx, mut probe_rx) = mpsc::channel(32);
    spawn_connections_poller(ctx.api.clone(), map_tx, shutdown.clone());

    let mut worker = Worker {
        ctx,
        map: IpDomainMap::default(),
        dedupe: HashMap::new(),
        inflight: HashSet::new(),
        frozen_logged: HashSet::new(),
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
                    worker.map.ingest(&value, Utc::now().timestamp());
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
    async fn handle_line(&mut self, line: &str) {
        let Some(event) = parse_line(line) else {
            return;
        };
        let now = Utc::now().timestamp();
        let Some(key) = self.resolve_key(&event.destination, now) else {
            // Domain-only learning: an IP without a sniffed host is ignored.
            return;
        };

        let current = if event.outbound.eq_ignore_ascii_case("DIRECT") {
            Route::Direct
        } else {
            Route::Proxy
        };

        match event.outcome {
            Outcome::Success => {
                self.ctx
                    .policy
                    .lock()
                    .expect("policy")
                    .on_success(&key, current, now);
            }
            Outcome::Failure => {
                let error = event.error.clone().unwrap_or_default();
                let signature = (key.clone(), error.clone());
                if let Some(last) = self.dedupe.get(&signature) {
                    if now - *last < 10 {
                        return;
                    }
                }
                self.dedupe.insert(signature, now);
                if self.dedupe.len() > 2048 {
                    self.dedupe.retain(|_, ts| now - *ts < 300);
                }

                let class = classify_error(&error, &self.ctx.endpoints);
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
                        if !self.inflight.insert(key.clone()) {
                            return;
                        }
                        let api = self.ctx.api.clone();
                        let tx = self.probe_tx.clone();
                        let semaphore = self.semaphore.clone();
                        let destination = event.destination.clone();
                        let probe_key = key.clone();
                        tokio::spawn(async move {
                            let _permit = semaphore.acquire_owned().await.ok();
                            let probe_destination = destination.clone();
                            let success = tokio::task::spawn_blocking(move || {
                                probe_route(&api, &probe_destination, to)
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
                    Action::Freeze { until } => {
                        self.log_freeze(&key, current, until, now);
                    }
                    Action::Persist { .. } => {}
                }
            }
        }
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
                    confidence: 0.6,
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
                        self.record(&result.key, route, "switch", None, None, None, now);
                        info!(key = %result.key, ?route, "learned route switched");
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
        if self.frozen_logged.insert(key.to_string()) {
            warn!(%key, until, "destination is frozen");
            self.record(key, route, "freeze", None, None, None, now);
            self.set_last_error(format!("{key}: обучение заморожено до {until}"));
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
        let mut interval = tokio::time::interval(Duration::from_secs(1));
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

/// Probe the alternative route. Direct uses a real TCP connect to the original
/// destination IP on the physical interface; proxy checks the active group.
fn probe_route(api: &MihomoApi, destination: &str, route: Route) -> bool {
    match route {
        Route::Direct => {
            let Some((host, port)) = split_host_port(destination) else {
                return false;
            };
            let ip = if let Ok(ip) = host.parse::<IpAddr>() {
                ip
            } else {
                match api.dns_lookup(&host) {
                    Ok(ips) => match ips.into_iter().next() {
                        Some(ip) => ip,
                        None => return false,
                    },
                    Err(_) => return false,
                }
            };
            probe_tcp(ip, port)
        }
        Route::Proxy => api
            .force_health_check("proxy")
            .or_else(|_| api.force_health_check("auto"))
            .is_ok(),
        Route::Block => false,
    }
}

fn probe_tcp(ip: IpAddr, port: u16) -> bool {
    let Some(interface) = physical_interface() else {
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
    socket
        .connect_timeout(&address.into(), Duration::from_secs(3))
        .is_ok()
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
    fn ru_classifier() {
        assert!(is_ru_key("yandex.ru"));
        assert!(is_ru_key("example.xn--p1ai"));
        assert!(!is_ru_key("example.com"));
    }
}
