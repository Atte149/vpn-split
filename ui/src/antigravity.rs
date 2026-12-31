//! Async bridge to `vpnctl antigravity ...` for the GTK4 Antigravity Unlocker tab.

use std::path::PathBuf;
use std::process::Command;

use serde::Deserialize;

use crate::model::{ConnectionState, Status};

#[derive(Debug, Clone, Deserialize)]
pub struct AntigravitySnapshot {
    pub status: AntigravityStatus,
    pub routing: RoutingBinding,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AntigravityStatus {
    pub targets: Vec<TargetStatus>,
    pub legacy_env_present: bool,
    pub legacy_services_active: Vec<String>,
    #[serde(default)]
    pub legacy_hosts_present: bool,
    pub autopatch_enabled: bool,
    pub gate: GateTelemetry,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RoutingBinding {
    pub daemon_reachable: bool,
    pub app_enabled: bool,
    pub domains_pinned: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TargetStatus {
    pub path: String,
    pub kind: String,
    pub size_bytes: u64,
    pub state: String,
    pub ineligible_count: usize,
    pub inexigible_count: usize,
    pub legacy_proxy_var_count: usize,
    pub has_backup: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GateTelemetry {
    pub verdict: String,
    pub account: Option<String>,
    pub last_ok_stamp: Option<String>,
    pub last_refusal_stamp: Option<String>,
    pub ok_count: usize,
    pub refusal_count: usize,
    pub recent_events: Vec<GateLogEvent>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GateLogEvent {
    pub file: String,
    pub stamp: String,
    pub kind: String,
    pub line: String,
}

fn find_vpnctl() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        let local = PathBuf::from(home).join(".local/bin/vpnctl");
        if local.is_file() {
            return local;
        }
    }
    PathBuf::from("vpnctl")
}

async fn run_blocking<T, F>(task: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    let (tx, rx) = async_channel::bounded::<Result<T, String>>(1);
    std::thread::Builder::new()
        .name("vpnsplit-antigravity".into())
        .spawn(move || {
            let _ = tx.send_blocking(task());
        })
        .map_err(|e| e.to_string())?;
    rx.recv().await.map_err(|e| e.to_string())?
}

fn exec_vpnctl(args: &[&str]) -> Result<String, String> {
    let bin = find_vpnctl();
    let out = Command::new(&bin)
        .args(args)
        .output()
        .map_err(|e| format!("Не удалось запустить {}: {e}", bin.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("vpnctl завершился с кодом {:?}", out.status.code())
        } else {
            stderr
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub async fn fetch_status() -> Result<AntigravitySnapshot, String> {
    run_blocking(|| {
        let json_str = exec_vpnctl(&["antigravity", "status", "--lines", "25"])?;
        serde_json::from_str::<AntigravitySnapshot>(&json_str)
            .map_err(|e| format!("Ошибка разбора JSON от vpnctl: {e}"))
    })
    .await
}

pub async fn apply_patch() -> Result<AntigravitySnapshot, String> {
    run_blocking(|| {
        let _ = exec_vpnctl(&["antigravity", "patch"])?;
        let fresh = exec_vpnctl(&["antigravity", "status", "--lines", "25"])?;
        serde_json::from_str::<AntigravitySnapshot>(&fresh)
            .map_err(|e| format!("Ошибка разбора статуса: {e}"))
    })
    .await
}

pub async fn revert_patch() -> Result<AntigravitySnapshot, String> {
    run_blocking(|| {
        let _ = exec_vpnctl(&["antigravity", "unpatch"])?;
        let fresh = exec_vpnctl(&["antigravity", "status", "--lines", "25"])?;
        serde_json::from_str::<AntigravitySnapshot>(&fresh)
            .map_err(|e| format!("Ошибка разбора статуса: {e}"))
    })
    .await
}

pub async fn set_autopatch(enabled: bool) -> Result<(), String> {
    run_blocking(move || {
        let args: &[&str] = if enabled {
            &["--user", "enable", "--now", "vpn-split-antigravity.path"]
        } else {
            &["--user", "disable", "--now", "vpn-split-antigravity.path"]
        };
        let out = Command::new("systemctl")
            .args(args)
            .output()
            .map_err(|e| format!("systemctl: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        Ok(())
    })
    .await
}

pub async fn disable_legacy_services() -> Result<(), String> {
    run_blocking(|| {
        let _ = Command::new("systemctl")
            .args([
                "--user",
                "disable",
                "--now",
                "ag-unlocker-proxy.service",
                "ag-unlocker-watchdog.service",
            ])
            .status();
        let _ = Command::new("pkill")
            .args(["-f", "/.local/share/ag-unlocker/ag_unlocker"])
            .status();
        let _ = exec_vpnctl(&["antigravity", "patch"]);
        Ok(())
    })
    .await
}

pub fn format_report(snap: &AntigravitySnapshot, vpn: Option<&Status>) -> String {
    let mut out = String::new();
    out.push_str("VPN Split — отчёт Antigravity Unlocker\n");
    if let Some(st) = vpn {
        let conn = match st.connection {
            ConnectionState::Unconfigured => "не настроен",
            ConnectionState::Connected => "подключён",
            ConnectionState::Connecting => "подключение",
            ConnectionState::Reconnecting => "переподключение",
            ConnectionState::Stopping => "остановка",
            ConnectionState::Disconnected => "отключён",
            ConnectionState::Failed => "ошибка",
        };
        out.push_str(&format!(
            "VPN туннель: {conn}, сервер: {}, интерфейс: {}\n",
            st.server.as_deref().unwrap_or("—"),
            if st.tun_device.is_empty() { "—" } else { &st.tun_device }
        ));
    }
    out.push_str(&format!(
        "Маршрутизация vpn-split: приложение agy={}, gate-домены={}\n",
        if snap.routing.app_enabled { "вкл" } else { "выкл" },
        if snap.routing.domains_pinned { "закреплены" } else { "не закреплены" }
    ));
    out.push_str(&format!(
        "Автопатч по изменению файла: {}\n",
        if snap.status.autopatch_enabled { "вкл" } else { "выкл" }
    ));
    out.push_str(&format!(
        "Legacy окружение AG_LS_PROXY: {}, legacy сервисы: {}, legacy hosts-блок: {}\n",
        if snap.status.legacy_env_present { "присутствует" } else { "очищено" },
        if snap.status.legacy_services_active.is_empty() {
            "нет".to_string()
        } else {
            snap.status.legacy_services_active.join(", ")
        },
        if snap.status.legacy_hosts_present { "присутствует" } else { "нет" }
    ));
    for t in &snap.status.targets {
        out.push_str(&format!(
            "Цель {}: state={} ({} МБ, ineligible={}, inexigible={}, AG_LS_PROXY={})\n",
            t.path,
            t.state,
            t.size_bytes / (1024 * 1024),
            t.ineligible_count,
            t.inexigible_count,
            t.legacy_proxy_var_count
        ));
    }
    out.push_str(&format!(
        "Вердикт гейта: {}, ok={}, отказов 400/403={}, последний ok={}, последний отказ={}\n",
        snap.status.gate.verdict,
        snap.status.gate.ok_count,
        snap.status.gate.refusal_count,
        snap.status.gate.last_ok_stamp.as_deref().unwrap_or("—"),
        snap.status.gate.last_refusal_stamp.as_deref().unwrap_or("—"),
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vpnctl_antigravity_status_json() {
        let raw = r#"{
          "routing": {
            "daemon_reachable": true,
            "app_enabled": true,
            "domains_pinned": true
          },
          "status": {
            "autopatch_enabled": true,
            "legacy_env_present": false,
            "legacy_services_active": [],
            "legacy_hosts_present": false,
            "targets": [
              {
                "path": "/home/u/.local/bin/agy",
                "kind": "cli_binary",
                "size_bytes": 355177448,
                "state": "patched",
                "ineligible_count": 0,
                "inexigible_count": 30,
                "legacy_proxy_var_count": 0,
                "has_backup": false
              }
            ],
            "gate": {
              "verdict": "working",
              "account": "user@example.com",
              "last_ok_stamp": "1217 02:38:41",
              "last_refusal_stamp": null,
              "ok_count": 44,
              "refusal_count": 0,
              "recent_events": []
            }
          }
        }"#;
        let parsed: AntigravitySnapshot = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.status.gate.verdict, "working");
        assert!(parsed.routing.domains_pinned);
        assert!(!parsed.status.legacy_hosts_present);
        assert_eq!(parsed.status.targets.len(), 1);
    }
}
