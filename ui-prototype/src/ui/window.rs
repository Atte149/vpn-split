//! Application shell.
//!
//! AdwNavigationSplitView with a sidebar and one PreferencesPage per screen.
//! The shell owns the toast overlay so any page can raise a toast through Ctx.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;

use crate::client::DaemonClient;
use crate::ui::{apps, dashboard, domains, learning, logs, routes, servers, settings, unlocker, Ctx, Page};

fn nav_row(icon: &str, label: &str) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    content.set_margin_top(8);
    content.set_margin_bottom(8);
    content.set_margin_start(10);
    content.set_margin_end(10);
    let image = gtk::Image::from_icon_name(icon);
    let text = gtk::Label::new(Some(label));
    text.set_xalign(0.0);
    content.append(&image);
    content.append(&text);
    row.set_child(Some(&content));
    row
}

pub fn build(app: &adw::Application, client: Rc<dyn DaemonClient>) -> adw::ApplicationWindow {
    let toast_overlay = adw::ToastOverlay::new();
    let toast: Rc<dyn Fn(&str)> = {
        let overlay = toast_overlay.clone();
        Rc::new(move |message: &str| {
            overlay.add_toast(adw::Toast::new(message));
        })
    };
    let ctx = Ctx::new(client, toast);

    let pages: Vec<(&str, &str, Page)> = vec![
        (
            "Обзор",
            "network-vpn-symbolic",
            dashboard::build(ctx.clone()),
        ),
        (
            "Приложения",
            "applications-utilities-symbolic",
            apps::build(ctx.clone()),
        ),
        (
            "Домены",
            "network-workgroup-symbolic",
            domains::build(ctx.clone()),
        ),
        (
            "Обучение",
            "emblem-system-symbolic",
            learning::build(ctx.clone()),
        ),
        (
            "Серверы",
            "network-server-symbolic",
            servers::build(ctx.clone()),
        ),
        ("Маршруты", "view-list-symbolic", routes::build(ctx.clone())),
        (
            "Журнал",
            "utilities-terminal-symbolic",
            logs::build(ctx.clone()),
        ),
        (
            "Настройки",
            "preferences-system-symbolic",
            settings::build(ctx.clone()),
        ),
        (
            "Antigravity",
            "security-high-symbolic",
            unlocker::build(ctx.clone()),
        ),
    ];

    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(150);
    stack.set_vexpand(true);
    stack.set_hexpand(true);
    for (index, page) in pages.iter().enumerate() {
        stack.add_named(&page.2.root, Some(&format!("page-{index}")));
    }

    // Content header -------------------------------------------------------
    let content_header = adw::HeaderBar::new();
    let title_label = gtk::Label::new(Some("Обзор"));
    title_label.add_css_class("title");
    content_header.set_title_widget(Some(&title_label));
    let refresh_button = gtk::Button::from_icon_name("view-refresh-symbolic");
    refresh_button.add_css_class("flat");
    refresh_button.set_tooltip_text(Some("Обновить страницу"));
    content_header.pack_end(&refresh_button);

    let content_toolbar = adw::ToolbarView::new();
    content_toolbar.add_top_bar(&content_header);
    content_toolbar.set_content(Some(&stack));

    // Sidebar --------------------------------------------------------------
    let sidebar_header = adw::HeaderBar::new();
    let sidebar_title = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let name = gtk::Label::new(Some("VPN Split"));
    name.add_css_class("title");
    name.set_xalign(0.0);
    let tagline = gtk::Label::new(Some("раздельное туннелирование"));
    tagline.add_css_class("caption");
    tagline.add_css_class("dim-label");
    tagline.set_xalign(0.0);
    sidebar_title.append(&name);
    sidebar_title.append(&tagline);
    sidebar_header.set_title_widget(Some(&sidebar_title));

    let list = gtk::ListBox::new();
    list.add_css_class("navigation-sidebar");
    list.set_selection_mode(gtk::SelectionMode::Single);
    for (index, page) in pages.iter().enumerate() {
        let row = nav_row(page.1, page.0);
        row.set_activatable(true);
        list.append(&row);
        let _ = index;
    }

    let sidebar_scroll = gtk::ScrolledWindow::new();
    sidebar_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    sidebar_scroll.set_child(Some(&list));
    sidebar_scroll.set_vexpand(true);

    let sidebar_toolbar = adw::ToolbarView::new();
    sidebar_toolbar.add_top_bar(&sidebar_header);
    sidebar_toolbar.set_content(Some(&sidebar_scroll));

    // Navigation -----------------------------------------------------------
    let titles: Vec<String> = pages.iter().map(|page| page.0.to_string()).collect();
    let reloads: Vec<Rc<dyn Fn()>> = pages.iter().map(|page| page.2.reload.clone()).collect();
    let current = Rc::new(Cell::new(0usize));

    {
        let stack = stack.clone();
        let title_label = title_label.clone();
        let titles = titles.clone();
        let reloads = reloads.clone();
        let current = current.clone();
        list.connect_row_selected(move |_, row| {
            let Some(row) = row else {
                return;
            };
            let index = row.index().max(0) as usize;
            if index >= titles.len() {
                return;
            }
            stack.set_visible_child_name(&format!("page-{index}"));
            title_label.set_text(&titles[index]);
            current.set(index);
            (reloads[index])();
        });
    }

    {
        let reloads = reloads.clone();
        let current = current.clone();
        refresh_button.connect_clicked(move |_| {
            let index = current.get();
            if index < reloads.len() {
                (reloads[index])();
            }
        });
    }

    let sidebar_page = adw::NavigationPage::builder()
        .title("VPN Split")
        .child(&sidebar_toolbar)
        .build();
    let content_page = adw::NavigationPage::builder()
        .title("Обзор")
        .child(&content_toolbar)
        .build();

    let split = adw::NavigationSplitView::new();
    split.set_sidebar(Some(&sidebar_page));
    split.set_content(Some(&content_page));
    toast_overlay.set_child(Some(&split));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("VPN Split")
        .default_width(1180)
        .default_height(780)
        .content(&toast_overlay)
        .build();

    if let Some(row) = list.row_at_index(0) {
        list.select_row(Some(&row));
    }

    window
}
