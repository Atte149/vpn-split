//! Application entry point: AdwApplication, CSS, tray lifecycle and client.
//!
//! The VPN daemon is a separate system service. Closing the window only hides
//! this client when a StatusNotifierItem is available; the tunnel keeps
//! running. "Quit" exits the client only.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use gtk::glib;

use crate::client::{DaemonClient, UnixSocketDaemonClient};
use crate::mock::MockDaemonClient;
use crate::model::APP_ID;
use crate::tray::{self, TrayAction};
use crate::ui;

const STYLE: &str = include_str!("../resources/style.css");

pub fn run() -> glib::ExitCode {
    let start_minimized = Rc::new(Cell::new(std::env::args().any(|arg| arg == "--minimized")));
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    app.connect_startup(|_| load_css());

    let window_slot: Rc<RefCell<Option<adw::ApplicationWindow>>> = Rc::new(RefCell::new(None));
    let tray_started = Rc::new(Cell::new(false));
    let tray_available = Rc::new(Cell::new(false));
    let first_launch = Rc::new(Cell::new(true));
    let (tray_tx, tray_rx) = async_channel::unbounded::<TrayAction>();

    {
        let first = first_launch.clone();
        let minimized = start_minimized.clone();
        app.connect_command_line(move |app, cmdline| {
            if first.get() {
                let args = cmdline.arguments();
                if args.iter().any(|a| a.to_string_lossy() == "--minimized") {
                    minimized.set(true);
                }
            }
            app.activate();
            glib::ExitCode::SUCCESS
        });
    }

    {
        let quit_action = gio::SimpleAction::new("quit", None);
        let quit_app = app.clone();
        quit_action.connect_activate(move |_, _| quit_app.quit());
        app.add_action(&quit_action);
        app.set_accels_for_action("app.quit", &["<Control>q"]);

        let close_action = gio::SimpleAction::new("close", None);
        let close_slot = window_slot.clone();
        close_action.connect_activate(move |_, _| {
            if let Some(window) = close_slot.borrow().as_ref() {
                window.close();
            }
        });
        app.add_action(&close_action);
        app.set_accels_for_action("app.close", &["<Control>w"]);
    }

    app.connect_activate(move |app| {
        if let Some(window) = window_slot.borrow().as_ref() {
            window.present();
            return;
        }

        let client = build_client();
        let window = ui::window::build(app, client.clone());
        let is_first = first_launch.replace(false);
        if !(start_minimized.get() && is_first) {
            window.present();
        }
        *window_slot.borrow_mut() = Some(window.clone());

        if !tray_started.get() {
            tray_started.set(true);
            let available = tray::spawn(tray_tx.clone());
            tray_available.set(available);
            if !available {
                notify(
                    app,
                    "VPN Split",
                    "Трей недоступен. Включите расширение AppIndicator; окно будет закрываться как обычно.",
                );
            }
        }

        {
            let tray_available = tray_available.clone();
            window.connect_close_request(move |window| {
                if tray_available.get() {
                    window.set_visible(false);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
        }

        let actions_app = app.clone();
        let actions_client = client.clone();
        let actions_window = window.clone();
        let actions_rx = tray_rx.clone();
        glib::MainContext::default().spawn_local(async move {
            while let Ok(action) = actions_rx.recv().await {
                match action {
                    TrayAction::Open => {
                        actions_window.present();
                    }
                    TrayAction::Toggle => {
                        let client = actions_client.clone();
                        let app = actions_app.clone();
                        glib::MainContext::default().spawn_local(async move {
                            match client.status().await {
                                Ok(status) if status.connection.is_connected() => {
                                    match client.disconnect().await {
                                        Ok(()) => notify(&app, "VPN Split", "VPN отключён"),
                                        Err(error) => notify(
                                            &app,
                                            "VPN Split",
                                            &format!("Не удалось отключить VPN: {error}"),
                                        ),
                                    }
                                }
                                Ok(status)
                                    if matches!(
                                        status.connection,
                                        crate::model::ConnectionState::Disconnected
                                            | crate::model::ConnectionState::Failed
                                    ) =>
                                {
                                    match client.connect().await {
                                        Ok(()) => notify(&app, "VPN Split", "VPN подключён"),
                                        Err(error) => notify(
                                            &app,
                                            "VPN Split",
                                            &format!("Не удалось подключить VPN: {error}"),
                                        ),
                                    }
                                }
                                Ok(_) => {
                                    // Connecting/reconnecting: the next tray poll
                                    // will show the final state.
                                }
                                Err(error) => notify(
                                    &app,
                                    "VPN Split",
                                    &format!("Сервис недоступен: {error}"),
                                ),
                            }
                        });
                    }
                    TrayAction::Notify { title, body } => {
                        notify(&actions_app, &title, &body);
                    }
                    TrayAction::SelectServer { id, name } => {
                        let client = actions_client.clone();
                        let app = actions_app.clone();
                        glib::MainContext::default().spawn_local(async move {
                            let result = if id == "auto" {
                                client.set_server_group("auto").await
                            } else {
                                client.select_server(&id).await
                            };
                            match result {
                                Ok(()) => notify(&app, "VPN Split", &format!("Сервер: {name}")),
                                Err(error) => notify(
                                    &app,
                                    "VPN Split",
                                    &format!("Не удалось сменить сервер: {error}"),
                                ),
                            }
                        });
                    }
                    TrayAction::Reload => {
                        let client = actions_client.clone();
                        let app = actions_app.clone();
                        glib::MainContext::default().spawn_local(async move {
                            match client.reload_core().await {
                                Ok(()) => notify(&app, "VPN Split", "Ядро перезагружено"),
                                Err(error) => notify(
                                    &app,
                                    "VPN Split",
                                    &format!("Не удалось перезагрузить ядро: {error}"),
                                ),
                            }
                        });
                    }
                    TrayAction::Quit => {
                        actions_app.quit();
                        break;
                    }
                }
            }
        });
    });

    app.run()
}

fn notify(app: &adw::Application, title: &str, body: &str) {
    let notification = gio::Notification::new(title);
    notification.set_body(Some(body));
    app.send_notification(None, &notification);
}

fn load_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(STYLE);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// VPNSPLIT_CLIENT=mock or unix (default).
/// VPNSPLIT_MOCK=fail makes the mock reject every call, which is handy when
/// checking the error banner and the empty states.
fn build_client() -> Rc<dyn DaemonClient> {
    let mode = std::env::var("VPNSPLIT_CLIENT").unwrap_or_else(|_| "unix".to_string());
    if mode.eq_ignore_ascii_case("unix") {
        Rc::new(UnixSocketDaemonClient::from_env())
    } else if std::env::var("VPNSPLIT_MOCK")
        .map(|value| value.eq_ignore_ascii_case("fail"))
        .unwrap_or(false)
    {
        Rc::new(MockDaemonClient::broken())
    } else {
        Rc::new(MockDaemonClient::new())
    }
}
