//! StatusNotifierItem tray. The VPN daemon is independent of this process;
//! the tray only keeps the GTK client alive so the window can be reopened and
//! the tunnel can be toggled without launching the app again.

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{MenuItem, StandardItem, SubMenu};
use ksni::{ToolTip, Tray};
use serde_json::{json, Value};

use crate::client::do_call;
use crate::model::DEFAULT_SOCKET;

#[derive(Debug, Clone)]
pub enum TrayAction {
    Open,
    Toggle,
    Reload,
    SelectServer { id: String, name: String },
    Notify { title: String, body: String },
    Quit,
}

#[derive(Debug, Clone, Default)]
struct TrayServer {
    id: String,
    name: String,
    latency_ms: Option<u32>,
    selected: bool,
}

#[derive(Debug, Clone, Default)]
struct TraySnapshot {
    connection: String,
    server: Option<String>,
    server_group: Option<String>,
    latency_ms: Option<u32>,
    service_active: bool,
    servers: Vec<TrayServer>,
}

impl TraySnapshot {
    fn stopped() -> Self {
        Self {
            connection: "stopped".into(),
            service_active: false,
            ..Self::default()
        }
    }

    fn status_line(&self) -> String {
        if !self.service_active {
            return "VPN выключен".into();
        }
        match self.connection.as_str() {
            "connected" => {
                let mut line = String::from("Подключено");
                if let Some(server) = &self.server {
                    line.push_str(" · ");
                    line.push_str(server);
                }
                if let Some(latency) = self.latency_ms {
                    line.push_str(&format!(" · {latency} мс"));
                }
                line
            }
            "connecting" | "reconnecting" => "Подключение…".into(),
            "failed" => "Ошибка подключения".into(),
            _ => "Отключено".into(),
        }
    }

    fn is_connected(&self) -> bool {
        self.service_active && self.connection == "connected"
    }

    fn is_busy(&self) -> bool {
        self.service_active && matches!(self.connection.as_str(), "connecting" | "reconnecting")
    }

    fn toggle_label(&self) -> &'static str {
        if !self.service_active {
            "Включить VPN"
        } else if self.is_connected() {
            "Отключить VPN"
        } else if self.is_busy() {
            "Подключение…"
        } else {
            "Включить VPN"
        }
    }

    fn icon_name(&self) -> &'static str {
        if !self.service_active {
            return "network-offline-symbolic";
        }
        match self.connection.as_str() {
            "connected" => "network-vpn-symbolic",
            "connecting" | "reconnecting" => "network-vpn-acquiring-symbolic",
            "failed" => "dialog-warning-symbolic",
            _ => "network-offline-symbolic",
        }
    }

    fn tooltip(&self) -> String {
        if !self.service_active {
            return "VPN Split\nСервис остановлен".into();
        }
        let mut lines = vec!["VPN Split".to_string(), self.status_line()];
        if let Some(server) = &self.server {
            lines.push(server.clone());
        }
        lines.join("\n")
    }
}

struct VpnTray {
    state: Arc<Mutex<TraySnapshot>>,
    actions: async_channel::Sender<TrayAction>,
}

impl VpnTray {
    fn send(&self, action: TrayAction) {
        let _ = self.actions.send_blocking(action);
    }

    fn snapshot(&self) -> TraySnapshot {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default()
    }
}

impl Tray for VpnTray {
    const MENU_ON_ACTIVATE: bool = false;

    fn id(&self) -> String {
        "vpn-split-ui".into()
    }

    fn title(&self) -> String {
        "VPN Split".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::SystemServices
    }

    fn status(&self) -> ksni::Status {
        let snapshot = self.snapshot();
        if snapshot.is_connected() || snapshot.is_busy() {
            ksni::Status::Active
        } else {
            ksni::Status::Passive
        }
    }

    fn icon_name(&self) -> String {
        self.snapshot().icon_name().into()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "VPN Split".into(),
            description: self.snapshot().tooltip(),
            ..ToolTip::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayAction::Open);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let snapshot = self.snapshot();
        let toggle_enabled = !snapshot.is_busy();
        let mut menu = vec![
            StandardItem {
                label: "Открыть VPN Split".into(),
                icon_name: "window-new-symbolic".into(),
                activate: Box::new(|tray: &mut Self| tray.send(TrayAction::Open)),
                ..StandardItem::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: snapshot.status_line(),
                enabled: false,
                ..StandardItem::default()
            }
            .into(),
            StandardItem {
                label: snapshot.toggle_label().into(),
                enabled: toggle_enabled,
                icon_name: if snapshot.is_connected() {
                    "network-offline-symbolic".into()
                } else {
                    "network-vpn-symbolic".into()
                },
                activate: Box::new(|tray: &mut Self| tray.send(TrayAction::Toggle)),
                ..StandardItem::default()
            }
            .into(),
        ];

        let mut servers = snapshot.servers.clone();
        servers.sort_by_key(|server| server.latency_ms.unwrap_or(u32::MAX));
        let mut server_menu: Vec<MenuItem<Self>> = vec![StandardItem {
            label: "Автовыбор".into(),
            icon_name: if snapshot.server_group.as_deref() == Some("auto") {
                "object-select-symbolic".into()
            } else {
                String::new()
            },
            activate: Box::new(|tray: &mut Self| {
                tray.send(TrayAction::SelectServer {
                    id: "auto".into(),
                    name: "Автовыбор".into(),
                });
            }),
            ..StandardItem::default()
        }
        .into()];
        if servers.is_empty() {
            server_menu.push(
                StandardItem {
                    label: "Нет данных о серверах".into(),
                    enabled: false,
                    ..StandardItem::default()
                }
                .into(),
            );
        } else {
            server_menu.extend(servers.into_iter().take(5).map(|server| {
                let id = server.id.clone();
                let name = server.name.clone();
                let label = match server.latency_ms {
                    Some(latency) => format!("{} — {} мс", server.name, latency),
                    None => server.name.clone(),
                };
                StandardItem {
                    label,
                    icon_name: if snapshot.server_group.as_deref() == Some("manual")
                        && server.selected
                    {
                        "object-select-symbolic".into()
                    } else {
                        String::new()
                    },
                    activate: Box::new(move |tray: &mut Self| {
                        tray.send(TrayAction::SelectServer {
                            id: id.clone(),
                            name: name.clone(),
                        });
                    }),
                    ..StandardItem::default()
                }
                .into()
            }));
        }
        menu.push(
            SubMenu {
                label: "Сервер (топ-5)".into(),
                icon_name: "network-server-symbolic".into(),
                submenu: server_menu,
                ..SubMenu::default()
            }
            .into(),
        );
        menu.push(
            StandardItem {
                label: "Перезагрузить ядро".into(),
                icon_name: "view-refresh-symbolic".into(),
                enabled: snapshot.service_active,
                activate: Box::new(|tray: &mut Self| tray.send(TrayAction::Reload)),
                ..StandardItem::default()
            }
            .into(),
        );
        menu.push(MenuItem::Separator);
        menu.push(
            StandardItem {
                label: "Выход из клиента".into(),
                icon_name: "application-exit-symbolic".into(),
                activate: Box::new(|tray: &mut Self| tray.send(TrayAction::Quit)),
                ..StandardItem::default()
            }
            .into(),
        );
        menu
    }
}

pub fn spawn(actions: async_channel::Sender<TrayAction>) -> bool {
    let state = Arc::new(Mutex::new(TraySnapshot::default()));
    let poll_actions = actions.clone();
    let tray = VpnTray {
        state: state.clone(),
        actions,
    };
    let Ok(handle) = tray.spawn() else {
        return false;
    };
    let poll_handle = handle.clone();
    if thread::Builder::new()
        .name("vpn-split-tray".into())
        .spawn(move || poll_loop(state, poll_handle, poll_actions))
        .is_err()
    {
        let _ = handle.shutdown().wait();
        return false;
    }
    true
}

fn poll_loop(
    state: Arc<Mutex<TraySnapshot>>,
    handle: Handle<VpnTray>,
    actions: async_channel::Sender<TrayAction>,
) {
    let socket = PathBuf::from(
        std::env::var("VPNSPLIT_SOCKET").unwrap_or_else(|_| DEFAULT_SOCKET.to_string()),
    );
    let mut tick = 0u64;
    let mut servers: Vec<TrayServer> = Vec::new();
    let mut seen_notice: Option<u64> = None;

    loop {
        if handle.is_closed() {
            break;
        }
        let service_active = service_active();
        let mut snapshot = if service_active {
            fetch_status(&socket).unwrap_or_else(|| TraySnapshot {
                connection: "failed".into(),
                service_active: true,
                ..TraySnapshot::default()
            })
        } else {
            TraySnapshot::stopped()
        };
        snapshot.service_active = service_active;

        if service_active && tick % 3 == 0 {
            servers = fetch_servers(&socket).unwrap_or_default();
        }
        snapshot.servers = if service_active {
            servers.clone()
        } else {
            Vec::new()
        };

        if service_active {
            if seen_notice.is_none() {
                if let Some((last_id, _)) = fetch_notices(&socket, None) {
                    seen_notice = Some(last_id);
                }
            } else if let Some((last_id, notices)) = fetch_notices(&socket, seen_notice) {
                for (title, body) in notices {
                    let _ = actions.send_blocking(TrayAction::Notify { title, body });
                }
                seen_notice = Some(last_id);
            }
        } else {
            seen_notice = None;
        }

        if let Ok(mut current) = state.lock() {
            *current = snapshot;
        }
        let _ = handle.update(|_| {});
        tick = tick.wrapping_add(1);
        thread::sleep(Duration::from_secs(2));
    }
}

fn service_active() -> bool {
    match Command::new("systemctl")
        .args(["is-active", "--quiet", "vpn-split.service"])
        .status()
    {
        Ok(status) => status.success(),
        Err(_) => true,
    }
}

fn call(socket: &PathBuf, command: Value) -> Option<Value> {
    do_call(socket, None, Duration::from_secs(8), command).ok()
}

fn fetch_status(socket: &PathBuf) -> Option<TraySnapshot> {
    let data = call(socket, json!({ "cmd": "ui_status" }))?;
    Some(TraySnapshot {
        connection: data
            .get("connection")
            .and_then(Value::as_str)
            .unwrap_or("failed")
            .to_string(),
        server: data
            .get("server")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        server_group: data
            .get("server_group")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        latency_ms: data
            .get("latency_ms")
            .and_then(Value::as_u64)
            .map(|value| value as u32),
        service_active: true,
        servers: Vec::new(),
    })
}

fn fetch_notices(
    socket: &PathBuf,
    after: Option<u64>,
) -> Option<(u64, Vec<(String, String)>)> {
    let mut command = json!({ "cmd": "notifications" });
    if let Some(after) = after {
        command["after"] = json!(after);
    }
    let data = call(socket, command)?;
    let last_id = data.get("last_id").and_then(Value::as_u64).unwrap_or(0);
    let notices = data
        .get("notices")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|notice| {
                    Some((
                        notice.get("title")?.as_str()?.to_string(),
                        notice.get("body")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Some((last_id, notices))
}

fn fetch_servers(socket: &PathBuf) -> Option<Vec<TrayServer>> {
    let data = call(socket, json!({ "cmd": "servers_list" }))?;
    let servers = data.get("servers").and_then(Value::as_array)?;
    let mut out = Vec::new();
    for server in servers {
        let id = server.get("id").and_then(Value::as_str)?.to_string();
        let name = server
            .get("display_name")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_string();
        let runtime = server.get("runtime");
        let alive = runtime
            .and_then(|runtime| runtime.get("alive"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !alive {
            continue;
        }
        let latency_ms = runtime
            .and_then(|runtime| runtime.get("history"))
            .and_then(Value::as_array)
            .and_then(|history| history.last())
            .and_then(|entry| entry.get("delay"))
            .and_then(Value::as_u64)
            .filter(|delay| *delay > 0)
            .map(|delay| delay as u32);
        out.push(TrayServer {
            id,
            name,
            latency_ms,
            selected: server
                .get("selected")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        });
    }
    out.sort_by_key(|server| server.latency_ms.unwrap_or(u32::MAX));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected() -> TraySnapshot {
        TraySnapshot {
            connection: "connected".into(),
            server: Some("Швеция".into()),
            server_group: Some("auto".into()),
            latency_ms: Some(61),
            service_active: true,
            servers: Vec::new(),
        }
    }

    #[test]
    fn status_line_includes_server_and_latency() {
        assert_eq!(connected().status_line(), "Подключено · Швеция · 61 мс");
        assert_eq!(TraySnapshot::stopped().status_line(), "VPN выключен");
    }

    #[test]
    fn toggle_label_tracks_state() {
        assert_eq!(connected().toggle_label(), "Отключить VPN");
        assert_eq!(TraySnapshot::stopped().toggle_label(), "Включить VPN");
    }

    #[test]
    fn icon_changes_with_state() {
        assert_eq!(connected().icon_name(), "network-vpn-symbolic");
        assert_eq!(TraySnapshot::stopped().icon_name(), "network-offline-symbolic");
    }
}
