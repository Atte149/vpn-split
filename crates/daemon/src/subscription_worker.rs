use std::path::PathBuf;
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

/// Refresh the subscription periodically and on-demand via `refresh`. Reads the
/// latest `DaemonConfig` on every cycle so URL/HWID/profile changes made
/// through the UI apply without restarting the daemon process.
#[allow(clippy::too_many_arguments)]
pub async fn run(
    config_path: PathBuf,
    paths: DaemonPaths,
    mihomo_paths: MihomoPaths,
    api: MihomoApi,
    store: Arc<Mutex<SqliteStore>>,
    refresh: Arc<Notify>,
    enabled: watch::Receiver<bool>,
    mut shutdown: watch::Receiver<bool>,
) {
    let api_boot = api.clone();
    if *enabled.borrow() {
        let _ = tokio::task::spawn_blocking(move || {
            if api_boot.wait_ready(Duration::from_secs(2)) {
                let _ = api_boot.force_health_check("auto");
            }
        })
        .await;
    }

    let mut first = true;

    loop {
        if first {
            first = false;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(6)) => {}
                _ = refresh.notified() => {}
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
        } else {
            let period_secs = DaemonConfig::load(&config_path)
                .map(|c| c.subscription_refresh_hours.max(1) * 3600)
                .unwrap_or(6 * 3600);
            let sleep = tokio::time::sleep(Duration::from_secs(period_secs));
            tokio::pin!(sleep);
            tokio::select! {
                _ = &mut sleep => {}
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

        let config = match DaemonConfig::load(&config_path) {
            Ok(config) => config,
            Err(err) => {
                warn!(%err, "subscription refresh failed to read config");
                continue;
            }
        };
        if config.subscription_url.trim().is_empty() {
            continue;
        }

        let url = config.subscription_url.clone();
        let hwid = if config.hwid.is_empty() {
            std::fs::read_to_string(paths.device_id())
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        } else {
            config.hwid.clone()
        };
        let headers = {
            let custom_ua = (!config.subscription_user_agent.trim().is_empty())
                .then_some(config.subscription_user_agent.as_str());
            SubscriptionHeaders::for_profile(config.subscription_profile, hwid, custom_ua)
        };
        let resolver_api = api.clone();
        let use_mihomo_dns = *enabled.borrow();
        let fetched = tokio::task::spawn_blocking(move || {
            if use_mihomo_dns {
                subscription::fetch_with_resolver(
                    &url,
                    &headers,
                    MihomoDnsResolver::new(resolver_api),
                )
                .or_else(|err| {
                    warn!(%err, "subscription fetch through mihomo DNS failed; retrying with system DNS");
                    subscription::fetch(&url, &headers)
                })
            } else {
                subscription::fetch(&url, &headers)
            }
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

        let mihomo_running = *enabled.borrow();
        persist_subscription(
            &paths,
            &mihomo_paths,
            &store,
            &sub,
            &api,
            &config.subscription_url,
            mihomo_running,
        )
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
    mihomo_running: bool,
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
        let _ = store.clear_servers();
        for server in &sub.servers {
            if let Err(err) = store.upsert_server(server) {
                warn!(%err, "failed to update server metadata");
            }
        }
    }
    if !mihomo_running {
        info!(servers = sub.servers.len(), "subscription cached");
        return;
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
