//! Active health check for a manually selected server.
//!
//! mihomo's `auto` group already handles its own failover, but a user-picked
//! server lives in the `manual` selector and is never changed by URLTest. This
//! monitor probes the manual group, and if the selected server disappears from
//! the health map for several checks, switches to the fastest alive server
//! from the automatic group (which excludes Russian servers) and emits a
//! notice for the tray.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use serde_json::Value;
use tokio::sync::watch;
use tracing::{info, warn};

use vpnsplit_core::learning::SqliteStore;
use vpnsplit_core::mihomo::MihomoApi;

use crate::config::DaemonConfig;
use crate::notices::NoticeStore;

#[derive(Debug, Clone, Default)]
struct HealthState {
    failures: u32,
    last_manual: Option<String>,
    cooldown_until: i64,
}

#[derive(Debug)]
struct NoticeDraft {
    kind: &'static str,
    title: String,
    body: String,
}

#[derive(Debug)]
struct CheckResult {
    state: HealthState,
    notice: Option<NoticeDraft>,
}

pub async fn run(
    config: DaemonConfig,
    api: MihomoApi,
    store: Arc<Mutex<SqliteStore>>,
    notices: Arc<Mutex<NoticeStore>>,
    last_error: Arc<Mutex<Option<String>>>,
    enabled: watch::Receiver<bool>,
    mut shutdown: watch::Receiver<bool>,
) {
    if !config.server_failover {
        info!("server failover disabled");
        return;
    }

    let interval = Duration::from_secs(config.server_health_interval_secs.max(5));
    let mut ticker = tokio::time::interval(interval);
    ticker.tick().await; // skip the immediate first tick
    let mut state = HealthState::default();

    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
        }
        if *shutdown.borrow() {
            break;
        }
        if !*enabled.borrow() {
            state = HealthState::default();
            continue;
        }

        let api = api.clone();
        let store = store.clone();
        let config = config.clone();
        let state_now = state.clone();
        let last_error = last_error.clone();
        let checked = tokio::task::spawn_blocking(move || {
            evaluate(&api, &store, &config, &last_error, state_now)
        })
        .await;

        match checked {
            Ok(result) => {
                state = result.state;
                if let Some(notice) = result.notice {
                    let at = Utc::now().timestamp();
                    let id = notices.lock().expect("notices").push(
                        notice.kind,
                        &notice.title,
                        &notice.body,
                        at,
                    );
                    info!(id, kind = notice.kind, body = %notice.body, "server notice");
                }
            }
            Err(err) => warn!(%err, "server health check task failed"),
        }
    }
}

fn evaluate(
    api: &MihomoApi,
    store: &Arc<Mutex<SqliteStore>>,
    config: &DaemonConfig,
    last_error: &Arc<Mutex<Option<String>>>,
    mut state: HealthState,
) -> CheckResult {
    let now = Utc::now().timestamp();
    let inactive = |state: HealthState| CheckResult {
        state,
        notice: None,
    };

    let configs = match api.configs() {
        Ok(value) => value,
        Err(_) => return inactive(state),
    };
    if configs.get("mode").and_then(Value::as_str) != Some("rule") {
        state.failures = 0;
        state.last_manual = None;
        return inactive(state);
    }

    let proxies = match api.proxies() {
        Ok(value) => value,
        Err(_) => return inactive(state),
    };
    let proxy = &proxies["proxies"]["proxy"];
    if proxy.get("now").and_then(Value::as_str) != Some("manual") {
        state.failures = 0;
        state.last_manual = None;
        return inactive(state);
    }
    let active = proxies["proxies"]["manual"]
        .get("now")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if active.is_empty() {
        state.failures = 0;
        return inactive(state);
    }

    // A user selection starts a fresh grace period. This prevents the first
    // health check from racing the click that selected the server.
    if state.last_manual.as_deref() != Some(active.as_str()) {
        state.last_manual = Some(active.clone());
        state.failures = 0;
        state.cooldown_until = now + config.server_manual_grace_secs.max(0);
        return inactive(state);
    }
    if now < state.cooldown_until {
        return inactive(state);
    }

    let delays = match api.force_health_check("manual") {
        Ok(value) => parse_delays(&value),
        Err(_) => return inactive(state),
    };

    // A successful health map contains the active server. If the map is
    // empty, mihomo is between restarts or every server failed; avoid
    // failing over on an API hiccup, but do count a genuinely empty map once
    // there are candidates from the automatic group.
    if delays.contains_key(&active) {
        state.failures = 0;
        if let Ok(mut slot) = last_error.lock() {
            *slot = None;
        }
        return inactive(state);
    }

    state.failures = state.failures.saturating_add(1);
    if state.failures < config.server_failover_failures.max(1) {
        return inactive(state);
    }

    let auto_all: Vec<String> = proxies["proxies"]["auto"]
        .get("all")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let candidate = auto_all
        .iter()
        .filter(|id| id.as_str() != active)
        .filter_map(|id| delays.get(id).map(|delay| (id, *delay)))
        .min_by_key(|(_, delay)| *delay)
        .map(|(id, delay)| (id.clone(), delay));

    // The user may have selected another server while the health check was
    // in flight. Re-read the selector before changing it.
    if let Ok(current) = api.proxies() {
        let current_manual = current["proxies"]["manual"]
            .get("now")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if current_manual != active {
            state.failures = 0;
            state.last_manual = Some(current_manual.to_string());
            state.cooldown_until = now + config.server_manual_grace_secs.max(0);
            return inactive(state);
        }
    }

    let names = server_names(store);
    let from = names
        .get(&active)
        .cloned()
        .unwrap_or_else(|| active.clone());

    if let Some((candidate, delay)) = candidate {
        if api.select_proxy("manual", &candidate).is_ok()
            && api.select_proxy("proxy", "manual").is_ok()
        {
            if let Ok(mut slot) = last_error.lock() {
                *slot = None;
            }
            let to = names
                .get(&candidate)
                .cloned()
                .unwrap_or_else(|| candidate.clone());
            state.failures = 0;
            state.last_manual = Some(candidate);
            state.cooldown_until = now + config.server_failover_cooldown_secs.max(0);
            return CheckResult {
                state,
                notice: Some(NoticeDraft {
                    kind: "server_failover",
                    title: "VPN Split · смена сервера".into(),
                    body: format!(
                        "Сервер «{from}» не отвечает. Принудительно переключено на «{to}» ({delay} мс)."
                    ),
                }),
            };
        }
        warn!(%active, %candidate, "failed to select failover server");
        state.cooldown_until = now + config.server_failover_cooldown_secs.max(0);
        return inactive(state);
    }

    state.failures = 0;
    state.cooldown_until = now + config.server_failover_cooldown_secs.max(0);
    CheckResult {
        state,
        notice: Some(NoticeDraft {
            kind: "server_failover_failed",
            title: "VPN Split · нет доступных серверов".into(),
            body: format!("Сервер «{from}» не отвечает, живых серверов для переключения нет."),
        }),
    }
}

fn parse_delays(value: &Value) -> HashMap<String, u64> {
    let mut out = HashMap::new();
    let Some(map) = value.as_object() else {
        return out;
    };
    for (id, delay) in map {
        if let Some(delay) = delay.as_u64() {
            if delay > 0 {
                out.insert(id.clone(), delay);
            }
        }
    }
    out
}

fn server_names(store: &Arc<Mutex<SqliteStore>>) -> HashMap<String, String> {
    store
        .lock()
        .ok()
        .and_then(|store| store.list_servers().ok())
        .map(|servers| {
            servers
                .into_iter()
                .map(|server| (server.id, server.display_name))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_delay_map() {
        let value = json!({"srv-a": 61, "srv-b": 0, "srv-c": "x"});
        let delays = parse_delays(&value);
        assert_eq!(delays.get("srv-a"), Some(&61));
        assert!(!delays.contains_key("srv-b"));
        assert!(!delays.contains_key("srv-c"));
    }
}
