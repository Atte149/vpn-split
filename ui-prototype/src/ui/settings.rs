//! Settings screen: the values a user can change from the prototype.
//!
//! The subscription URL is displayed read-only in masked form: the daemon is
//! the only component that may see the token, so the UI never writes it back.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::model::{AppSettings, APP_VERSION};
use crate::ui::widgets::{self, PageShell};
use crate::ui::{Ctx, Page};

pub fn build(ctx: Ctx) -> Page {
    let shell = PageShell::new(
        "preferences-system-symbolic",
        "Настройки недоступны",
        "Демон не вернул настройки.",
    );
    let reload_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let cached: Rc<RefCell<Option<AppSettings>>> = Rc::new(RefCell::new(None));
    let saving = Rc::new(Cell::new(false));

    // Subscription ---------------------------------------------------------
    let subscription_group = widgets::group(
        "Подписка",
        "Адрес подписки скрыт. Для его изменения нужна отдельная команда, а не это окно.",
    );
    let (endpoint_row, endpoint_value) = widgets::value_row("Адрес");
    endpoint_value.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    let refresh = adw::SpinRow::with_range(1.0, 168.0, 1.0);
    refresh.set_title("Обновлять каждые");
    refresh.set_subtitle("Интервал автоматического обновления подписки в часах.");
    subscription_group.add(&endpoint_row);
    subscription_group.add(&refresh);
    shell.content.add(&subscription_group);

    // DNS ------------------------------------------------------------------
    let dns_group = widgets::group(
        "DNS",
        "Запросы делятся между прямым и туннельным резолверами. После сохранения служба перезапускается.",
    );
    let direct_dns = adw::EntryRow::builder().title("DNS напрямую").build();
    let proxy_dns = adw::EntryRow::builder().title("DNS через VPN").build();
    dns_group.add(&direct_dns);
    dns_group.add(&proxy_dns);
    shell.content.add(&dns_group);

    // Protection -----------------------------------------------------------
    let protection_group = widgets::group("Защита от утечек", "Параметры для новых подключений.");
    let ipv6 = adw::SwitchRow::builder()
        .title("Блокировать IPv6")
        .subtitle("Отбрасывать IPv6-трафик и AAAA-ответы, пока туннель включён.")
        .build();
    let fail_open = adw::SwitchRow::builder()
        .title("Открытый при сбое")
        .subtitle("Всегда включён: при падении туннеля трафик не блокируется.")
        .build();
    fail_open.set_active(true);
    fail_open.set_sensitive(false);
    protection_group.add(&ipv6);
    protection_group.add(&fail_open);
    shell.content.add(&protection_group);

    // Daemon paths ---------------------------------------------------------
    let daemon_group = widgets::group(
        "Демон",
        "Пути только для чтения, их задаёт vpnsplitd при сборке или установке.",
    );
    let (core_row, core_value) = widgets::value_row("Ядро");
    let (socket_row, socket_value) = widgets::value_row("Управляющий сокет");
    let (config_row, config_value) = widgets::value_row("Файл конфигурации");
    let (version_row, version_value) = widgets::value_row("Версия интерфейса");
    version_value.set_text(APP_VERSION);
    let secret_row = adw::ActionRow::builder()
        .title("Секрет API")
        .subtitle("Передаётся в поле auth при обращении к управляющему сокету.")
        .build();
    let secret_value = widgets::pill("неизвестно", "pill-neutral");
    secret_row.add_suffix(&secret_value);

    for label in [&core_value, &socket_value, &config_value] {
        label.add_css_class("mono");
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    }
    daemon_group.add(&core_row);
    daemon_group.add(&socket_row);
    daemon_group.add(&config_row);
    daemon_group.add(&version_row);
    daemon_group.add(&secret_row);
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
        let refresh = refresh.clone();
        let direct_dns = direct_dns.clone();
        let proxy_dns = proxy_dns.clone();
        let ipv6 = ipv6.clone();
        let fail_open = fail_open.clone();
        let cached = cached.clone();
        let saving = saving.clone();
        let save_row = save_row.clone();
        let button = save_row.clone();
        let reload_slot = reload_slot.clone();

        save_row.connect_activated(move |_| {
            if saving.get() {
                return;
            }

            let mut settings = cached.borrow().clone().unwrap_or_else(AppSettings::default);
            settings.refresh_hours = refresh.value().round().clamp(1.0, 168.0) as u32;
            settings.direct_dns = direct_dns.text().trim().to_string();
            settings.proxy_dns = proxy_dns.text().trim().to_string();
            settings.ipv6_blocked = ipv6.is_active();
            settings.fail_open = fail_open.is_active();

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
                        ctx.notify("Настройки сохранены. Служба перезапускается, подождите…");
                        gtk::glib::timeout_add_seconds_local_once(5, move || reload());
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
        let refresh = refresh.clone();
        let direct_dns = direct_dns.clone();
        let proxy_dns = proxy_dns.clone();
        let ipv6 = ipv6.clone();
        let fail_open = fail_open.clone();
        let endpoint_value = endpoint_value.clone();
        let core_value = core_value.clone();
        let socket_value = socket_value.clone();
        let config_value = config_value.clone();
        let secret_value = secret_value.clone();

        Rc::new(move || {
            shell.loading();
            let client = ctx.client.clone();
            let shell = shell.clone();
            let cached = cached.clone();
            let refresh = refresh.clone();
            let direct_dns = direct_dns.clone();
            let proxy_dns = proxy_dns.clone();
            let ipv6 = ipv6.clone();
            let fail_open = fail_open.clone();
            let endpoint_value = endpoint_value.clone();
            let core_value = core_value.clone();
            let socket_value = socket_value.clone();
            let config_value = config_value.clone();
            let secret_value = secret_value.clone();

            gtk::glib::MainContext::default().spawn_local(async move {
                match client.settings().await {
                    Ok(settings) => {
                        endpoint_value.set_text(if settings.subscription_url_masked.is_empty() {
                            "не настроен"
                        } else {
                            settings.subscription_url_masked.as_str()
                        });
                        refresh.set_value(settings.refresh_hours as f64);
                        direct_dns.set_text(&settings.direct_dns);
                        proxy_dns.set_text(&settings.proxy_dns);
                        ipv6.set_active(settings.ipv6_blocked);
                        fail_open.set_active(settings.fail_open);
                        core_value.set_text(&settings.core_path);
                        socket_value.set_text(&settings.socket_path);
                        config_value.set_text(&settings.config_path);
                        widgets::set_pill(
                            &secret_value,
                            if settings.api_secret_set {
                                "Задан"
                            } else {
                                "Отсутствует"
                            },
                            if settings.api_secret_set {
                                "pill-good"
                            } else {
                                "pill-warn"
                            },
                        );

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
