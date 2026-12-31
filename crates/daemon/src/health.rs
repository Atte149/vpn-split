use std::path::Path;
use std::time::Duration;

use tokio::sync::watch;
use tracing::{info, warn};

use vpnsplit_core::mihomo::MihomoApi;

/// Watch mihomo's API and the TUN device. Three consecutive failures trigger
/// a supervised restart; the restart loop in `supervisor` recreates TUN and
/// its routes. Does nothing while `enabled` is false.
pub async fn run(
    api: MihomoApi,
    tun_device: Option<String>,
    mut shutdown: watch::Receiver<bool>,
    restart: watch::Sender<u64>,
    enabled: watch::Receiver<bool>,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(15));
    interval.tick().await; // consume the immediate first tick; give mihomo time to start
    let mut failures = 0u32;

    loop {
        tokio::select! {
            _ = interval.tick() => {}
            _ = shutdown.changed() => break,
        }
        if *shutdown.borrow() {
            break;
        }
        if !*enabled.borrow() {
            failures = 0;
            continue;
        }

        let api_ok = api.version().is_ok();
        let tun_ok = tun_device
            .as_ref()
            .map(|name| Path::new("/sys/class/net").join(name).exists())
            .unwrap_or(true);

        if api_ok && tun_ok {
            if failures > 0 {
                info!("health restored");
            }
            failures = 0;
            continue;
        }

        failures += 1;
        warn!(api_ok, tun_ok, failures, "mihomo health check failed");
        if failures >= 3 {
            let next = restart.borrow().wrapping_add(1);
            let _ = restart.send(next);
            failures = 0;
        }
    }
}
