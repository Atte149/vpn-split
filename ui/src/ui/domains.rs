//! Pinned destinations only. Learned rules live in the Learning tab; deleting
//! a pin returns the destination to the learning engine.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;

use crate::model::{parse_domain_list, DestinationRule, Route, RuleSource};
use crate::ui::widgets::{self, PageShell};
use crate::ui::{Ctx, Page};

fn route_dropdown(route: Route) -> gtk::DropDown {
    let dropdown = gtk::DropDown::from_strings(&["Через VPN", "Напрямую"]);
    dropdown.set_selected(route.to_index());
    dropdown.set_valign(gtk::Align::Center);
    dropdown.set_tooltip_text(Some("Маршрут для этого направления"));
    dropdown
}

fn rule_row(rule: &DestinationRule, ctx: &Ctx, reload: &Rc<dyn Fn()>) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(&rule.key)
        .subtitle(&format!(
            "{}  ·  закреплено вручную",
            rule.kind.label()
        ))
        .build();
    row.set_subtitle_lines(2);

    let icon = gtk::Image::from_icon_name("starred-symbolic");
    row.add_prefix(&icon);

    let current_route = rule.route;
    let original_route = current_route.to_index();
    let dropdown = route_dropdown(current_route);
    row.add_suffix(&dropdown);

    let remove = widgets::icon_button("user-trash-symbolic", "Удалить закреплённое правило");
    row.add_suffix(&remove);

    let busy = Rc::new(Cell::new(false));
    let suppress = Rc::new(Cell::new(false));

    {
        let ctx = ctx.clone();
        let reload = reload.clone();
        let key = rule.key.clone();
        let dropdown = dropdown.clone();
        let busy = busy.clone();
        let suppress = suppress.clone();

        dropdown.connect_selected_notify(move |dropdown| {
            if suppress.get() || busy.get() {
                return;
            }
            let selected = Route::from_index(dropdown.selected());
            if selected == current_route || selected == Route::Block {
                return;
            }

            busy.set(true);
            dropdown.set_sensitive(false);
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let reload = reload.clone();
            let dropdown = dropdown.clone();
            let key = key.clone();
            let busy = busy.clone();
            let suppress = suppress.clone();

            gtk::glib::MainContext::default().spawn_local(async move {
                let result = client.pin(&key, selected).await;
                busy.set(false);
                dropdown.set_sensitive(true);
                match result {
                    Ok(()) => {
                        ctx.notify(format!(
                            "{key}: теперь маршрут {}",
                            selected.label().to_lowercase()
                        ));
                        reload();
                    }
                    Err(error) => {
                        ctx.notify(format!("Не удалось: {error}"));
                        suppress.set(true);
                        dropdown.set_selected(original_route);
                        suppress.set(false);
                    }
                }
            });
        });
    }

    {
        let ctx = ctx.clone();
        let reload = reload.clone();
        let rule = rule.clone();
        let remove = remove.clone();
        remove.connect_clicked(move |button| {
            let button = button.clone();
            button.set_sensitive(false);
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let reload = reload.clone();
            let rule = rule.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                match client.remove_domain(&rule).await {
                    Ok(()) => {
                        ctx.notify(format!("{} откреплено; домен снова может быть изучен", rule.key));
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

    row
}

pub fn build(ctx: Ctx) -> Page {
    let shell = PageShell::new(
        "network-workgroup-symbolic",
        "Закреплённых направлений нет",
        "Здесь только ручные правила. Добавьте домен, IP-адрес или CIDR; автоматически изученные направления живут во вкладке «Обучение».",
    );
    let reload_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

    let group = widgets::group(
        "Закреплённые направления",
        "Эти правила не меняются обучением. Удаление возвращает домен обучению.",
    );
    let add_button = widgets::suggested_button("Добавить");
    group.set_header_suffix(Some(&add_button));
    shell.content.add(&group);

    let open_dialog: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let shell = shell.clone();
        let slot = reload_slot.clone();
        Rc::new(move || {
            let parent = shell.root.root().and_downcast::<gtk::Window>();
            let reload = widgets::reload_handle(&slot);
            open_add_dialog(parent.as_ref(), &ctx, reload);
        })
    };

    {
        let open_dialog = open_dialog.clone();
        add_button.connect_clicked(move |_| open_dialog.as_ref()());
    }
    let empty_action = shell.action_button("Добавить направление");
    {
        let open_dialog = open_dialog.clone();
        empty_action.connect_clicked(move |_| open_dialog.as_ref()());
    }

    let reload: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let shell = shell.clone();
        let group = group.clone();
        let slot = reload_slot.clone();

        Rc::new(move || {
            shell.loading();
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let shell = shell.clone();
            let group = group.clone();
            let reload = widgets::reload_handle(&slot);

            gtk::glib::MainContext::default().spawn_local(async move {
                match client.list_domains().await {
                    Ok(mut rules) => {
                        rules.retain(|rule| {
                            rule.source == RuleSource::Manual && rule.pinned
                        });
                        rules.sort_by(|left, right| left.key.cmp(&right.key));
                        widgets::clear_group(&group);
                        for rule in &rules {
                            group.add(&rule_row(rule, &ctx, &reload));
                        }

                        if rules.is_empty() {
                            shell.show_empty();
                        } else {
                            shell.clear_error();
                            shell.ready();
                        }
                    }
                    Err(error) => {
                        shell.error(&error);
                        shell.show_error_page("Не удалось загрузить направления", &error.to_string());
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

fn open_add_dialog(parent: Option<&gtk::Window>, ctx: &Ctx, reload: Rc<dyn Fn()>) {
    let dialog = adw::Window::new();
    dialog.set_title(Some("Добавить направления"));
    dialog.set_modal(true);
    dialog.set_default_size(600, 560);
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
    body.set_vexpand(true);

    let text_group = widgets::group(
        "Список направлений",
        "По одному в строке или через запятую. Можно вставить домены, IP-адреса и CIDR; `#` начинает комментарий.",
    );
    let text = gtk::TextView::new();
    text.set_wrap_mode(gtk::WrapMode::WordChar);
    text.set_monospace(true);
    text.set_top_margin(10);
    text.set_bottom_margin(10);
    text.set_left_margin(10);
    text.set_right_margin(10);
    text.set_size_request(-1, 220);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_child(Some(&text));
    scroll.add_css_class("card");
    text_group.add(&scroll);

    let count = widgets::dim_label("Направления не введены");
    text_group.add(&count);

    let route = adw::ComboRow::builder()
        .title("Маршрут")
        .subtitle("Применяется ко всем направлениям из списка.")
        .build();
    let routes = gtk::StringList::new(&["Через VPN", "Напрямую"]);
    route.set_model(Some(&routes));
    route.set_selected(Route::Proxy.to_index());
    text_group.add(&route);

    let from_file = widgets::text_button("Загрузить из файла");
    text_group.add(&from_file);

    body.append(&text_group);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&body));
    dialog.set_content(Some(&toolbar));

    {
        let dialog = dialog.clone();
        cancel.connect_clicked(move |_| dialog.close());
    }

    {
        let buffer = text.buffer();
        let count = count.clone();
        buffer.connect_changed(move |buffer| {
            let content = buffer.text(
                &buffer.start_iter(),
                &buffer.end_iter(),
                false,
            );
            let parsed = parse_domain_list(&content);
            if parsed.is_empty() {
                count.set_text("Направления не введены");
            } else {
                count.set_text(&format!("К добавлению: {}", parsed.len()));
            }
        });
    }

    {
        let text = text.clone();
        let dialog = dialog.clone();
        from_file.connect_clicked(move |_| {
            let dialog = dialog.clone();
            let text = text.clone();
            let file_dialog = gtk::FileDialog::new();
            file_dialog.open(
                Some(&dialog),
                None::<&gio::Cancellable>,
                move |result| {
                    let Ok(file) = result else {
                        return;
                    };
                    let Some(path) = file.path() else {
                        return;
                    };
                    match std::fs::read_to_string(&path) {
                        Ok(content) => {
                            let buffer = text.buffer();
                            buffer.set_text(&content);
                        }
                        Err(error) => {
                            eprintln!("failed to read {}: {error}", path.display());
                        }
                    }
                },
            );
        });
    }

    {
        let dialog = dialog.clone();
        let ctx = ctx.clone();
        let reload = reload.clone();
        let text = text.clone();
        add.connect_clicked(move |_| {
            let buffer = text.buffer();
            let content = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            let keys = parse_domain_list(&content);
            if keys.is_empty() {
                ctx.notify("Введите хотя бы одно направление");
                return;
            }
            let route = Route::from_index(route.selected());
            if route == Route::Block {
                ctx.notify("Блокировка направлений пока не поддерживается");
                return;
            }
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let reload = reload.clone();
            let dialog = dialog.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                match client.add_domains(keys, route).await {
                    Ok(result) => {
                        let mut message = format!("Добавлено: {}", result.added.len());
                        if !result.skipped.is_empty() {
                            message.push_str(&format!(", пропущено: {}", result.skipped.len()));
                        }
                        if !result.failed.is_empty() {
                            message.push_str(&format!(", ошибок: {}", result.failed.len()));
                            if let Some((key, error)) = result.failed.first() {
                                message.push_str(&format!(" ({key}: {error})"));
                            }
                        }
                        ctx.notify(message);
                        if result.added.is_empty() && !result.failed.is_empty() {
                            return;
                        }
                        dialog.close();
                        reload();
                    }
                    Err(error) => ctx.notify(format!("Не удалось: {error}")),
                }
            });
        });
    }

    dialog.present();
    text.grab_focus();
}
