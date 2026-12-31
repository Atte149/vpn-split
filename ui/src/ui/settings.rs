//! Settings screen: editable subscription, HWID/profile, DNS, GeoData, autostart, backup and diagnostics.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;

use crate::model::{format_bytes, AppSettings, APP_ID, APP_VERSION};
use crate::ui::widgets::{self, PageShell};
use crate::ui::{Ctx, Page};

fn profile_to_index(profile: &str) -> u32 {
    match profile.trim().to_ascii_lowercase().as_str() {
        "happ" => 1,
        "custom" => 2,
        _ => 0,
    }
}

fn profile_from_index(idx: u32) -> &'static str {
    match idx {
        1 => "happ",
        2 => "custom",
        _ => "incy",
    }
}

fn autostart_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("autostart").join(format!("{APP_ID}.desktop")))
}

fn is_autostart_enabled() -> bool {
    autostart_path().map(|p| p.exists()).unwrap_or(false)
}

fn set_autostart_enabled(enable: bool) -> Result<(), String> {
    let path = autostart_path().ok_or_else(|| "не удалось определить ~/.config".to_string())?;
    if !enable {
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let exec = if crate::service::in_flatpak() {
        format!("flatpak run {APP_ID} --minimized")
    } else {
        let exe = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "vpn-split-ui".to_string());
        format!("{exe} --minimized")
    };
    let desktop = format!(
        "[Desktop Entry]\nType=Application\nName=VPN Split\nExec={exec}\nIcon={APP_ID}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
    );
    std::fs::write(&path, desktop).map_err(|e| e.to_string())
}

pub fn build(ctx: Ctx) -> Page {
    let shell = PageShell::new(
        "preferences-system-symbolic",
        "Настройки недоступны",
        "Демон не вернул настройки.",
    );
    let reload_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let cached: Rc<RefCell<Option<AppSettings>>> = Rc::new(RefCell::new(None));
    let saving = Rc::new(Cell::new(false));
    let suppress_autostart = Rc::new(Cell::new(false));

    // Subscription ---------------------------------------------------------
    let subscription_group = widgets::group(
        "Подписка",
        "Вставьте ссылку (http/https), ключ (vless://, hy2://, trojan://, ss://, vmess://) или Clash YAML.",
    );
    let (endpoint_row, endpoint_value) = widgets::value_row("Текущий адрес");
    endpoint_value.set_ellipsize(gtk::pango::EllipsizeMode::Middle);

    let sub_input = adw::EntryRow::builder()
        .title("Новая подписка или ключ")
        .build();
    let sub_actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    sub_actions.set_halign(gtk::Align::End);
    sub_actions.set_margin_top(6);
    sub_actions.set_margin_bottom(6);
    sub_actions.set_margin_end(6);
    let sub_validate_btn = widgets::text_button("Проверить");
    let sub_apply_btn = widgets::text_button("Применить");
    sub_apply_btn.add_css_class("suggested-action");
    let sub_clear_btn = widgets::text_button("Очистить");
    sub_actions.append(&sub_clear_btn);
    sub_actions.append(&sub_validate_btn);
    sub_actions.append(&sub_apply_btn);
    let sub_actions_row = gtk::ListBoxRow::new();
    sub_actions_row.set_activatable(false);
    sub_actions_row.set_child(Some(&sub_actions));

    let hwid_row = adw::EntryRow::builder().title("HWID").build();
    let profile_row = adw::ComboRow::builder()
        .title("Профиль заголовков")
        .subtitle("Совместимые заголовки для провайдеров подписки")
        .build();
    profile_row.set_model(Some(&gtk::StringList::new(&["Incy", "Happ", "Custom"])));
    let ua_row = adw::EntryRow::builder()
        .title("Свой User-Agent (только для Custom)")
        .build();
    let refresh = adw::SpinRow::with_range(1.0, 168.0, 1.0);
    refresh.set_title("Обновлять каждые");
    refresh.set_subtitle("Интервал автоматического обновления подписки в часах.");

    subscription_group.add(&endpoint_row);
    subscription_group.add(&sub_input);
    subscription_group.add(&sub_actions_row);
    subscription_group.add(&hwid_row);
    subscription_group.add(&profile_row);
    subscription_group.add(&ua_row);
    subscription_group.add(&refresh);
    shell.content.add(&subscription_group);

    // Wire subscription Validate / Apply / Clear
    {
        let ctx = ctx.clone();
        let sub_input = sub_input.clone();
        let hwid_row = hwid_row.clone();
        let profile_row = profile_row.clone();
        let ua_row = ua_row.clone();
        sub_validate_btn.connect_clicked(move |btn| {
            let input = sub_input.text().trim().to_string();
            if input.is_empty() {
                ctx.notify("Введите ссылку или ключ для проверки");
                return;
            }
            let hwid = hwid_row.text().trim().to_string();
            let hwid_opt = (!hwid.is_empty()).then_some(hwid);
            let profile = profile_from_index(profile_row.selected()).to_string();
            let ua = ua_row.text().trim().to_string();
            let ua_opt = (!ua.is_empty()).then_some(ua);
            btn.set_sensitive(false);
            let btn = btn.clone();
            let ctx = ctx.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let res = ctx
                    .client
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
                        let quota = if preview.total_bytes > 0 {
                            format!(
                                ", квота {} / {}",
                                format_bytes(preview.used_bytes),
                                format_bytes(preview.total_bytes)
                            )
                        } else {
                            String::new()
                        };
                        ctx.notify(format!(
                            "OK: {} серв. ({}){quota}",
                            preview.server_count,
                            preview.protocols.join(", ")
                        ));
                    }
                    Err(err) => ctx.notify(format!("Ошибка: {}", err.message)),
                }
            });
        });
    }
    {
        let ctx = ctx.clone();
        let sub_input = sub_input.clone();
        let hwid_row = hwid_row.clone();
        let profile_row = profile_row.clone();
        let ua_row = ua_row.clone();
        let reload_slot = reload_slot.clone();
        sub_apply_btn.connect_clicked(move |btn| {
            let input = sub_input.text().trim().to_string();
            if input.is_empty() {
                ctx.notify("Введите ссылку или ключ");
                return;
            }
            let hwid = hwid_row.text().trim().to_string();
            let hwid_opt = (!hwid.is_empty()).then_some(hwid);
            let profile = profile_from_index(profile_row.selected()).to_string();
            let ua = ua_row.text().trim().to_string();
            let ua_opt = (!ua.is_empty()).then_some(ua);
            btn.set_sensitive(false);
            let btn = btn.clone();
            let ctx = ctx.clone();
            let sub_input = sub_input.clone();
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
                        sub_input.set_text("");
                        ctx.notify(format!(
                            "Подписка сохранена: {} серв. (hot-reload выполнен)",
                            preview.server_count
                        ));
                        reload();
                    }
                    Err(err) => ctx.notify(format!("Ошибка: {}", err.message)),
                }
            });
        });
    }
    {
        let ctx = ctx.clone();
        let reload_slot = reload_slot.clone();
        sub_clear_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn = btn.clone();
            let ctx = ctx.clone();
            let reload = widgets::reload_handle(&reload_slot);
            gtk::glib::MainContext::default().spawn_local(async move {
                let res = ctx.client.clear_subscription().await;
                btn.set_sensitive(true);
                match res {
                    Ok(()) => {
                        ctx.notify("Подписка очищена");
                        reload();
                    }
                    Err(err) => ctx.notify(format!("Ошибка: {}", err.message)),
                }
            });
        });
    }

    // DNS ------------------------------------------------------------------
    let dns_group = widgets::group(
        "DNS",
        "Запросы делятся между прямым и туннельным резолверами. Изменения применяются через hot-reload.",
    );
    let direct_dns = adw::EntryRow::builder().title("DNS напрямую").build();
    let proxy_dns = adw::EntryRow::builder().title("DNS через VPN").build();
    dns_group.add(&direct_dns);
    dns_group.add(&proxy_dns);
    shell.content.add(&dns_group);

    // Protection & GeoData -------------------------------------------------
    let protection_group = widgets::group("Защита и GeoData", "Параметры безопасности и баз маршрутизации.");
    let ipv6 = adw::SwitchRow::builder()
        .title("Блокировать IPv6")
        .subtitle("Отбрасывать IPv6-трафик через nftables, пока туннель включён.")
        .build();
    let geodata_auto = adw::SwitchRow::builder()
        .title("Автообновление GeoData")
        .subtitle("Фоновое обновление geoip.dat и geosite.dat для правила RU-напрямую.")
        .build();
    let geodata_hours = adw::SpinRow::with_range(12.0, 720.0, 12.0);
    geodata_hours.set_title("Период обновления GeoData (часы)");
    let geodata_update_row = adw::ActionRow::builder()
        .title("Обновить базы GeoData сейчас")
        .subtitle("Скачает свежие geoip.dat / geosite.dat и перезагрузит ядро.")
        .build();
    let geodata_btn = widgets::text_button("Обновить сейчас");
    geodata_update_row.add_suffix(&geodata_btn);
    protection_group.add(&ipv6);
    protection_group.add(&geodata_auto);
    protection_group.add(&geodata_hours);
    protection_group.add(&geodata_update_row);
    shell.content.add(&protection_group);

    {
        let ctx = ctx.clone();
        geodata_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn = btn.clone();
            let ctx = ctx.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let res = ctx.client.update_geodata().await;
                btn.set_sensitive(true);
                match res {
                    Ok(()) => ctx.notify("Обновление GeoData запущено в фоне"),
                    Err(err) => ctx.notify(format!("Не удалось: {err}")),
                }
            });
        });
    }

    // Application (autostart, backup, diagnostics) -------------------------
    let app_group = widgets::group(
        "Приложение",
        "Автозапуск, резервные копии правил и диагностика.",
    );
    let autostart = adw::SwitchRow::builder()
        .title("Запускать свёрнутым в трей")
        .subtitle("Создаёт ~/.config/autostart для автоматического старта с флагом --minimized.")
        .build();
    let backup_row = adw::ActionRow::builder()
        .title("Правила приложений и доменов")
        .subtitle("Экспорт и импорт JSON через буфер обмена.")
        .build();
    let backup_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let export_btn = widgets::text_button("Экспорт");
    let import_btn = widgets::text_button("Импорт");
    backup_box.append(&export_btn);
    backup_box.append(&import_btn);
    backup_row.add_suffix(&backup_box);

    let diag_row = adw::ActionRow::builder()
        .title("Диагностика")
        .subtitle("Копирует версии, статус и последние логи без URL, HWID и UUID.")
        .build();
    let diag_btn = widgets::text_button("Скопировать диагностику");
    diag_row.add_suffix(&diag_btn);

    app_group.add(&autostart);
    app_group.add(&backup_row);
    app_group.add(&diag_row);
    shell.content.add(&app_group);

    {
        let ctx = ctx.clone();
        let suppress = suppress_autostart.clone();
        autostart.connect_active_notify(move |row| {
            if suppress.get() {
                return;
            }
            let want = row.is_active();
            match set_autostart_enabled(want) {
                Ok(()) => ctx.notify(if want {
                    "Автозапуск в трей включён"
                } else {
                    "Автозапуск отключён"
                }),
                Err(err) => {
                    ctx.notify(format!("Не удалось изменить автозапуск: {err}"));
                    suppress.set(true);
                    row.set_active(!want);
                    suppress.set(false);
                }
            }
        });
    }
    {
        let ctx = ctx.clone();
        export_btn.connect_clicked(move |btn| {
            let btn = btn.clone();
            let ctx = ctx.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                match ctx.client.export_rules().await {
                    Ok(json) => {
                        btn.display().clipboard().set_text(&json);
                        ctx.notify("Правила скопированы в буфер обмена (JSON)");
                    }
                    Err(err) => ctx.notify(format!("Не удалось: {err}")),
                }
            });
        });
    }
    {
        let ctx = ctx.clone();
        import_btn.connect_clicked(move |btn| {
            let ctx = ctx.clone();
            let clipboard = btn.display().clipboard();
            clipboard.read_text_async(gtk::gio::Cancellable::NONE, move |res| {
                let Ok(Some(text)) = res else {
                    ctx.notify("Буфер обмена пуст");
                    return;
                };
                let text = text.to_string();
                let ctx = ctx.clone();
                gtk::glib::MainContext::default().spawn_local(async move {
                    match ctx.client.import_rules(&text).await {
                        Ok(()) => ctx.notify("Правила импортированы"),
                        Err(err) => ctx.notify(format!("Ошибка импорта: {}", err.message)),
                    }
                });
            });
        });
    }
    {
        let ctx = ctx.clone();
        diag_btn.connect_clicked(move |btn| {
            let btn = btn.clone();
            let ctx = ctx.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                match ctx.client.diagnostics().await {
                    Ok(json) => {
                        btn.display().clipboard().set_text(&json);
                        ctx.notify("Диагностика скопирована в буфер обмена");
                    }
                    Err(err) => ctx.notify(format!("Не удалось: {err}")),
                }
            });
        });
    }

    // Daemon paths ---------------------------------------------------------
    let daemon_group = widgets::group(
        "Демон",
        "Системные пути vpnsplitd (доступ к сокету контролируется правами Unix-группы vpnsplit).",
    );
    let (core_row, core_value) = widgets::value_row("Ядро");
    let (socket_row, socket_value) = widgets::value_row("Управляющий сокет");
    let (config_row, config_value) = widgets::value_row("Файл конфигурации");
    let (version_row, version_value) = widgets::value_row("Версия интерфейса");
    version_value.set_text(APP_VERSION);

    for label in [&core_value, &socket_value, &config_value] {
        label.add_css_class("mono");
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    }
    daemon_group.add(&core_row);
    daemon_group.add(&socket_row);
    daemon_group.add(&config_row);
    daemon_group.add(&version_row);
    shell.content.add(&daemon_group);

    // Save -----------------------------------------------------------------
    let save_group = adw::PreferencesGroup::new();
    let save_row = adw::ButtonRow::new();
    save_row.set_title("Сохранить изменения");
    save_row.set_end_icon_name(Some("object-select-symbolic"));
    save_group.add(&save_row);
    shell.content.add(&save_group);

    {
        let ctx = ctx.clone();
        let hwid_row = hwid_row.clone();
        let profile_row = profile_row.clone();
        let ua_row = ua_row.clone();
        let refresh = refresh.clone();
        let direct_dns = direct_dns.clone();
        let proxy_dns = proxy_dns.clone();
        let ipv6 = ipv6.clone();
        let geodata_auto = geodata_auto.clone();
        let geodata_hours = geodata_hours.clone();
        let cached = cached.clone();
        let saving = saving.clone();
        let button = save_row.clone();
        let reload_slot = reload_slot.clone();

        save_row.connect_activated(move |_| {
            if saving.get() {
                return;
            }

            let mut settings = cached.borrow().clone().unwrap_or_default();
            settings.hwid = hwid_row.text().trim().to_string();
            settings.subscription_profile = profile_from_index(profile_row.selected()).to_string();
            settings.subscription_user_agent = ua_row.text().trim().to_string();
            settings.refresh_hours = refresh.value().round().clamp(1.0, 168.0) as u32;
            settings.direct_dns = direct_dns.text().trim().to_string();
            settings.proxy_dns = proxy_dns.text().trim().to_string();
            settings.ipv6_blocked = ipv6.is_active();
            settings.geodata_auto_update = geodata_auto.is_active();
            settings.geodata_update_hours = geodata_hours.value().round().clamp(12.0, 720.0) as u32;

            saving.set(true);
            button.set_sensitive(false);
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let saving = saving.clone();
            let button = button.clone();
            let cached = cached.clone();
            let reload = widgets::reload_handle(&reload_slot);

            gtk::glib::MainContext::default().spawn_local(async move {
                let result = client.save_settings(settings.clone()).await;
                saving.set(false);
                button.set_sensitive(true);
                match result {
                    Ok(()) => {
                        *cached.borrow_mut() = Some(settings);
                        ctx.notify("Настройки сохранены и применены через hot-reload");
                        reload();
                    }
                    Err(error) => ctx.notify(format!("Не удалось: {error}")),
                }
            });
        });
    }

    let reload: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let shell = shell.clone();
        let cached = cached.clone();
        let hwid_row = hwid_row.clone();
        let profile_row = profile_row.clone();
        let ua_row = ua_row.clone();
        let refresh = refresh.clone();
        let direct_dns = direct_dns.clone();
        let proxy_dns = proxy_dns.clone();
        let ipv6 = ipv6.clone();
        let geodata_auto = geodata_auto.clone();
        let geodata_hours = geodata_hours.clone();
        let autostart = autostart.clone();
        let suppress_autostart = suppress_autostart.clone();
        let endpoint_value = endpoint_value.clone();
        let core_value = core_value.clone();
        let socket_value = socket_value.clone();
        let config_value = config_value.clone();

        Rc::new(move || {
            shell.loading();
            let client = ctx.client.clone();
            let shell = shell.clone();
            let cached = cached.clone();
            let hwid_row = hwid_row.clone();
            let profile_row = profile_row.clone();
            let ua_row = ua_row.clone();
            let refresh = refresh.clone();
            let direct_dns = direct_dns.clone();
            let proxy_dns = proxy_dns.clone();
            let ipv6 = ipv6.clone();
            let geodata_auto = geodata_auto.clone();
            let geodata_hours = geodata_hours.clone();
            let autostart = autostart.clone();
            let suppress_autostart = suppress_autostart.clone();
            let endpoint_value = endpoint_value.clone();
            let core_value = core_value.clone();
            let socket_value = socket_value.clone();
            let config_value = config_value.clone();

            gtk::glib::MainContext::default().spawn_local(async move {
                match client.settings().await {
                    Ok(settings) => {
                        endpoint_value.set_text(if settings.subscription_url_masked.is_empty() {
                            if settings.subscription_url_set {
                                "настроен"
                            } else {
                                "не настроен / локальный профиль"
                            }
                        } else {
                            settings.subscription_url_masked.as_str()
                        });
                        hwid_row.set_text(&settings.hwid);
                        profile_row.set_selected(profile_to_index(&settings.subscription_profile));
                        ua_row.set_text(&settings.subscription_user_agent);
                        refresh.set_value(settings.refresh_hours as f64);
                        direct_dns.set_text(&settings.direct_dns);
                        proxy_dns.set_text(&settings.proxy_dns);
                        ipv6.set_active(settings.ipv6_blocked);
                        geodata_auto.set_active(settings.geodata_auto_update);
                        geodata_hours.set_value(settings.geodata_update_hours as f64);
                        core_value.set_text(&settings.core_path);
                        socket_value.set_text(&settings.socket_path);
                        config_value.set_text(&settings.config_path);

                        suppress_autostart.set(true);
                        autostart.set_active(is_autostart_enabled());
                        suppress_autostart.set(false);

                        *cached.borrow_mut() = Some(settings);
                        shell.clear_error();
                        shell.ready();
                    }
                    Err(error) => {
                        shell.error(&error);
                        shell.show_error_page("Не удалось загрузить настройки", &error.to_string());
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
