//! Learning tab: what the engine decided, where it points now, and why.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::model::{
    format_epoch_date, DestinationRule, LearnedEntry, LearningEvent, Route, RuleKind, RuleSource,
};
use crate::ui::widgets::{self, PageShell};
use crate::ui::{Ctx, Page};

fn time_label(epoch: i64) -> String {
    glib::DateTime::from_unix_local(epoch)
        .ok()
        .and_then(|date| date.format("%H:%M").ok())
        .map(|value| value.to_string())
        .unwrap_or_else(|| format_epoch_date(epoch))
}

fn route_pill(route: Route) -> gtk::Label {
    match route {
        Route::Proxy => widgets::pill("Через VPN", "pill-good"),
        Route::Direct => widgets::pill("Напрямую", "pill-warn"),
        Route::Block => widgets::pill("Блок", "pill-warn"),
    }
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        let mut short: String = text.chars().take(limit).collect();
        short.push('…');
        short
    }
}

fn course_row(entry: &LearnedEntry, ctx: &Ctx, reload: &Rc<dyn Fn()>) -> adw::ActionRow {
    let mut subtitle = format!(
        "{}  ·  переключений за 24 ч: {}",
        entry.route.label(),
        entry.switches_24h
    );
    if entry.frozen {
        subtitle.push_str("  ·  заморожено");
        if let Some(until) = entry.frozen_until {
            subtitle.push_str(&format!(" до {}", time_label(until)));
        }
    }
    if let Some(error) = &entry.last_error {
        subtitle.push_str(&format!("  ·  {}", truncate(error, 110)));
    }
    let row = adw::ActionRow::builder()
        .title(&entry.key)
        .subtitle(&subtitle)
        .activatable(true)
        .build();
    row.set_subtitle_lines(3);

    let icon = gtk::Image::from_icon_name("emblem-system-symbolic");
    row.add_prefix(&icon);
    row.add_suffix(&route_pill(entry.route));

    if entry.frozen {
        row.add_suffix(&widgets::pill("Заморожено", "pill-warn"));
    }

    let pin = widgets::text_button("Закрепить");
    row.add_suffix(&pin);
    let remove = widgets::icon_button("user-trash-symbolic", "Удалить изученное правило");
    row.add_suffix(&remove);

    {
        let ctx = ctx.clone();
        let reload = reload.clone();
        let entry = entry.clone();
        pin.connect_clicked(move |button| {
            let button = button.clone();
            button.set_sensitive(false);
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let reload = reload.clone();
            let entry = entry.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                match client.pin(&entry.key, entry.route).await {
                    Ok(()) => {
                        ctx.notify(format!("{} закреплено", entry.key));
                        reload();
                    }
                    Err(error) => {
                        button.set_sensitive(true);
                        ctx.notify(format!("Не удалось: {error}"));
                    }
                }
            });
        });
    }

    {
        let ctx = ctx.clone();
        let reload = reload.clone();
        let entry = entry.clone();
        remove.connect_clicked(move |button| {
            let button = button.clone();
            button.set_sensitive(false);
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let reload = reload.clone();
            let entry = entry.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let rule = DestinationRule {
                    key: entry.key.clone(),
                    kind: RuleKind::Domain,
                    route: entry.route,
                    source: RuleSource::Learned,
                    pinned: false,
                    confidence: entry.confidence,
                    last_error: entry.last_error.clone(),
                    last_error_at: entry.last_error_at,
                    updated_at: entry.updated_at,
                };
                match client.remove_domain(&rule).await {
                    Ok(()) => {
                        ctx.notify(format!("{} удалено из обучения", entry.key));
                        reload();
                    }
                    Err(error) => {
                        button.set_sensitive(true);
                        ctx.notify(format!("Не удалось: {error}"));
                    }
                }
            });
        });
    }

    {
        let ctx = ctx.clone();
        let entry = entry.clone();
        row.connect_activated(move |row| {
            let parent = row.root().and_downcast::<gtk::Window>();
            open_history_dialog(parent.as_ref(), &ctx, &entry.key);
        });
    }

    row
}

fn populate(
    list_group: &adw::PreferencesGroup,
    entries: &[LearnedEntry],
    query: &str,
    ctx: &Ctx,
    reload: &Rc<dyn Fn()>,
) {
    widgets::clear_group(list_group);
    let query = query.trim().to_lowercase();
    let mut shown = 0;
    for entry in entries {
        if !query.is_empty()
            && !entry.key.to_lowercase().contains(&query)
            && !entry
                .last_error
                .as_deref()
                .unwrap_or_default()
                .to_lowercase()
                .contains(&query)
        {
            continue;
        }
        shown += 1;
        list_group.add(&course_row(entry, ctx, reload));
    }
    if shown == 0 {
        list_group.add(&widgets::empty_row(if entries.is_empty() {
            "Изученных правил пока нет."
        } else {
            "Ничего не найдено."
        }));
    }
}

pub fn build(ctx: Ctx) -> Page {
    let shell = PageShell::new(
        "emblem-system-symbolic",
        "Пока ничего не изучено",
        "Здесь появятся домены, маршрут которых изменил движок обучения.",
    );
    let reload_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

    let summary = widgets::group(
        "Сводка",
        "Движок учится только на доменах. Сбои самого прокси не меняют маршруты.",
    );
    let (total_row, total_value) = widgets::value_row("Изучено");
    let (proxy_row, proxy_value) = widgets::value_row("Сейчас через VPN");
    let (direct_row, direct_value) = widgets::value_row("Сейчас напрямую");
    let (frozen_row, frozen_value) = widgets::value_row("Заморожено");
    summary.add(&total_row);
    summary.add(&proxy_row);
    summary.add(&direct_row);
    summary.add(&frozen_row);
    shell.content.add(&summary);

    let recent_group = widgets::group("Последние решения", "Что и куда было переключено.");
    shell.content.add(&recent_group);

    let list_group = widgets::group(
        "Изученные домены",
        "Закрепление превращает правило в ручное и переносит его во вкладку «Домены».",
    );
    let reset_all = widgets::text_button("Сбросить всё");
    reset_all.add_css_class("destructive-action");
    list_group.set_header_suffix(Some(&reset_all));
    shell.content.add(&list_group);

    let search = gtk::SearchEntry::builder()
        .placeholder_text("Поиск по домену или ошибке…")
        .margin_top(6)
        .margin_bottom(6)
        .build();
    let search_group = widgets::group("Поиск", "Фильтр по домену или тексту последней ошибки.");
    search_group.add(&search);
    shell.content.add(&search_group);

    let current_entries: Rc<RefCell<Vec<LearnedEntry>>> = Rc::new(RefCell::new(Vec::new()));

    let reload: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let shell = shell.clone();
        let recent_group = recent_group.clone();
        let list_group = list_group.clone();
        let total_value = total_value.clone();
        let proxy_value = proxy_value.clone();
        let direct_value = direct_value.clone();
        let frozen_value = frozen_value.clone();
        let search = search.clone();
        let current_entries = current_entries.clone();
        let slot = reload_slot.clone();

        Rc::new(move || {
            shell.loading();
            let client = ctx.client.clone();
            let shell = shell.clone();
            let recent_group = recent_group.clone();
            let list_group = list_group.clone();
            let total_value = total_value.clone();
            let proxy_value = proxy_value.clone();
            let direct_value = direct_value.clone();
            let frozen_value = frozen_value.clone();
            let search = search.clone();
            let current_entries = current_entries.clone();
            let ctx = ctx.clone();
            let reload = widgets::reload_handle(&slot);

            gtk::glib::MainContext::default().spawn_local(async move {
                match client.list_learned().await {
                    Ok(entries) => {
                        *current_entries.borrow_mut() = entries.clone();
                        total_value.set_text(&entries.len().to_string());
                        proxy_value.set_text(
                            &entries
                                .iter()
                                .filter(|entry| entry.route == Route::Proxy)
                                .count()
                                .to_string(),
                        );
                        direct_value.set_text(
                            &entries
                                .iter()
                                .filter(|entry| entry.route == Route::Direct)
                                .count()
                                .to_string(),
                        );
                        frozen_value.set_text(
                            &entries.iter().filter(|entry| entry.frozen).count().to_string(),
                        );
                        populate(&list_group, &entries, &search.text(), &ctx, &reload);

                        if let Ok(events) = client.learned_history(None, 12).await {
                            widgets::clear_group(&recent_group);
                            if events.is_empty() {
                                recent_group.add(&widgets::empty_row("Решений пока нет."));
                            } else {
                                for event in &events {
                                    recent_group.add(&event_row(event));
                                }
                            }
                        }

                        if entries.is_empty() {
                            shell.show_empty();
                        } else {
                            shell.clear_error();
                            shell.ready();
                        }
                    }
                    Err(error) => {
                        shell.error(&error);
                        shell.show_error_page("Не удалось загрузить обучение", &error.to_string());
                    }
                }
            });
        })
    };
    *reload_slot.borrow_mut() = Some(reload.clone());

    {
        let entries = current_entries.clone();
        let list_group = list_group.clone();
        let ctx = ctx.clone();
        let slot = reload_slot.clone();
        search.connect_search_changed(move |search| {
            let reload = widgets::reload_handle(&slot);
            populate(&list_group, &entries.borrow(), &search.text(), &ctx, &reload);
        });
    }

    {
        let ctx = ctx.clone();
        let reload = reload.clone();
        reset_all.connect_clicked(move |_| {
            let dialog = adw::MessageDialog::builder()
                .heading("Сбросить все изученные правила?")
                .body("Ручные и закреплённые правила останутся. Домены снова начнут обучаться.")
                .build();
            dialog.add_response("cancel", "Отмена");
            dialog.add_response("reset", "Сбросить");
            dialog.set_response_appearance("reset", adw::ResponseAppearance::Destructive);
            let ctx = ctx.clone();
            let reload = reload.clone();
            dialog.connect_response(None, move |dialog: &adw::MessageDialog, response: &str| {
                if response != "reset" {
                    dialog.close();
                    return;
                }
                dialog.close();
                let client = ctx.client.clone();
                let ctx = ctx.clone();
                let reload = reload.clone();
                gtk::glib::MainContext::default().spawn_local(async move {
                    match client.reset_all_learned().await {
                        Ok(removed) => {
                            ctx.notify(format!("Удалено изученных правил: {removed}"));
                            reload();
                        }
                        Err(error) => ctx.notify(format!("Не удалось: {error}")),
                    }
                });
            });
            dialog.present();
        });
    }

    Page {
        root: shell.root.clone().upcast(),
        reload,
    }
}

fn event_row(event: &LearningEvent) -> adw::ActionRow {
    let title = format!("{}  ·  {}", time_label(event.ts), event.key);
    let mut subtitle = event.action_label();
    if let Some(route) = event.route {
        subtitle.push_str(&format!(" → {}", route.label()));
    }
    if let Some(error) = &event.error_class {
        subtitle.push_str(&format!("  ·  {error}"));
    }
    if let Some(destination) = &event.destination {
        subtitle.push_str(&format!("  ·  {destination}"));
    }
    if let Some(process) = &event.process {
        subtitle.push_str(&format!("  ·  {process}"));
    }
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    row.set_subtitle_lines(2);
    row
}

fn open_history_dialog(parent: Option<&gtk::Window>, ctx: &Ctx, key: &str) {
    let dialog = adw::Window::new();
    dialog.set_title(Some("История обучения"));
    dialog.set_modal(true);
    dialog.set_default_size(620, 520);
    if let Some(parent) = parent {
        dialog.set_transient_for(Some(parent));
    }

    let header = adw::HeaderBar::new();
    let close = gtk::Button::with_label("Закрыть");
    header.pack_end(&close);

    let group = widgets::group(
        key,
        "Последние события: сбой, проверка альтернативы, переключение маршрута.",
    );
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&group));
    dialog.set_content(Some(&toolbar));

    {
        let dialog = dialog.clone();
        close.connect_clicked(move |_| dialog.close());
    }

    let client = ctx.client.clone();
    let group_clone = group.clone();
    let key = key.to_string();
    gtk::glib::MainContext::default().spawn_local(async move {
        match client.learned_history(Some(&key), 100).await {
            Ok(events) => {
                widgets::clear_group(&group_clone);
                if events.is_empty() {
                    group_clone.add(&widgets::empty_row("Истории пока нет."));
                } else {
                    for event in &events {
                        group_clone.add(&event_row(event));
                    }
                }
            }
            Err(error) => {
                group_clone.add(&widgets::empty_row(&format!("Не удалось: {error}")));
            }
        }
    });

    dialog.present();
}
