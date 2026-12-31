//! Antigravity Unlocker screen adapted natively onto vpn-split.
//!
//! Replaces the old 91%-CPU eframe window and standalone ag_proxy daemon:
//! patching is event-driven via systemd `.path`, and traffic is routed through
//! `vpnsplit0` (`mihomo` TUN) using app rules and pinned gate domains.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::antigravity::{self, AntigravitySnapshot, GateLogEvent};
use crate::model::{ConnectionState, Status};
use crate::ui::widgets::{self, PageShell};
use crate::ui::{Ctx, Page};

fn state_pill_text(state: &str) -> (&'static str, &'static str) {
    match state {
        "patched" => ("пропатчен", "pill-good"),
        "patched_with_legacy_proxy_var" => ("старый AG_LS_PROXY", "pill-warn"),
        "unpatched" => ("не пропатчен", "pill-bad"),
        _ => ("нет сигнатуры", "pill-neutral"),
    }
}

fn gate_verdict_text(verdict: &str) -> (&'static str, &'static str) {
    match verdict {
        "working" => ("работает", "pill-good"),
        "region_refused" => ("отказ региона 400", "pill-bad"),
        _ => ("нет данных", "pill-neutral"),
    }
}

fn event_row(ev: &GateLogEvent) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(&ev.line)
        .subtitle(&ev.file)
        .build();
    row.set_title_lines(2);
    row.set_tooltip_text(Some(&ev.line));

    let (badge, class) = match ev.kind.as_str() {
        "response_ok" => ("ResponseID", "pill-good"),
        "region_refused" => ("Отказ 400", "pill-bad"),
        "oauth" => ("OAuth", "pill-neutral"),
        _ => ("Гейт", "pill-warn"),
    };
    row.add_prefix(&widgets::pill(badge, class));

    let stamp = widgets::mono_label(&ev.stamp);
    stamp.add_css_class("log-time");
    row.add_suffix(&stamp);
    row
}

pub fn build(ctx: Ctx) -> Page {
    let shell = PageShell::new(
        "security-high-symbolic",
        "Antigravity недоступен",
        "Не удалось получить статус через vpnctl antigravity.",
    );
    let reload_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let suppress = Rc::new(Cell::new(false));
    let busy = Rc::new(Cell::new(false));
    let cached_snap: Rc<RefCell<Option<AntigravitySnapshot>>> = Rc::new(RefCell::new(None));
    let cached_vpn: Rc<RefCell<Option<Status>>> = Rc::new(RefCell::new(None));

    // Status group ---------------------------------------------------------
    let status_group = widgets::group(
        "Обход региона Antigravity",
        "Работает нативно через туннель vpn-split без отдельного прокси и без фоновой нагрузки на CPU.",
    );

    let vpn_row = adw::ActionRow::builder().title("Туннель vpn-split").build();
    let vpn_pill = widgets::pill("проверка", "pill-neutral");
    vpn_row.add_suffix(&vpn_pill);

    let gate_row = adw::ActionRow::builder().title("Проверка по логам LS").build();
    let gate_pill = widgets::pill("нет данных", "pill-neutral");
    gate_row.add_suffix(&gate_pill);

    let routing_row = adw::ActionRow::builder()
        .title("Маршрутизация в vpn-split")
        .subtitle("Приложение agy + gate-домены cloudcode-pa")
        .build();
    let routing_pill = widgets::pill("неизвестно", "pill-neutral");
    routing_row.add_suffix(&routing_pill);

    let (account_row, account_value) = widgets::value_row("Аккаунт OAuth");
    let (counters_row, counters_value) = widgets::value_row("Ответы / отказы");

    status_group.add(&vpn_row);
    status_group.add(&gate_row);
    status_group.add(&routing_row);
    status_group.add(&account_row);
    status_group.add(&counters_row);
    shell.content.add(&status_group);

    // Controls group -------------------------------------------------------
    let controls_group = widgets::group(
        "Управление и автопатч",
        "Событийный systemd .path перепатчивает agy только при обновлении бинарника (0% CPU в простое).",
    );

    let autopatch_switch = adw::SwitchRow::builder()
        .title("Автопатч при обновлении agy")
        .subtitle("Включить vpn-split-antigravity.path для мгновенного патча после автообновления")
        .build();

    let actions_row = adw::ActionRow::builder()
        .title("Применение патча и правил VPN")
        .subtitle("Патчит ineligible, убирает старый AG_LS_PROXY и закрепляет домены в vpnsplitd")
        .build();
    let patch_btn = widgets::suggested_button("Патчить и привязать");
    let unpatch_btn = widgets::text_button("Откатить");
    let report_btn = widgets::text_button("Копировать отчёт");
    let btn_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    btn_box.append(&report_btn);
    btn_box.append(&unpatch_btn);
    btn_box.append(&patch_btn);
    actions_row.add_suffix(&btn_box);

    let legacy_row = adw::ActionRow::builder()
        .title("Старые сервисы / hosts-блок bypass")
        .subtitle("Не обнаружены")
        .build();
    let legacy_btn = widgets::text_button("Отключить legacy");
    legacy_row.add_suffix(&legacy_btn);
    legacy_row.set_visible(false);

    controls_group.add(&autopatch_switch);
    controls_group.add(&actions_row);
    controls_group.add(&legacy_row);
    shell.content.add(&controls_group);

    // Targets & logs groups ------------------------------------------------
    let targets_group = widgets::group(
        "Обнаруженные установки",
        "Бинарники CLI и файлы IDE, к которым применяется патч.",
    );
    shell.content.add(&targets_group);

    let logs_group = widgets::group(
        "События гейта в логах Antigravity",
        "Свежие ResponseID и возможные отказы региона из ~/.gemini/antigravity-cli/log.",
    );
    shell.content.add(&logs_group);

    // Render helper --------------------------------------------------------
    let render: Rc<dyn Fn(AntigravitySnapshot, Option<Status>)> = {
        let shell = shell.clone();
        let vpn_row = vpn_row.clone();
        let vpn_pill = vpn_pill.clone();
        let gate_row = gate_row.clone();
        let gate_pill = gate_pill.clone();
        let routing_row = routing_row.clone();
        let routing_pill = routing_pill.clone();
        let account_value = account_value.clone();
        let counters_value = counters_value.clone();
        let autopatch_switch = autopatch_switch.clone();
        let legacy_row = legacy_row.clone();
        let targets_group = targets_group.clone();
        let logs_group = logs_group.clone();
        let suppress = suppress.clone();
        let cached_snap = cached_snap.clone();
        let cached_vpn = cached_vpn.clone();

        Rc::new(move |snap, vpn_status| {
            *cached_snap.borrow_mut() = Some(snap.clone());
            *cached_vpn.borrow_mut() = vpn_status.clone();

            if let Some(st) = &vpn_status {
                match st.connection {
                    ConnectionState::Connected => {
                        let srv = st.server.as_deref().unwrap_or("подключён");
                        vpn_row.set_subtitle(srv);
                        widgets::set_pill(&vpn_pill, "подключён", "pill-good");
                    }
                    ConnectionState::Connecting => {
                        vpn_row.set_subtitle("Идёт подключение…");
                        widgets::set_pill(&vpn_pill, "подключение", "pill-warn");
                    }
                    _ => {
                        vpn_row.set_subtitle("Без VPN-туннеля запросы к Google могут получать 400");
                        widgets::set_pill(&vpn_pill, "отключён", "pill-bad");
                    }
                }
            } else {
                vpn_row.set_subtitle("Не удалось опросить vpnsplitd");
                widgets::set_pill(&vpn_pill, "недоступен", "pill-warn");
            }

            let (verdict_lbl, verdict_cls) = gate_verdict_text(&snap.status.gate.verdict);
            widgets::set_pill(&gate_pill, verdict_lbl, verdict_cls);
            gate_row.set_subtitle(&format!(
                "Последний ResponseID: {}  ·  Последний отказ: {}",
                snap.status.gate.last_ok_stamp.as_deref().unwrap_or("—"),
                snap.status.gate.last_refusal_stamp.as_deref().unwrap_or("нет"),
            ));

            if snap.routing.app_enabled && snap.routing.domains_pinned {
                widgets::set_pill(&routing_pill, "agy + домены", "pill-good");
                routing_row.set_subtitle("agy и cloudcode-pa закреплены за proxy");
            } else if snap.routing.app_enabled {
                widgets::set_pill(&routing_pill, "только agy", "pill-warn");
                routing_row.set_subtitle("Рекомендуется закрепить gate-домены через «Патчить и привязать»");
            } else {
                widgets::set_pill(&routing_pill, "не настроено", "pill-bad");
                routing_row.set_subtitle("Нажмите «Патчить и привязать» для включения правил");
            }

            account_value.set_text(snap.status.gate.account.as_deref().unwrap_or("—"));
            counters_value.set_text(&format!(
                "{} / {}",
                snap.status.gate.ok_count, snap.status.gate.refusal_count
            ));

            suppress.set(true);
            autopatch_switch.set_active(snap.status.autopatch_enabled);
            suppress.set(false);

            let has_legacy = snap.status.legacy_env_present
                || snap.status.legacy_hosts_present
                || !snap.status.legacy_services_active.is_empty();
            legacy_row.set_visible(has_legacy);
            if has_legacy {
                let mut parts = Vec::new();
                if snap.status.legacy_env_present {
                    parts.push("файл AG_LS_PROXY".to_string());
                }
                if snap.status.legacy_hosts_present {
                    parts.push("блок ANTIGRAVITY-BYPASS-RUSSIA в /etc/hosts".to_string());
                }
                if !snap.status.legacy_services_active.is_empty() {
                    parts.push(snap.status.legacy_services_active.join(", "));
                }
                legacy_row.set_subtitle(&parts.join(" · "));
            }

            widgets::clear_group(&targets_group);
            if snap.status.targets.is_empty() {
                targets_group.add(&widgets::empty_row(
                    "Antigravity CLI / IDE не найдены в стандартных путях.",
                ));
            } else {
                for t in &snap.status.targets {
                    let subtitle = format!(
                        "{} МБ · ineligible: {} · inexigible: {} · AG_LS_PROXY: {}",
                        t.size_bytes / (1024 * 1024),
                        t.ineligible_count,
                        t.inexigible_count,
                        t.legacy_proxy_var_count
                    );
                    let row = adw::ActionRow::builder()
                        .title(&t.path)
                        .subtitle(&subtitle)
                        .build();
                    let (lbl, cls) = state_pill_text(&t.state);
                    row.add_suffix(&widgets::pill(lbl, cls));
                    targets_group.add(&row);
                }
            }

            widgets::clear_group(&logs_group);
            if snap.status.gate.recent_events.is_empty() {
                logs_group.add(&widgets::empty_row("Событий гейта в недавних логах не найдено."));
            } else {
                for ev in &snap.status.gate.recent_events {
                    logs_group.add(&event_row(ev));
                }
            }

            shell.ready();
        })
    };

    // Reload hook ----------------------------------------------------------
    let reload: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let shell = shell.clone();
        let render = render.clone();
        let cached_snap = cached_snap.clone();
        Rc::new(move || {
            if cached_snap.borrow().is_none() {
                shell.loading();
            }
            let ctx = ctx.clone();
            let shell = shell.clone();
            let render = render.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let vpn_res = ctx.client.status().await.ok();
                match antigravity::fetch_status().await {
                    Ok(snap) => render(snap, vpn_res),
                    Err(err) => {
                        shell.show_error_page("Ошибка опроса Antigravity", &err);
                    }
                }
            });
        })
    };
    *reload_slot.borrow_mut() = Some(reload.clone());

    let empty_btn = shell.action_button("Повторить");
    {
        let reload = reload.clone();
        empty_btn.connect_clicked(move |_| reload());
    }

    // Signals --------------------------------------------------------------
    {
        let ctx = ctx.clone();
        let suppress = suppress.clone();
        let reload = reload.clone();
        autopatch_switch.connect_active_notify(move |sw| {
            if suppress.get() {
                return;
            }
            let enabled = sw.is_active();
            let ctx = ctx.clone();
            let reload = reload.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                match antigravity::set_autopatch(enabled).await {
                    Ok(()) => {
                        ctx.notify(if enabled {
                            "Автопатч при обновлении agy включён"
                        } else {
                            "Автопатч отключён"
                        });
                        reload();
                    }
                    Err(e) => ctx.notify(format!("Не удалось переключить автопатч: {e}")),
                }
            });
        });
    }

    {
        let ctx = ctx.clone();
        let busy = busy.clone();
        let render = render.clone();
        let patch_btn = patch_btn.clone();
        patch_btn.clone().connect_clicked(move |_| {
            if busy.get() {
                return;
            }
            busy.set(true);
            patch_btn.set_sensitive(false);
            let ctx = ctx.clone();
            let busy = busy.clone();
            let render = render.clone();
            let patch_btn = patch_btn.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let vpn_res = ctx.client.status().await.ok();
                match antigravity::apply_patch().await {
                    Ok(snap) => {
                        ctx.notify("Патч Antigravity и правила VPN применены");
                        render(snap, vpn_res);
                    }
                    Err(e) => ctx.notify(format!("Ошибка патча: {e}")),
                }
                patch_btn.set_sensitive(true);
                busy.set(false);
            });
        });
    }

    {
        let ctx = ctx.clone();
        let busy = busy.clone();
        let render = render.clone();
        unpatch_btn.connect_clicked(move |_| {
            if busy.get() {
                return;
            }
            busy.set(true);
            let ctx = ctx.clone();
            let busy = busy.clone();
            let render = render.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let vpn_res = ctx.client.status().await.ok();
                match antigravity::revert_patch().await {
                    Ok(snap) => {
                        ctx.notify("Патч Antigravity откачен");
                        render(snap, vpn_res);
                    }
                    Err(e) => ctx.notify(format!("Ошибка отката: {e}")),
                }
                busy.set(false);
            });
        });
    }

    {
        let ctx = ctx.clone();
        let render = render.clone();
        legacy_btn.connect_clicked(move |_| {
            let ctx = ctx.clone();
            let render = render.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let _ = antigravity::disable_legacy_services().await;
                let vpn_res = ctx.client.status().await.ok();
                if let Ok(snap) = antigravity::fetch_status().await {
                    render(snap, vpn_res);
                }
                ctx.notify("Старые сервисы ag_unlocker отключены");
            });
        });
    }

    {
        let ctx = ctx.clone();
        let cached_snap = cached_snap.clone();
        let cached_vpn = cached_vpn.clone();
        report_btn.connect_clicked(move |_| {
            if let Some(snap) = cached_snap.borrow().as_ref() {
                let text = antigravity::format_report(snap, cached_vpn.borrow().as_ref());
                if let Some(display) = gtk::gdk::Display::default() {
                    display.clipboard().set_text(&text);
                    ctx.notify("Отчёт Antigravity скопирован в буфер");
                }
            } else {
                ctx.notify("Сначала дождитесь загрузки статуса");
            }
        });
    }

    Page {
        root: shell.root.into(),
        reload,
    }
}
