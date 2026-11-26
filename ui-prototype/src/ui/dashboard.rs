//! Dashboard: connection state, traffic counters and leak protection.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::model::{format_bytes, format_duration, format_rate};
use crate::ui::widgets::{self, PageShell};
use crate::ui::{Ctx, Page};

pub fn build(ctx: Ctx) -> Page {
    let shell = PageShell::new(
        "network-vpn-symbolic",
        "Нет связи с vpnsplitd",
        "Управляющий сокет /run/vpn-split/control.sock не отвечает.",
    );
    let reload_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let suppress = Rc::new(Cell::new(false));

    let retry = shell.action_button("Запустить службу");
    {
        let slot = reload_slot.clone();
        let ctx = ctx.clone();
        retry.connect_clicked(move |_| {
            ctx.notify("Запускаю vpn-split.service…");
            std::thread::spawn(|| {
                let _ = crate::service::start_service();
            });
            let slot = slot.clone();
            gtk::glib::timeout_add_seconds_local_once(3, move || {
                if let Some(reload) = slot.borrow().clone() {
                    reload();
                }
            });
        });
    }

    // Hero row -------------------------------------------------------------
    let hero_icon = gtk::Image::from_icon_name("network-vpn-symbolic");
    hero_icon.set_pixel_size(44);
    hero_icon.add_css_class("hero-icon");
    hero_icon.set_valign(gtk::Align::Center);

    let hero_title = gtk::Label::new(Some("Отключено"));
    hero_title.add_css_class("hero-title");
    hero_title.set_xalign(0.0);
    let hero_subtitle = widgets::dim_label("Трафик не направляется через сервер.");
    hero_subtitle.set_wrap(true);

    let hero_text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    hero_text.set_hexpand(true);
    hero_text.append(&hero_title);
    hero_text.append(&hero_subtitle);

    let hero = gtk::Box::new(gtk::Orientation::Horizontal, 18);
    hero.set_margin_top(10);
    hero.set_margin_bottom(10);
    hero.set_margin_start(4);
    hero.set_margin_end(4);
    hero.append(&hero_icon);
    hero.append(&hero_text);

    let hero_row = gtk::ListBoxRow::new();
    hero_row.set_activatable(false);
    hero_row.set_child(Some(&hero));

    // Connection group -----------------------------------------------------
    let connection_group = widgets::group(
        "Подключение",
        "Туннелем управляет vpnsplitd. Это окно общается только с его управляющим сокетом.",
    );
    connection_group.add(&hero_row);

    let switch = adw::SwitchRow::builder()
        .title("Включить туннель")
        .subtitle("Включить или выключить раздельное туннелирование")
        .build();
    connection_group.add(&switch);

    let (mode_row, mode_value) = widgets::value_row("Режим");
    connection_group.add(&mode_row);
    shell.content.add(&connection_group);

    // Traffic group --------------------------------------------------------
    let traffic_group = widgets::group("Трафик", "Счётчики сбрасываются при переподключении туннеля.");
    let (down_row, down_value) = widgets::value_row("Загрузка");
    let (up_row, up_value) = widgets::value_row("Отдача");
    let (server_row, server_value) = widgets::value_row("Активный сервер");
    let latency_row = adw::ActionRow::builder().title("Задержка").build();
    let latency_value = widgets::latency_pill(None);
    latency_row.add_suffix(&latency_value);
    let (tunnel_row, tunnel_value) = widgets::value_row("Устройство туннеля");
    let (uptime_row, uptime_value) = widgets::value_row("Время работы");
    traffic_group.add(&server_row);
    traffic_group.add(&latency_row);
    traffic_group.add(&down_row);
    traffic_group.add(&up_row);
    traffic_group.add(&tunnel_row);
    traffic_group.add(&uptime_row);
    shell.content.add(&traffic_group);

    // Protection group -----------------------------------------------------
    let protection_group = widgets::group(
        "Защита от утечек",
        "Параметры на случай падения туннеля или IPv6-адреса.",
    );
    let ipv6_row = adw::ActionRow::builder()
        .title("IPv6")
        .subtitle("Блокируется, пока туннель включён")
        .build();
    let ipv6_value = widgets::pill("Заблокирован", "pill-good");
    ipv6_row.add_suffix(&ipv6_value);
    let failopen_row = adw::ActionRow::builder()
        .title("Открытый при сбое")
        .subtitle("Всегда включён: при падении туннеля трафик не блокируется")
        .build();
    let failopen_value = widgets::pill("Выключен", "pill-good");
    failopen_row.add_suffix(&failopen_value);
    let (daemon_row, daemon_value) = widgets::value_row("Демон");
    protection_group.add(&ipv6_row);
    protection_group.add(&failopen_row);
    protection_group.add(&daemon_row);
    shell.content.add(&protection_group);

    // Connection switch ----------------------------------------------------
    {
        let ctx = ctx.clone();
        let row = switch.clone();
        let reload_slot = reload_slot.clone();
        let suppress = suppress.clone();
        let busy = Rc::new(Cell::new(false));
        row.connect_active_notify(move |switch_row| {
            if suppress.get() || busy.get() {
                return;
            }
            let want = switch_row.is_active();
            busy.set(true);
            switch_row.set_sensitive(false);

            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let switch_row = switch_row.clone();
            let busy = busy.clone();
            let suppress = suppress.clone();
            let reload_slot = reload_slot.clone();

            gtk::glib::MainContext::default().spawn_local(async move {
                let result = if want {
                    client.connect().await
                } else {
                    client.disconnect().await
                };
                busy.set(false);
                switch_row.set_sensitive(true);
                match result {
                    Ok(()) => {
                        if want {
                            ctx.notify("Туннель подключён");
                        } else {
                            ctx.notify("Туннель отключён");
                        }
                        if let Some(reload) = reload_slot.borrow().clone() {
                            reload();
                        }
                    }
                    Err(error) => {
                        ctx.notify(format!("Не удалось: {error}"));
                        suppress.set(true);
                        switch_row.set_active(!want);
                        suppress.set(false);
                    }
                }
            });
        });
    }

    // Reload ---------------------------------------------------------------
    let reload: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let shell = shell.clone();
        let hero_icon = hero_icon.clone();
        let hero_title = hero_title.clone();
        let hero_subtitle = hero_subtitle.clone();
        let switch = switch.clone();
        let mode_value = mode_value.clone();
        let down_value = down_value.clone();
        let up_value = up_value.clone();
        let server_value = server_value.clone();
        let latency_value = latency_value.clone();
        let tunnel_value = tunnel_value.clone();
        let uptime_value = uptime_value.clone();
        let ipv6_value = ipv6_value.clone();
        let failopen_value = failopen_value.clone();
        let daemon_value = daemon_value.clone();
        let suppress = suppress.clone();
        let reload_slot = reload_slot.clone();

        Rc::new(move || {
            shell.loading();
            let client = ctx.client.clone();
            let shell = shell.clone();
            let hero_icon = hero_icon.clone();
            let hero_title = hero_title.clone();
            let hero_subtitle = hero_subtitle.clone();
            let switch = switch.clone();
            let mode_value = mode_value.clone();
            let down_value = down_value.clone();
            let up_value = up_value.clone();
            let server_value = server_value.clone();
            let latency_value = latency_value.clone();
            let tunnel_value = tunnel_value.clone();
            let uptime_value = uptime_value.clone();
            let ipv6_value = ipv6_value.clone();
            let failopen_value = failopen_value.clone();
            let daemon_value = daemon_value.clone();
            let suppress = suppress.clone();
            let reload_slot = reload_slot.clone();

            gtk::glib::MainContext::default().spawn_local(async move {
                match client.status().await {
                    Ok(status) => {
                        hero_icon.set_icon_name(Some(if status.connection.is_connected() {
                            "network-vpn-symbolic"
                        } else {
                            "network-offline-symbolic"
                        }));
                        hero_title.set_text(status.connection.label());
                        hero_subtitle.set_text(status.connection.description());

                        suppress.set(true);
                        switch.set_active(status.connection.is_connected());
                        switch.set_sensitive(!status.connection.is_busy());
                        suppress.set(false);

                        mode_value.set_text(status.preset.label());
                        server_value.set_text(&match (&status.server, &status.server_group) {
                            (Some(server), Some(group)) => {
                                let group = match group.as_str() {
                                    "auto" => "авто",
                                    "manual" => "вручную",
                                    other => other,
                                };
                                format!("{}  ({})", server, group)
                            }
                            (Some(server), None) => server.clone(),
                            _ => "не подключён".to_string(),
                        });
                        widgets::set_latency(&latency_value, status.latency_ms);
                        down_value.set_text(&format!(
                            "{}   {}",
                            format_bytes(status.traffic.down_total),
                            format_rate(status.traffic.down_rate)
                        ));
                        up_value.set_text(&format!(
                            "{}   {}",
                            format_bytes(status.traffic.up_total),
                            format_rate(status.traffic.up_rate)
                        ));
                        tunnel_value.set_text(&status.tun_device);
                        uptime_value.set_text(
                            &status
                                .uptime_secs
                                .map(format_duration)
                                .unwrap_or_else(|| "не запущен".to_string()),
                        );
                        if status.ipv6_blocked {
                            widgets::set_pill(&ipv6_value, "Заблокирован", "pill-good");
                        } else {
                            widgets::set_pill(&ipv6_value, "Разрешён", "pill-warn");
                        }
                        if status.fail_open {
                            widgets::set_pill(&failopen_value, "Включён", "pill-warn");
                        } else {
                            widgets::set_pill(&failopen_value, "Выключен", "pill-good");
                        }
                        daemon_value.set_text(
                            status
                                .daemon_version
                                .as_deref()
                                .unwrap_or("версия неизвестна"),
                        );

                        if let Some(error) = &status.last_error {
                            shell.banner.set_title(error);
                            shell.banner.set_revealed(true);
                        } else {
                            shell.clear_error();
                        }
                        shell.ready();

                        if status.connection.is_busy() {
                            let slot = reload_slot.clone();
                            gtk::glib::timeout_add_seconds_local_once(2, move || {
                                if let Some(reload) = slot.borrow().clone() {
                                    reload();
                                }
                            });
                        }
                    }
                    Err(error) => {
                        shell.error(&error);
                        shell.show_error_page("Нет связи с vpnsplitd", &error.to_string());
                    }
                }
            });
        })
    };
    *reload_slot.borrow_mut() = Some(reload.clone());

    Page {
        root: shell.root.clone().upcast(),
        reload,
    }
}
