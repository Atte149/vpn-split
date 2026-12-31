//! Logs screen: a filtered view over the daemon's recent activity.
//!
//! Entries are cached in the page so changing the filter does not require a
//! round trip to the daemon. Refresh re-reads the tail.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::model::{LogEntry, LogFilter};
use crate::ui::widgets::{self, PageShell};
use crate::ui::{Ctx, Page};

fn log_row(entry: &LogEntry) -> adw::ActionRow {
    let subtitle = if entry.detail.is_empty() || entry.detail == entry.message {
        entry.kind.label().to_string()
    } else {
        format!("{}  ·  {}", entry.kind.label(), entry.detail)
    };
    let row = adw::ActionRow::builder()
        .title(&entry.message)
        .subtitle(&subtitle)
        .build();
    row.set_subtitle_lines(2);
    row.set_tooltip_text(Some(&entry.detail));

    row.add_prefix(&widgets::level_pill(entry.level));

    let time = widgets::mono_label(&entry.at);
    time.add_css_class("log-time");
    row.add_suffix(&time);

    row
}

fn render(entries: &[LogEntry], filter: LogFilter, group: &adw::PreferencesGroup) {
    widgets::clear_group(group);
    let mut shown = 0usize;
    for entry in entries.iter().filter(|entry| filter.matches(entry)) {
        group.add(&log_row(entry));
        shown += 1;
    }
    if shown == 0 {
        group.add(&widgets::empty_row("Ничего не подходит под этот фильтр."));
    }
}

pub fn build(ctx: Ctx) -> Page {
    let shell = PageShell::new(
        "utilities-terminal-symbolic",
        "Записей нет",
        "vpnsplitd пока не сообщал об активности.",
    );
    let reload_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let cache: Rc<RefCell<Vec<LogEntry>>> = Rc::new(RefCell::new(Vec::new()));

    let group = widgets::group(
        "Последние события",
        "Сначала новые. В решениях правил видны выбранный маршрут и причина сбоя.",
    );

    let filter = gtk::DropDown::from_strings(&[
        "Все события",
        "Предупреждения и ошибки",
        "Изменения правил",
        "Совпадения приложений",
    ]);
    filter.set_valign(gtk::Align::Center);
    filter.set_tooltip_text(Some("Фильтр загруженных записей"));

    let refresh_button = widgets::icon_button("view-refresh-symbolic", "Обновить журнал");
    let header_tools = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    header_tools.append(&filter);
    header_tools.append(&refresh_button);
    group.set_header_suffix(Some(&header_tools));

    shell.content.add(&group);
    let empty_action = shell.action_button("Обновить");
    {
        let reload_slot = reload_slot.clone();
        empty_action.connect_clicked(move |_| {
            let reload = widgets::reload_handle(&reload_slot);
            reload();
        });
    }

    let reload: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let shell = shell.clone();
        let group = group.clone();
        let filter = filter.clone();
        let cache = cache.clone();

        Rc::new(move || {
            shell.loading();
            let client = ctx.client.clone();
            let shell = shell.clone();
            let group = group.clone();
            let filter = filter.clone();
            let cache = cache.clone();

            gtk::glib::MainContext::default().spawn_local(async move {
                match client.logs().await {
                    Ok(entries) => {
                        let current = LogFilter::from_index(filter.selected());
                        render(&entries, current, &group);
                        let count = entries.len();
                        *cache.borrow_mut() = entries;

                        shell.clear_error();
                        if count == 0 {
                            shell.show_empty();
                        } else {
                            shell.ready();
                        }
                    }
                    Err(error) => {
                        shell.error(&error);
                        shell.show_error_page("Не удалось загрузить журнал", &error.to_string());
                    }
                }
            });
        })
    };
    *reload_slot.borrow_mut() = Some(reload.clone());

    {
        let cache = cache.clone();
        let group = group.clone();
        filter.connect_selected_notify(move |dropdown| {
            render(
                &cache.borrow(),
                LogFilter::from_index(dropdown.selected()),
                &group,
            );
        });
    }

    {
        let reload_slot = reload_slot.clone();
        refresh_button.connect_clicked(move |_| {
            let reload = widgets::reload_handle(&reload_slot);
            reload();
        });
    }

    Page {
        root: shell.root.clone().upcast(),
        reload,
    }
}
