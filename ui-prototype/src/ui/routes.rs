//! Routes screen: the routing preset and the policies that decide where
//! traffic goes. Changes are applied immediately through update_routing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::model::{LearningMode, ModePreset, Route, RoutingSettings};
use crate::ui::widgets::{self, PageShell};
use crate::ui::{Ctx, Page};

pub fn build(ctx: Ctx) -> Page {
    let shell = PageShell::new(
        "view-list-symbolic",
        "Маршрутизация недоступна",
        "Демон не вернул политику маршрутизации.",
    );
    let reload_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let suppress = Rc::new(Cell::new(false));
    let saving = Rc::new(Cell::new(false));

    // Routing policy --------------------------------------------------------
    let policy_group = widgets::group(
        "Политика маршрутизации",
        "Режим — это общий шаблон. Демон всё равно применяет правила приложений и направлений поверх него.",
    );

    let preset = adw::ComboRow::builder().title("Режим").build();
    let preset_labels: Vec<&str> = ModePreset::ALL
        .iter()
        .map(|preset| preset.short_label())
        .collect();
    preset.set_model(Some(&gtk::StringList::new(&preset_labels)));

    let ru_direct = adw::SwitchRow::builder()
        .title("Российские домены — напрямую")
        .subtitle("Записи RU geosite обходят туннель даже в VPN-режимах.")
        .build();

    let learning = adw::ComboRow::builder()
        .title("Обучение")
        .subtitle("Как быстро неудачный маршрут заменяется изученным.")
        .build();
    let learning_labels: Vec<&str> = [
        LearningMode::Off,
        LearningMode::Normal,
        LearningMode::Aggressive,
    ]
    .iter()
    .map(|mode| mode.label())
    .collect();
    learning.set_model(Some(&gtk::StringList::new(&learning_labels)));

    let default_route = adw::ComboRow::builder()
        .title("Маршрут по умолчанию")
        .subtitle("Используется, когда не совпало ни одно правило приложения, домена или geosite.")
        .build();
    default_route.set_model(Some(&gtk::StringList::new(&[
        "Через VPN", "Напрямую",
    ])));

    policy_group.add(&preset);
    policy_group.add(&ru_direct);
    policy_group.add(&learning);
    policy_group.add(&default_route);
    shell.content.add(&policy_group);

    // Leak protection -------------------------------------------------------
    let protection_group = widgets::group(
        "Защита от утечек",
        "Действуют во всех режимах и сохраняются вместе с остальными настройками маршрутизации.",
    );
    let ipv6 = adw::SwitchRow::builder()
        .title("Блокировать IPv6")
        .subtitle("IPv6-запросы и трафик отбрасываются, пока туннель включён.")
        .build();
    let fail_open = adw::SwitchRow::builder()
        .title("Открытый при сбое")
        .subtitle("Всегда включён: при падении туннеля трафик не блокируется.")
        .active(true)
        .sensitive(false)
        .build();
    protection_group.add(&ipv6);
    protection_group.add(&fail_open);
    shell.content.add(&protection_group);

    let apply: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let preset = preset.clone();
        let ru_direct = ru_direct.clone();
        let learning = learning.clone();
        let default_route = default_route.clone();
        let ipv6 = ipv6.clone();
        let fail_open = fail_open.clone();
        let suppress = suppress.clone();
        let saving = saving.clone();
        let reload_slot = reload_slot.clone();

        Rc::new(move || {
            if suppress.get() || saving.get() {
                return;
            }

            let settings = RoutingSettings {
                preset: ModePreset::from_index(preset.selected()),
                ru_direct: ru_direct.is_active(),
                learning: LearningMode::from_index(learning.selected()),
                default_route: Route::from_index(default_route.selected()),
                ipv6_blocked: ipv6.is_active(),
                fail_open: fail_open.is_active(),
            };

            saving.set(true);
            let client = ctx.client.clone();
            let ctx = ctx.clone();
            let saving = saving.clone();
            let reload = widgets::reload_handle(&reload_slot);

            gtk::glib::MainContext::default().spawn_local(async move {
                let result = client.update_routing(settings).await;
                saving.set(false);
                match result {
                    Ok(()) => {
                        ctx.notify("Маршрутизация обновлена. Служба перезапускается, подождите…");
                        let reload = reload.clone();
                        gtk::glib::timeout_add_seconds_local_once(5, move || reload());
                    }
                    Err(error) => {
                        ctx.notify(format!("Не удалось: {error}"));
                        reload();
                    }
                }
            });
        })
    };

    {
        let apply = apply.clone();
        let suppress = suppress.clone();
        let preset = preset.clone();
        preset.connect_selected_notify(move |row| {
            if suppress.get() {
                return;
            }
            row.set_subtitle(ModePreset::from_index(row.selected()).description());
            apply();
        });
    }
    {
        let apply = apply.clone();
        ru_direct.connect_active_notify(move |_| apply());
    }
    {
        let apply = apply.clone();
        let learning = learning.clone();
        let suppress = suppress.clone();
        learning.connect_selected_notify(move |row| {
            if suppress.get() {
                return;
            }
            row.set_subtitle(LearningMode::from_index(row.selected()).description());
            apply();
        });
    }
    {
        let apply = apply.clone();
        default_route.connect_selected_notify(move |_| apply());
    }
    {
        let apply = apply.clone();
        ipv6.connect_active_notify(move |_| apply());
    }
    {
        let apply = apply.clone();
        fail_open.connect_active_notify(move |_| apply());
    }

    let reload: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let shell = shell.clone();
        let preset = preset.clone();
        let ru_direct = ru_direct.clone();
        let learning = learning.clone();
        let default_route = default_route.clone();
        let ipv6 = ipv6.clone();
        let fail_open = fail_open.clone();
        let suppress = suppress.clone();

        Rc::new(move || {
            shell.loading();
            let client = ctx.client.clone();
            let shell = shell.clone();
            let preset = preset.clone();
            let ru_direct = ru_direct.clone();
            let learning = learning.clone();
            let default_route = default_route.clone();
            let ipv6 = ipv6.clone();
            let fail_open = fail_open.clone();
            let suppress = suppress.clone();

            gtk::glib::MainContext::default().spawn_local(async move {
                match client.routing().await {
                    Ok(settings) => {
                        suppress.set(true);
                        preset.set_selected(settings.preset.to_index());
                        preset.set_subtitle(settings.preset.description());
                        ru_direct.set_active(settings.ru_direct);
                        learning.set_selected(settings.learning.to_index());
                        learning.set_subtitle(settings.learning.description());
                        default_route.set_selected(settings.default_route.to_index());
                        ipv6.set_active(settings.ipv6_blocked);
                        fail_open.set_active(settings.fail_open);
                        suppress.set(false);

                        shell.clear_error();
                        shell.ready();
                    }
                    Err(error) => {
                        shell.error(&error);
                        shell.show_error_page("Не удалось загрузить маршрутизацию", &error.to_string());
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
