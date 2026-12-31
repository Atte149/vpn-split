//! Applications screen: the include list, an installed-application chooser
//! (numpad++ style), and a running-process fallback for helpers.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::app_match::{build_matcher, AppMatcher};
use crate::desktop::{find_by_id, list_installed_apps, DesktopApp};
use crate::model::{escape_regex, AppEntry, NewApp, ProcessInfo};
use crate::ui::app_chooser::present_app_chooser;
use crate::ui::widgets::{self, PageShell};
use crate::ui::{Ctx, Page};

fn reload_handle(slot: &Rc<RefCell<Option<Rc<dyn Fn()>>>>) -> Rc<dyn Fn()> {
    let slot = slot.clone();
    Rc::new(move || {
        if let Some(reload) = slot.borrow().clone() {
            reload();
        }
    })
}

fn app_row(
    app: &AppEntry,
    desktop_apps: &[DesktopApp],
    ctx: &Ctx,
    reload: &Rc<dyn Fn()>,
) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(&app.display_name)
        .subtitle(&format!(
            "{}   {}",
            app.matcher_summary(),
            app.source.label()
        ))
        .build();
    row.set_subtitle_lines(2);

    let icon = find_by_id(desktop_apps, &app.id)
        .and_then(|desktop| desktop.icon.as_deref())
        .filter(|icon| !icon.is_empty());
    let prefix = match icon {
        Some(icon) if icon.starts_with('/') => gtk::Image::from_file(icon),
        Some(icon) => gtk::Image::from_icon_name(icon),
        None => gtk::Image::from_icon_name("application-x-executable-symbolic"),
    };
    row.add_prefix(&prefix);

    if let Some(last_seen) = &app.last_seen {
        let seen = widgets::dim_label(&format!("видно {last_seen}"));
        seen.set_tooltip_text(Some("Когда vpnsplitd последний раз видел процесс"));
        row.add_suffix(&seen);
    }

    let enabled = gtk::Switch::new();
    enabled.set_active(app.enabled);
    enabled.set_valign(gtk::Align::Center);
    enabled.set_tooltip_text(Some("Включить или выключить приложение"));
    row.add_suffix(&enabled);

    let remove = widgets::icon_button("user-trash-symbolic", "Убрать из списка");
    row.add_suffix(&remove);

    let suppress = Rc::new(Cell::new(false));
    {
        let ctx = ctx.clone();
        let id = app.id.clone();
        let name = app.display_name.clone();
        let reload = reload.clone();
        let suppress = suppress.clone();
        enabled.connect_active_notify(move |switch| {
            if suppress.get() {
                return;
            }
            let want = switch.is_active();
            switch.set_sensitive(false);

            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let switch = switch.clone();
            let reload = reload.clone();
            let id = id.clone();
            let name = name.clone();
            let suppress = suppress.clone();

            gtk::glib::MainContext::default().spawn_local(async move {
                let result = client.set_app_enabled(&id, want).await;
                switch.set_sensitive(true);
                match result {
                    Ok(()) => {
                        ctx.notify(format!(
                            "{} {}",
                            name,
                            if want { "включено" } else { "выключено" }
                        ));
                        reload();
                    }
                    Err(error) => {
                        ctx.notify(format!("Не удалось: {error}"));
                        suppress.set(true);
                        switch.set_active(!want);
                        suppress.set(false);
                    }
                }
            });
        });
    }

    {
        let ctx = ctx.clone();
        let id = app.id.clone();
        let name = app.display_name.clone();
        let reload = reload.clone();
        remove.connect_clicked(move |_| {
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let reload = reload.clone();
            let id = id.clone();
            let name = name.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                match client.remove_app(&id).await {
                    Ok(()) => {
                        ctx.notify(format!("{} удалено", name));
                        reload();
                    }
                    Err(error) => ctx.notify(format!("Не удалось: {error}")),
                }
            });
        });
    }

    row
}

fn suggestion_row(process: &ProcessInfo, ctx: &Ctx, reload: &Rc<dyn Fn()>) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(&process.name)
        .subtitle(&process.subtitle())
        .build();
    row.set_subtitle_lines(2);

    let add = widgets::text_button("Добавить");
    row.add_suffix(&add);

    let ctx = ctx.clone();
    let reload = reload.clone();
    let name = process.name.clone();
    let exe = process.exe.clone();
    add.connect_clicked(move |_| {
        let app = NewApp {
            id: crate::model::slugify(&name),
            display_name: name.clone(),
            process_names: vec![name.clone()],
            path_regex: vec![format!("^{}$", escape_regex(&exe))],
        };
        let client = ctx.client.clone();
        let ctx = ctx.clone();
        let reload = reload.clone();
        let name = name.clone();
        gtk::glib::MainContext::default().spawn_local(async move {
            match client.add_app(app).await {
                Ok(_) => {
                    ctx.notify(format!("{} добавлено", name));
                    reload();
                }
                Err(error) => ctx.notify(format!("Не удалось: {error}")),
            }
        });
    });

    row
}

pub fn build(ctx: Ctx) -> Page {
    let shell = PageShell::new(
        "applications-utilities-symbolic",
        "Приложений пока нет",
        "Добавьте приложение — через туннель пойдёт только его трафик. Остальное останется напрямую.",
    );
    let reload_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let desktop_apps = Rc::new(list_installed_apps());

    let group = widgets::group(
        "Приложения в туннеле",
        "Совпадение по имени процесса или регулярному выражению пути. Для Flatpak учитывается внутренний процесс, а не bwrap.",
    );
    let add_button = widgets::suggested_button("Добавить");
    group.set_header_suffix(Some(&add_button));
    shell.content.add(&group);

    let running_group = widgets::group(
        "Сейчас запущены",
        "Процессы, которые видит vpnsplitd и которых ещё нет в списке. Пригодится для helper’ов вроде ag_proxy.",
    );
    shell.content.add(&running_group);

    let open_chooser: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let shell = shell.clone();
        let slot = reload_slot.clone();
        let desktop_apps = desktop_apps.clone();
        Rc::new(move || {
            let parent = shell.root.root().and_downcast::<gtk::Window>();
            let reload = reload_handle(&slot);
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let desktop_apps = desktop_apps.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let processes = client.list_processes().await.unwrap_or_default();
                let added = client.list_apps().await.unwrap_or_default();
                if let Some(parent) = parent.as_ref() {
                    let parent_window = parent.clone();
                    let chooser_parent = parent_window.clone();
                    let processes = Rc::new(processes);
                    let added = Rc::new(added);
                    let ctx_pick = ctx.clone();
                    let reload_pick = reload.clone();
                    present_app_chooser(
                        &chooser_parent,
                        desktop_apps,
                        added,
                        move |app| {
                            let matcher = build_matcher(&app, &processes);
                            if matcher.is_empty() {
                                open_matcher_dialog(
                                    Some(&parent_window),
                                    &app,
                                    &ctx_pick,
                                    reload_pick.clone(),
                                );
                            } else {
                                add_picked_app(&app, matcher, &ctx_pick, reload_pick.clone());
                            }
                        },
                    );
                }
            });
        })
    };

    {
        let open_chooser = open_chooser.clone();
        add_button.connect_clicked(move |_| open_chooser.as_ref()());
    }
    let empty_action = shell.action_button("Добавить приложение");
    {
        let open_chooser = open_chooser.clone();
        empty_action.connect_clicked(move |_| open_chooser.as_ref()());
    }

    let reload: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let shell = shell.clone();
        let group = group.clone();
        let running_group = running_group.clone();
        let desktop_apps = desktop_apps.clone();
        let slot = reload_slot.clone();

        Rc::new(move || {
            shell.loading();
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let shell = shell.clone();
            let group = group.clone();
            let running_group = running_group.clone();
            let desktop_apps = desktop_apps.clone();
            let reload = reload_handle(&slot);

            gtk::glib::MainContext::default().spawn_local(async move {
                match client.list_apps().await {
                    Ok(apps) => {
                        widgets::clear_group(&group);
                        for app in &apps {
                            group.add(&app_row(app, &desktop_apps, &ctx, &reload));
                        }

                        let processes = client.list_processes().await.unwrap_or_default();
                        let suggestions: Vec<ProcessInfo> = processes
                            .into_iter()
                            .filter(|process| !process.already_added && !process.helper)
                            .collect();
                        widgets::clear_group(&running_group);
                        if suggestions.is_empty() {
                            running_group.set_visible(false);
                        } else {
                            running_group.set_visible(true);
                            for process in &suggestions {
                                running_group.add(&suggestion_row(process, &ctx, &reload));
                            }
                        }

                        if apps.is_empty() && suggestions.is_empty() {
                            shell.show_empty();
                        } else {
                            shell.clear_error();
                            shell.ready();
                        }
                    }
                    Err(error) => {
                        shell.error(&error);
                        shell.show_error_page("Не удалось загрузить приложения", &error.to_string());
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

fn add_picked_app(app: &DesktopApp, matcher: AppMatcher, ctx: &Ctx, reload: Rc<dyn Fn()>) {
    let request = NewApp {
        id: app.app_id(),
        display_name: app.name.clone(),
        process_names: matcher.process_names,
        path_regex: matcher.path_regex,
    };
    let client = ctx.client.clone();
    let ctx = ctx.clone();
    let name = app.name.clone();
    gtk::glib::MainContext::default().spawn_local(async move {
        match client.add_app(request).await {
            Ok(_) => {
                ctx.notify(format!("{name} добавлено"));
                reload();
            }
            Err(error) => ctx.notify(format!("Не удалось: {error}")),
        }
    });
}

fn open_matcher_dialog(
    parent: Option<&gtk::Window>,
    app: &DesktopApp,
    ctx: &Ctx,
    reload: Rc<dyn Fn()>,
) {
    let dialog = adw::Window::new();
    dialog.set_title(Some("Уточнить правило"));
    dialog.set_modal(true);
    dialog.set_default_size(520, 360);
    if let Some(parent) = parent {
        dialog.set_transient_for(Some(parent));
    }

    let header = adw::HeaderBar::new();
    let cancel = gtk::Button::with_label("Отмена");
    header.pack_start(&cancel);
    let add = gtk::Button::with_label("Добавить");
    add.add_css_class("suggested-action");
    header.pack_end(&add);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.set_margin_top(18);
    body.set_margin_bottom(18);
    body.set_margin_start(12);
    body.set_margin_end(12);

    let group = widgets::group(
        &format!("Правило для {}", app.name),
        "Приложение ещё не запускалось, поэтому точный процесс неизвестен. Запустите его один раз и выберите процесс в списке «Сейчас запущены», либо введите имя вручную.",
    );
    let name_entry = adw::EntryRow::builder()
        .title("Имя процесса")
        .text(app.name.clone())
        .build();
    let regex_entry = adw::EntryRow::builder()
        .title("Регулярное выражение пути")
        .build();
    group.add(&name_entry);
    group.add(&regex_entry);
    body.append(&group);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&body));
    dialog.set_content(Some(&toolbar));

    {
        let dialog = dialog.clone();
        cancel.connect_clicked(move |_| dialog.close());
    }
    {
        let dialog = dialog.clone();
        let ctx = ctx.clone();
        let reload = reload.clone();
        let app = app.clone();
        let app_name = app.name.clone();
        add.connect_clicked(move |_| {
            let name = name_entry.text().trim().to_string();
            if name.is_empty() {
                ctx.notify("Введите имя процесса");
                return;
            }
            let regex = regex_entry.text().trim().to_string();
            let request = NewApp {
                id: app.app_id(),
                display_name: app.name.clone(),
                process_names: vec![name.clone()],
                path_regex: if regex.is_empty() {
                    Vec::new()
                } else {
                    vec![regex]
                },
            };
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let reload = reload.clone();
            let dialog = dialog.clone();
            let notify_name = app_name.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                match client.add_app(request).await {
                    Ok(_) => {
                        ctx.notify(format!("{} добавлено", notify_name));
                        dialog.close();
                        reload();
                    }
                    Err(error) => ctx.notify(format!("Не удалось: {error}")),
                }
            });
        });
    }

    dialog.present();
}
