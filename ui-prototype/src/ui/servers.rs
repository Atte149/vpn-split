//! Servers screen: subscription quota and the servers it currently exposes.
//!
//! Selection is read-only on purpose: the daemon has no select_server command
//! yet, so the UI does not pretend to switch servers. Refreshing the
//! subscription is real: it maps to subscription_refresh.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::model::{format_bytes, format_epoch_date, ServerEntry, SubscriptionInfo};
use crate::ui::widgets::{self, PageShell};
use crate::ui::{Ctx, Page};

fn server_row(server: &ServerEntry, ctx: &Ctx, reload: &Rc<dyn Fn()>) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(&server.display_name)
        .subtitle(&server.subtitle())
        .build();
    row.set_subtitle_lines(2);

    let icon = gtk::Image::from_icon_name(if server.available {
        "network-server-symbolic"
    } else {
        "network-error-symbolic"
    });
    row.add_prefix(&icon);

    if server.selected {
        row.add_suffix(&widgets::pill("Выбран", "pill-good"));
    }
    if server.placeholder {
        row.add_suffix(&widgets::pill("заглушка", "pill-neutral"));
    }
    if !server.available {
        row.add_suffix(&widgets::pill("недоступен", "pill-bad"));
    }
    row.add_suffix(&widgets::latency_pill(server.latency_ms));

    if !server.selected && server.available && !server.placeholder {
        let select = widgets::text_button("Выбрать");
        let ctx = ctx.clone();
        let reload = reload.clone();
        let id = server.id.clone();
        let name = server.display_name.clone();
        select.connect_clicked(move |button| {
            button.set_sensitive(false);
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let reload = reload.clone();
            let id = id.clone();
            let name = name.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                match client.select_server(&id).await {
                    Ok(()) => {
                        ctx.notify(format!("Сервер {name} выбран"));
                        reload();
                    }
                    Err(error) => {
                        ctx.notify(format!("Не удалось: {error}"));
                    }
                }
            });
        });
        row.add_suffix(&select);
    }

    row.set_tooltip_text(Some(&if server.selected {
        format!(
            "Этот сервер сейчас используется туннелем. ID сервера: {}.",
            server.id
        )
    } else {
        format!(
            "Нажмите «Выбрать», чтобы переключить туннель на этот сервер. ID сервера: {}.",
            server.id
        )
    }));

    row
}

pub fn build(ctx: Ctx) -> Page {
    let shell = PageShell::new(
        "network-server-symbolic",
        "Серверов нет",
        "Обновите подписку, чтобы загрузить список серверов.",
    );
    let reload_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

    // Subscription overview -------------------------------------------------
    let subscription_group = widgets::group(
        "Подписка",
        "Счётчики берутся из заголовка subscription-userinfo.",
    );
    let refresh_button = widgets::text_button("Обновить");
    subscription_group.set_header_suffix(Some(&refresh_button));

    let (servers_row, servers_value) = widgets::value_row("Серверы");
    let (used_row, used_value) = widgets::value_row("Использовано");

    let progress_row = adw::ActionRow::builder().title("Квота").build();
    let progress = gtk::ProgressBar::new();
    progress.set_show_text(false);
    progress.set_valign(gtk::Align::Center);
    progress.set_size_request(180, -1);
    progress_row.add_suffix(&progress);
    let progress_value = widgets::dim_label("0%");
    progress_value.add_css_class("numeric");
    progress_row.add_suffix(&progress_value);

    let (expires_row, expires_value) = widgets::value_row("Действует до");
    let (updated_row, updated_value) = widgets::value_row("Обновлено");
    let (url_row, url_value) = widgets::value_row("Адрес");
    url_value.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    url_value.set_tooltip_text(Some(
        "Адрес подписки скрыт демоном; токен не передаётся интерфейсу.",
    ));

    subscription_group.add(&servers_row);
    subscription_group.add(&used_row);
    subscription_group.add(&progress_row);
    subscription_group.add(&expires_row);
    subscription_group.add(&updated_row);
    subscription_group.add(&url_row);
    shell.content.add(&subscription_group);

    // Selection mode -------------------------------------------------------
    let selection_group = widgets::group(
        "Режим выбора",
        "«Автовыбор» сам выбирает лучший доступный сервер. «Вручную» оставляет выбранный сервер, пока вы его не смените.",
    );
    let selection = adw::ComboRow::builder()
        .title("Сервер")
        .subtitle("Автовыбор")
        .build();
    selection.set_model(Some(&gtk::StringList::new(&["Автовыбор", "Вручную"])));
    selection_group.add(&selection);
    shell.content.add(&selection_group);

    // Server list -----------------------------------------------------------
    let servers_group = widgets::group(
        "Доступные серверы",
        "Сортировка по задержке. Недоступные записи — заглушки в подписке.",
    );
    shell.content.add(&servers_group);

    let selection_suppressed = Rc::new(Cell::new(false));
    {
        let ctx = ctx.clone();
        let combo = selection.clone();
        let combo_for_signal = combo.clone();
        let selection_suppressed = selection_suppressed.clone();
        let reload_slot = reload_slot.clone();
        combo_for_signal.connect_selected_notify(move |row| {
            if selection_suppressed.get() {
                return;
            }
            let group = if row.selected() == 0 { "auto" } else { "manual" };
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let reload = widgets::reload_handle(&reload_slot);
            let combo = combo.clone();
            combo.set_sensitive(false);
            gtk::glib::MainContext::default().spawn_local(async move {
                let result = client.set_server_group(group).await;
                combo.set_sensitive(true);
                match result {
                    Ok(()) => {
                        ctx.notify(if group == "auto" {
                            "Автовыбор включён"
                        } else {
                            "Ручной выбор сервера включён"
                        });
                        reload();
                    }
                    Err(error) => {
                        ctx.notify(format!("Не удалось: {error}"));
                        reload();
                    }
                }
            });
        });
    }

    // Refresh ---------------------------------------------------------------
    {
        let ctx = ctx.clone();
        let reload_slot = reload_slot.clone();
        let busy = Rc::new(Cell::new(false));

        refresh_button.connect_clicked(move |button| {
            if busy.get() {
                return;
            }
            busy.set(true);
            button.set_sensitive(false);

            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let button = button.clone();
            let busy = busy.clone();
            let reload = widgets::reload_handle(&reload_slot);

            gtk::glib::MainContext::default().spawn_local(async move {
                let result = client.refresh_subscription().await;
                busy.set(false);
                button.set_sensitive(true);
                match result {
                    Ok(_) => {
                        ctx.notify("Подписка обновлена");
                        reload();
                        let reload_later = reload.clone();
                        gtk::glib::timeout_add_seconds_local_once(2, move || reload_later());
                    }
                    Err(error) => ctx.notify(format!("Не удалось: {error}")),
                }
            });
        });
    }

    let reload: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let shell = shell.clone();
        let servers_group = servers_group.clone();
        let servers_value = servers_value.clone();
        let used_value = used_value.clone();
        let progress = progress.clone();
        let progress_value = progress_value.clone();
        let expires_value = expires_value.clone();
        let updated_value = updated_value.clone();
        let url_value = url_value.clone();
        let selection = selection.clone();
        let selection_suppressed = selection_suppressed.clone();
        let reload_slot = reload_slot.clone();

        Rc::new(move || {
            shell.loading();
            let ctx = ctx.clone();
            let reload_slot = reload_slot.clone();
            let client = ctx.client.clone();
            let shell = shell.clone();
            let servers_group = servers_group.clone();
            let servers_value = servers_value.clone();
            let used_value = used_value.clone();
            let progress = progress.clone();
            let progress_value = progress_value.clone();
            let expires_value = expires_value.clone();
            let updated_value = updated_value.clone();
            let url_value = url_value.clone();
            let selection = selection.clone();
            let selection_suppressed = selection_suppressed.clone();

            gtk::glib::MainContext::default().spawn_local(async move {
                let status = client.status().await.ok();
                let subscription = client.subscription().await;
                let servers = client.list_servers().await;
                if let Some(status) = status {
                    let manual = status.server_group.as_deref() == Some("manual");
                    selection_suppressed.set(true);
                    selection.set_selected(if manual { 1 } else { 0 });
                    selection.set_subtitle(if manual {
                        "Ручной выбор сервера"
                    } else {
                        "Автовыбор"
                    });
                    selection_suppressed.set(false);
                }

                match (subscription, servers) {
                    (Ok(info), Ok(servers)) => {
                        fill_subscription(
                            &info,
                            &servers_value,
                            &used_value,
                            &progress,
                            &progress_value,
                            &expires_value,
                            &updated_value,
                            &url_value,
                        );

                        widgets::clear_group(&servers_group);
                        if servers.is_empty() {
                            servers_group.add(&widgets::empty_row(
                                "В подписке не оказалось серверов.",
                            ));
                        } else {
                            for server in &servers {
                                let reload = widgets::reload_handle(&reload_slot);
                                servers_group.add(&server_row(server, &ctx, &reload));
                            }
                        }

                        shell.clear_error();
                        shell.ready();
                    }
                    (subscription, servers) => {
                        let error = subscription.err().or_else(|| servers.err());
                        if let Some(error) = error {
                            shell.error(&error);
                            shell.show_error_page("Не удалось загрузить серверы", &error.to_string());
                        }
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

#[allow(clippy::too_many_arguments)]
fn fill_subscription(
    info: &SubscriptionInfo,
    servers_value: &gtk::Label,
    used_value: &gtk::Label,
    progress: &gtk::ProgressBar,
    progress_value: &gtk::Label,
    expires_value: &gtk::Label,
    updated_value: &gtk::Label,
    url_value: &gtk::Label,
) {
    let fraction = info.used_fraction();
    servers_value.set_text(&info.server_count.to_string());
    if info.total_bytes == 0 {
        used_value.set_text(&format!("{} (без лимита)", format_bytes(info.used_bytes)));
        progress.set_fraction(0.0);
        progress_value.set_text("—");
    } else {
        used_value.set_text(&format!(
            "{} из {}",
            format_bytes(info.used_bytes),
            format_bytes(info.total_bytes)
        ));
        progress.set_fraction(fraction);
        progress_value.set_text(&widgets::percent(fraction));
    }
    expires_value.set_text(
        &info
            .expire_at
            .map(format_epoch_date)
            .unwrap_or_else(|| "срок не указан".to_string()),
    );
    updated_value.set_text(
        &info
            .updated_at
            .map(format_epoch_date)
            .unwrap_or_else(|| "никогда".to_string()),
    );
    url_value.set_text(if info.url_masked.is_empty() {
        "не настроен"
    } else {
        &info.url_masked
    });
}
