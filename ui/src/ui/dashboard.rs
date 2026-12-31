//! Dashboard: onboarding (when unconfigured), connection state, traffic and leak protection.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::model::{format_bytes, format_duration, format_rate, ConnectionState};
use crate::ui::widgets::{self, PageShell};
use crate::ui::{Ctx, Page};

fn profile_from_index(idx: u32) -> &'static str {
    match idx {
        1 => "happ",
        2 => "custom",
        _ => "incy",
    }
}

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
            let ctx_err = ctx.clone();
            if crate::service::in_flatpak() {
                if let Err(msg) = crate::service::start_service() {
                    ctx_err.notify(msg);
                }
                return;
            }
            ctx.notify("Запускаю vpn-split.service…");
            let (tx, rx) = async_channel::bounded::<Result<(), String>>(1);
            std::thread::spawn(move || {
                let _ = tx.send_blocking(crate::service::start_service());
            });
            let slot = slot.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                if let Ok(Err(msg)) = rx.recv().await {
                    ctx_err.notify(msg);
                }
                gtk::glib::timeout_add_seconds_local_once(2, move || {
                    if let Some(reload) = slot.borrow().clone() {
                        reload();
                    }
                });
            });
        });
    }

    // Onboarding card (visible only when daemon is Unconfigured) -----------
    let onboarding_group = widgets::group(
        "Добро пожаловать в VPN Split",
        "Вставьте ссылку на подписку (http/https), одиночный ключ (vless://, hy2://, trojan://, ss://, vmess://) или Clash YAML.",
    );
    let onboard_input = adw::EntryRow::builder()
        .title("Ссылка на подписку или ключ")
        .build();
    onboarding_group.add(&onboard_input);

    let onboard_adv = adw::ExpanderRow::builder()
        .title("Дополнительно")
        .subtitle("HWID и профиль заголовков (Incy / Happ / Custom)")
        .build();
    let onboard_hwid = adw::EntryRow::builder()
        .title("HWID (необязательно)")
        .build();
    let onboard_profile = adw::ComboRow::builder()
        .title("Профиль заголовков")
        .subtitle("Для совместимости с провайдерами подписки")
        .build();
    onboard_profile.set_model(Some(&gtk::StringList::new(&["Incy", "Happ", "Custom"])));
    let onboard_ua = adw::EntryRow::builder()
        .title("Свой User-Agent (для Custom)")
        .build();
    onboard_adv.add_row(&onboard_hwid);
    onboard_adv.add_row(&onboard_profile);
    onboard_adv.add_row(&onboard_ua);
    onboarding_group.add(&onboard_adv);

    let onboard_status = adw::ActionRow::builder()
        .title("Статус проверки")
        .subtitle("Нажмите «Проверить» или сразу «Подключить».")
        .build();
    onboarding_group.add(&onboard_status);

    let onboard_buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    onboard_buttons.set_halign(gtk::Align::End);
    onboard_buttons.set_margin_top(6);
    onboard_buttons.set_margin_bottom(6);
    onboard_buttons.set_margin_end(6);
    let onboard_check_btn = widgets::text_button("Проверить");
    let onboard_apply_btn = widgets::text_button("Подключить");
    onboard_apply_btn.add_css_class("suggested-action");
    onboard_buttons.append(&onboard_check_btn);
    onboard_buttons.append(&onboard_apply_btn);
    let btn_row = gtk::ListBoxRow::new();
    btn_row.set_activatable(false);
    btn_row.set_child(Some(&onboard_buttons));
    onboarding_group.add(&btn_row);
    onboarding_group.set_visible(false);
    shell.content.add(&onboarding_group);

    // Wire onboarding Validate & Connect buttons
    {
        let ctx = ctx.clone();
        let input_row = onboard_input.clone();
        let hwid_row = onboard_hwid.clone();
        let profile_row = onboard_profile.clone();
        let ua_row = onboard_ua.clone();
        let status_row = onboard_status.clone();
        onboard_check_btn.connect_clicked(move |btn| {
            let input = input_row.text().trim().to_string();
            if input.is_empty() {
                status_row.set_subtitle("Введите ссылку или ключ.");
                return;
            }
            let hwid = hwid_row.text().trim().to_string();
            let hwid_opt = (!hwid.is_empty()).then_some(hwid);
            let profile = profile_from_index(profile_row.selected()).to_string();
            let ua = ua_row.text().trim().to_string();
            let ua_opt = (!ua.is_empty()).then_some(ua);
            btn.set_sensitive(false);
            status_row.set_subtitle("Проверяю…");
            let btn = btn.clone();
            let status_row = status_row.clone();
            let client = ctx.client.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let res = client
                    .validate_subscription(
                        &input,
                        hwid_opt.as_deref(),
                        Some(&profile),
                        ua_opt.as_deref(),
                    )
                    .await;
                btn.set_sensitive(true);
                match res {
                    Ok(preview) => {
                        let protos = preview.protocols.join(", ");
                        let quota = if preview.total_bytes > 0 {
                            format!(
                                ", квота {} / {}",
                                format_bytes(preview.used_bytes),
                                format_bytes(preview.total_bytes)
                            )
                        } else {
                            String::new()
                        };
                        status_row.set_subtitle(&format!(
                            "OK: {} серв. ({protos}){quota}",
                            preview.server_count
                        ));
                    }
                    Err(err) => {
                        status_row.set_subtitle(&format!("Ошибка: {}", err.message));
                    }
                }
            });
        });
    }
    {
        let ctx = ctx.clone();
        let input_row = onboard_input.clone();
        let hwid_row = onboard_hwid.clone();
        let profile_row = onboard_profile.clone();
        let ua_row = onboard_ua.clone();
        let status_row = onboard_status.clone();
        let reload_slot = reload_slot.clone();
        onboard_apply_btn.connect_clicked(move |btn| {
            let input = input_row.text().trim().to_string();
            if input.is_empty() {
                status_row.set_subtitle("Введите ссылку или ключ.");
                return;
            }
            let hwid = hwid_row.text().trim().to_string();
            let hwid_opt = (!hwid.is_empty()).then_some(hwid);
            let profile = profile_from_index(profile_row.selected()).to_string();
            let ua = ua_row.text().trim().to_string();
            let ua_opt = (!ua.is_empty()).then_some(ua);
            btn.set_sensitive(false);
            status_row.set_subtitle("Сохраняю и запускаю ядро…");
            let btn = btn.clone();
            let status_row = status_row.clone();
            let ctx = ctx.clone();
            let reload = widgets::reload_handle(&reload_slot);
            gtk::glib::MainContext::default().spawn_local(async move {
                let res = ctx
                    .client
                    .set_subscription(
                        &input,
                        hwid_opt.as_deref(),
                        Some(&profile),
                        ua_opt.as_deref(),
                    )
                    .await;
                btn.set_sensitive(true);
                match res {
                    Ok(preview) => {
                        ctx.notify(format!("Готово: {} серверов загружено", preview.server_count));
                        reload();
                    }
                    Err(err) => {
                        status_row.set_subtitle(&format!("Ошибка: {}", err.message));
                        ctx.notify(format!("Не удалось: {}", err.message));
                    }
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
    let reload_core_btn = widgets::text_button("Перезагрузить ядро");
    reload_core_btn.set_tooltip_text(Some(
        "Пересобрать конфиг mihomo и мгновенно применить новые приложения и правила",
    ));
    connection_group.set_header_suffix(Some(&reload_core_btn));
    connection_group.add(&hero_row);

    let switch = adw::SwitchRow::builder()
        .title("Включить туннель")
        .subtitle("Включить или выключить раздельное туннелирование")
        .build();
    connection_group.add(&switch);

    let (mode_row, mode_value) = widgets::value_row("Режим");
    connection_group.add(&mode_row);
    shell.content.add(&connection_group);

    {
        let ctx = ctx.clone();
        let reload_slot = reload_slot.clone();
        reload_core_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn = btn.clone();
            let ctx = ctx.clone();
            let reload = widgets::reload_handle(&reload_slot);
            gtk::glib::MainContext::default().spawn_local(async move {
                let res = ctx.client.reload_core().await;
                btn.set_sensitive(true);
                match res {
                    Ok(()) => {
                        ctx.notify("Ядро mihomo перезагружено");
                        reload();
                    }
                    Err(err) => ctx.notify(format!("Не удалось: {err}")),
                }
            });
        });
    }

    // Traffic group --------------------------------------------------------
    let traffic_group =
        widgets::group("Трафик", "Счётчики сбрасываются при переподключении туннеля.");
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
        .subtitle("Блокируется через nftables, пока туннель включён")
        .build();
    let ipv6_value = widgets::pill("Заблокирован", "pill-good");
    ipv6_row.add_suffix(&ipv6_value);
    let nft_warn_row = adw::ActionRow::builder()
        .title("nftables не найден")
        .subtitle("Установите пакет nftables, чтобы работала блокировка IPv6.")
        .build();
    nft_warn_row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
    nft_warn_row.set_visible(false);
    let (daemon_row, daemon_value) = widgets::value_row("Демон");
    protection_group.add(&ipv6_row);
    protection_group.add(&nft_warn_row);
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
        let onboarding_group = onboarding_group.clone();
        let connection_group = connection_group.clone();
        let traffic_group = traffic_group.clone();
        let reload_core_btn = reload_core_btn.clone();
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
        let nft_warn_row = nft_warn_row.clone();
        let daemon_value = daemon_value.clone();
        let suppress = suppress.clone();
        let reload_slot = reload_slot.clone();

        Rc::new(move || {
            shell.loading();
            let client = ctx.client.clone();
            let shell = shell.clone();
            let onboarding_group = onboarding_group.clone();
            let connection_group = connection_group.clone();
            let traffic_group = traffic_group.clone();
            let reload_core_btn = reload_core_btn.clone();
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
            let nft_warn_row = nft_warn_row.clone();
            let daemon_value = daemon_value.clone();
            let suppress = suppress.clone();
            let reload_slot = reload_slot.clone();

            gtk::glib::MainContext::default().spawn_local(async move {
                match client.status().await {
                    Ok(status) => {
                        let unconfigured =
                            status.connection == ConnectionState::Unconfigured || !status.configured;
                        onboarding_group.set_visible(unconfigured);
                        connection_group.set_visible(!unconfigured);
                        traffic_group.set_visible(!unconfigured);
                        reload_core_btn.set_sensitive(!unconfigured);

                        hero_icon.set_icon_name(Some(if status.connection.is_connected() {
                            "network-vpn-symbolic"
                        } else {
                            "network-offline-symbolic"
                        }));
                        hero_title.set_text(status.connection.label());
                        hero_subtitle.set_text(status.connection.description());

                        suppress.set(true);
                        switch.set_active(status.connection.is_connected());
                        switch.set_sensitive(!status.connection.is_busy() && !unconfigured);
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
                        if status.ipv6_blocked && status.nft_available {
                            widgets::set_pill(&ipv6_value, "Заблокирован", "pill-good");
                        } else if status.ipv6_blocked && !status.nft_available {
                            widgets::set_pill(&ipv6_value, "Нет nft", "pill-bad");
                        } else {
                            widgets::set_pill(&ipv6_value, "Разрешён", "pill-warn");
                        }
                        nft_warn_row.set_visible(status.ipv6_blocked && !status.nft_available);
                        daemon_value.set_text(
                            status
                                .daemon_version
                                .as_deref()
                                .unwrap_or(if unconfigured {
                                    "ожидает подписку"
                                } else {
                                    "версия неизвестна"
                                }),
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
