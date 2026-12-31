use std::path::Path;
use std::time::Duration;

use anyhow::Context;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};

use vpnsplit_core::mihomo::{validate, MihomoPaths};

pub struct Supervisor {
    pub bin: std::path::PathBuf,
    pub paths: MihomoPaths,
}

impl Supervisor {
    pub fn new(bin: impl Into<std::path::PathBuf>, paths: MihomoPaths) -> Self {
        Self {
            bin: bin.into(),
            paths,
        }
    }

    /// Validate the generated config once before entering the restart loop.
    pub fn validate(&self) -> anyhow::Result<()> {
        validate(&self.bin, &self.paths).map_err(|e| anyhow::anyhow!("{e}"))
    }

    /// Spawn mihomo and supervise it. When `enabled` is false (e.g. daemon is
    /// in unconfigured idle mode), mihomo stays stopped until `enabled` flips
    /// back to true.
    pub async fn run(
        &self,
        log_tx: mpsc::Sender<String>,
        mut shutdown: watch::Receiver<bool>,
        mut restart: watch::Receiver<u64>,
        mut enabled: watch::Receiver<bool>,
    ) -> anyhow::Result<()> {
        'outer: loop {
            if *shutdown.borrow() {
                break;
            }
            if !*enabled.borrow() {
                info!("mihomo supervisor idle (awaiting configuration)");
                tokio::select! {
                    changed = enabled.changed() => {
                        if changed.is_err() {
                            break 'outer;
                        }
                        continue 'outer;
                    }
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() {
                            break 'outer;
                        }
                        continue 'outer;
                    }
                }
            }

            rotate_log(&self.paths.home.join("mihomo.log"));
            info!(bin = %self.bin.display(), "starting mihomo");
            let mut child = match Command::new(&self.bin)
                .arg("-d")
                .arg(&self.paths.home)
                .arg("-f")
                .arg(&self.paths.config)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .with_context(|| format!("spawn {}", self.bin.display()))
            {
                Ok(child) => child,
                Err(err) => {
                    error!(%err, "failed to spawn mihomo; retrying");
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(3)) => continue 'outer,
                        _ = shutdown.changed() => {
                            if *shutdown.borrow() {
                                break 'outer;
                            }
                            continue 'outer;
                        }
                        _ = enabled.changed() => continue 'outer,
                    }
                }
            };

            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let log_path = self.paths.home.join("mihomo.log");
            if let Some(stdout) = stdout {
                let tx = log_tx.clone();
                let path = log_path.clone();
                tokio::spawn(async move {
                    use std::io::Write;
                    let mut file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&path)
                        .ok();
                    let mut lines = BufReader::new(stdout).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Some(file) = file.as_mut() {
                            let _ = writeln!(file, "{line}");
                        }
                        let _ = tx.send(line).await;
                    }
                });
            }
            if let Some(stderr) = stderr {
                let tx = log_tx.clone();
                let path = log_path.clone();
                tokio::spawn(async move {
                    use std::io::Write;
                    let mut file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&path)
                        .ok();
                    let mut lines = BufReader::new(stderr).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Some(file) = file.as_mut() {
                            let _ = writeln!(file, "{line}");
                        }
                        let _ = tx.send(line).await;
                    }
                });
            }

            let status = tokio::select! {
                status = child.wait() => status,
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        let _ = child.kill().await;
                        break 'outer;
                    }
                    continue;
                }
                _ = enabled.changed() => {
                    if !*enabled.borrow() {
                        info!("stopping mihomo (daemon entering idle mode)");
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        continue 'outer;
                    }
                    continue;
                }
                _ = restart.changed() => {
                    info!("restarting mihomo");
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    continue 'outer;
                }
            };

            match status {
                Ok(status) => warn!(?status, "mihomo exited"),
                Err(err) => error!(%err, "mihomo wait failed"),
            }
            if *shutdown.borrow() {
                break;
            }
            if !*enabled.borrow() {
                continue;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        Ok(())
    }
}

fn rotate_log(path: &Path) {
    const MAX: u64 = 10 * 1024 * 1024;
    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    if metadata.len() <= MAX {
        return;
    }
    let backup = path.with_extension("log.1");
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::rename(path, backup);
}

/// Copy a geodata file into the mihomo home if it is missing.
pub fn ensure_geodata(paths: &MihomoPaths, source_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(&paths.home)?;
    for name in ["geoip.dat", "geosite.dat"] {
        let target = paths.home.join(name);
        if !target.exists() {
            let source = source_dir.join(name);
            if source.exists() {
                std::fs::copy(source, target)?;
            }
        }
    }
    Ok(())
}
