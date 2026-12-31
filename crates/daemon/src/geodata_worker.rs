//! Periodic and on-demand GeoData (`geoip.dat` / `geosite.dat`) auto-updater.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{watch, Notify};
use tracing::{info, warn};

use vpnsplit_core::mihomo::{MihomoApi, MihomoDnsResolver, MihomoPaths};

use crate::config::DaemonConfig;

const MIN_GEODATA_BYTES: u64 = 100 * 1024;

pub async fn run(
    config_path: PathBuf,
    mihomo_paths: MihomoPaths,
    api: MihomoApi,
    refresh: Arc<Notify>,
    enabled: watch::Receiver<bool>,
    restart: watch::Sender<u64>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        let period_secs = DaemonConfig::load(&config_path)
            .map(|c| c.geodata_update_hours.max(1) * 3600)
            .unwrap_or(168 * 3600);
        let wait = tokio::time::sleep(Duration::from_secs(period_secs));
        tokio::pin!(wait);

        let manual = tokio::select! {
            _ = &mut wait => false,
            _ = refresh.notified() => true,
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
                continue;
            }
        };
        if *shutdown.borrow() {
            break;
        }

        let config = match DaemonConfig::load(&config_path) {
            Ok(c) => c,
            Err(err) => {
                warn!(%err, "geodata updater failed to read config");
                continue;
            }
        };
        if !manual && !config.geodata_auto_update {
            continue;
        }

        let home = mihomo_paths.home.clone();
        let geoip_url = config.geodata_geoip_url.clone();
        let geosite_url = config.geodata_geosite_url.clone();
        let resolver_api = api.clone();
        let is_running = *enabled.borrow();

        let result = tokio::task::spawn_blocking(move || {
            update_all(
                &home,
                &geoip_url,
                &geosite_url,
                is_running.then_some(resolver_api),
            )
        })
        .await;

        match result {
            Ok(Ok(updated)) if updated > 0 => {
                info!(updated, "geodata files updated");
                if *enabled.borrow() {
                    let next = restart.borrow().wrapping_add(1);
                    let _ = restart.send(next);
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(err)) => warn!(%err, "geodata update failed; keeping existing files"),
            Err(err) => warn!(%err, "geodata update task failed"),
        }
    }
}

pub fn update_all(
    target_dir: &Path,
    geoip_url: &str,
    geosite_url: &str,
    resolver_api: Option<MihomoApi>,
) -> anyhow::Result<usize> {
    std::fs::create_dir_all(target_dir)?;
    let mut updated = 0;
    for (name, url) in [("geoip.dat", geoip_url), ("geosite.dat", geosite_url)] {
        if url.trim().is_empty() {
            continue;
        }
        download_atomic(url.trim(), &target_dir.join(name), resolver_api.clone())?;
        updated += 1;
    }
    Ok(updated)
}

fn download_atomic(
    url: &str,
    target: &Path,
    resolver_api: Option<MihomoApi>,
) -> anyhow::Result<()> {
    let bytes = fetch_bytes(url, resolver_api.clone()).or_else(|err| {
        if resolver_api.is_some() {
            warn!(%err, %url, "geodata fetch via mihomo DNS failed; retrying with system DNS");
            fetch_bytes(url, None)
        } else {
            Err(err)
        }
    })?;
    if (bytes.len() as u64) < MIN_GEODATA_BYTES {
        anyhow::bail!(
            "downloaded {} is too small ({} bytes < {MIN_GEODATA_BYTES})",
            target.display(),
            bytes.len()
        );
    }
    let tmp = target.with_extension("dat.tmp");
    std::fs::write(&tmp, &bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, target)?;
    Ok(())
}

fn fetch_bytes(url: &str, resolver_api: Option<MihomoApi>) -> anyhow::Result<Vec<u8>> {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60));
    if let Some(api) = resolver_api {
        builder = builder.resolver(MihomoDnsResolver::new(api));
    }
    let agent = builder.build();
    let resp = agent
        .get(url)
        .set("User-Agent", "vpn-split/geodata-updater")
        .call()?;
    let mut buf = Vec::new();
    resp.into_reader()
        .take(128 * 1024 * 1024)
        .read_to_end(&mut buf)?;
    Ok(buf)
}
