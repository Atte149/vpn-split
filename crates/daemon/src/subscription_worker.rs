use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{watch, Notify};
use tracing::{info, warn};

use vpnsplit_core::learning::SqliteStore;
use vpnsplit_core::mihomo::{write_servers, MihomoApi, MihomoDnsResolver, MihomoPaths};
use vpnsplit_core::paths::DaemonPaths;
use vpnsplit_core::subscription::{self, Subscription, SubscriptionHeaders};

use crate::config::DaemonConfig;
use crate::subscription_info;

/// Refresh the subscription every `subscription_refresh_hours`, update the
/// server provider in-place and force a health check. Also performs the
/// initial health check once mihomo's API is ready.
pub async fn run(
    config: DaemonConfig,
    paths: DaemonPaths,
    mihomo_paths: MihomoPaths,
    api: MihomoApi,
    store: Arc<Mutex<SqliteStore>>,
    refresh: Arc<Notify>,
    mut shutdown: watch::Receiver<bool>,
) {
    let api_boot = api.clone();
    let _ = tokio::task::spawn_blocking(move || {
        if api_boot.wait_ready(Duration::from_secs(2)) {
            let _ = api_boot.force_health_check("auto");
        }
    })
    .await;

    if config.subscription_url.is_empty() {
        info!("subscription refresh disabled (empty URL)");
        return;
    }

    let period = Duration::from_secs(config.subscription_refresh_hours.max(1) * 3600);
    let mut interval = tokio::time::interval(period);
    interval.tick().await; // first tick is immediate; skip it
    let mut first = true;

    loop {
        if first {
            first = false;
            // Give mihomo a moment to come up, then refresh through its DNS.
            // The startup fetch may have used a poisoned system resolver.
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(6)) => {}
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
        } else {
            tokio::select! {
                _ = interval.tick() => {}
                _ = refresh.notified() => {}
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
        }

        if *shutdown.borrow() {
            break;
        }

        let url = config.subscription_url.clone();
        let hwid = if config.hwid.is_empty() {
            std::fs::read_to_string(paths.device_id())
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        } else {
            config.hwid.clone()
        };
        let headers = SubscriptionHeaders {
            hwid,
            ..SubscriptionHeaders::default()
        };
        let resolver_api = api.clone();
        let fetched = tokio::task::spawn_blocking(move || {
            subscription::fetch_with_resolver(
                &url,
                &headers,
                MihomoDnsResolver::new(resolver_api),
            )
            .or_else(|err| {
                warn!(%err, "subscription fetch through mihomo DNS failed; retrying with system DNS");
                subscription::fetch(&url, &headers)
            })
        })
        .await;
        let sub = match fetched {
            Ok(Ok(sub)) => sub,
            Ok(Err(err)) => {
                warn!(%err, "subscription refresh failed; keeping current servers");
                continue;
            }
            Err(err) => {
                warn!(%err, "subscription refresh task failed");
                continue;
            }
        };

        if sub.servers.is_empty() {
            warn!("subscription refresh returned no servers; keeping current");
            continue;
        }

        persist_subscription(&paths, &mihomo_paths, &store, &sub, &api, &config.subscription_url)
            .await;
    }
}

async fn persist_subscription(
    paths: &DaemonPaths,
    mihomo_paths: &MihomoPaths,
    store: &Arc<Mutex<SqliteStore>>,
    sub: &Subscription,
    api: &MihomoApi,
    url: &str,
) {
    if let Err(err) = std::fs::write(paths.subscription_cache(), &sub.raw_body) {
        warn!(%err, "failed to update subscription cache");
    }
    if let Err(err) = subscription_info::write(paths, sub, url) {
        warn!(%err, "failed to update subscription info");
    }
    if let Err(err) = write_servers(&mihomo_paths.servers, &sub.servers) {
        warn!(%err, "failed to write servers provider");
        return;
    }
    {
        let store = store.lock().expect("store");
        for server in &sub.servers {
            if let Err(err) = store.upsert_server(server) {
                warn!(%err, "failed to update server metadata");
            }
        }
    }
    let api = api.clone();
    let result = tokio::task::spawn_blocking(move || {
        api.update_proxy_provider("servers")?;
        api.force_health_check("auto")?;
        Ok::<_, vpnsplit_core::mihomo::api::ApiError>(())
    })
    .await;
    match result {
        Ok(Ok(())) => info!(servers = sub.servers.len(), "subscription refreshed"),
        Ok(Err(err)) => warn!(%err, "provider reload failed"),
        Err(err) => warn!(%err, "provider reload task failed"),
    }
}
