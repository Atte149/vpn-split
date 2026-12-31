//! Small shared widgets. Deliberately few: Adwaita rows do most of the work,
//! and CSS is limited to badges and a couple of numeric labels.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::client::ClientError;
use crate::model::LogLevel;

/// A screen scaffold: optional error banner, loading spinner, content and an
/// empty/error status page, all in one stack.
#[derive(Clone)]
pub struct PageShell {
    pub root: gtk::Box,
    pub stack: gtk::Stack,
    pub banner: adw::Banner,
    pub content: adw::PreferencesPage,
    pub empty: adw::StatusPage,
}

impl PageShell {
    pub fn new(icon: &str, title: &str, description: &str) -> Self {
        let banner = adw::Banner::new("");
        banner.set_revealed(false);

        let content = adw::PreferencesPage::new();
        content.set_vexpand(true);

        let empty = adw::StatusPage::builder()
            .icon_name(icon)
            .title(title)
            .description(description)
            .vexpand(true)
            .build();

        let loading = gtk::Box::new(gtk::Orientation::Vertical, 12);
        loading.set_valign(gtk::Align::Center);
        loading.set_halign(gtk::Align::Center);
        loading.set_vexpand(true);
        let spinner = gtk::Spinner::new();
        spinner.set_size_request(32, 32);
        spinner.start();
        let label = dim_label("Связь с vpnsplitd…");
        loading.append(&spinner);
        loading.append(&label);

        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.set_hexpand(true);
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(120);
        stack.add_named(&loading, Some("loading"));
        stack.add_named(&content, Some("content"));
        stack.add_named(&empty, Some("empty"));

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&banner);
        root.append(&stack);

        Self {
            root,
            stack,
            banner,
            content,
            empty,
        }
    }

    /// Put an action button on the empty/error page and return it so the caller
    /// can connect it once, before the first reload.
    pub fn action_button(&self, label: &str) -> gtk::Button {
        let button = suggested_button(label);
        button.set_halign(gtk::Align::Center);
        self.empty.set_child(Some(&button));
        button
    }

    pub fn loading(&self) {
        self.stack.set_visible_child_name("loading");
    }

    pub fn ready(&self) {
        self.banner.set_revealed(false);
        self.stack.set_visible_child_name("content");
    }

    pub fn show_empty(&self) {
        self.stack.set_visible_child_name("empty");
    }

    pub fn show_error_page(&self, title: &str, description: &str) {
        self.empty.set_title(title);
        self.empty.set_description(Some(description));
        self.stack.set_visible_child_name("empty");
    }

    /// Non-fatal error: keep whatever is on screen and show a banner.
    pub fn error(&self, error: &ClientError) {
        self.banner.set_title(&error.to_string());
        self.banner.set_revealed(true);
    }

    pub fn clear_error(&self) {
        self.banner.set_revealed(false);
    }
}

/// Closure that calls the page's current reload hook, if the page has already
/// installed one. Rows created during the first reload can use this safely.
pub fn reload_handle(slot: &Rc<RefCell<Option<Rc<dyn Fn()>>>>) -> Rc<dyn Fn()> {
    let slot = slot.clone();
    Rc::new(move || {
        if let Some(reload) = slot.borrow().clone() {
            reload();
        }
    })
}

pub fn group(title: &str, description: &str) -> adw::PreferencesGroup {
    adw::PreferencesGroup::builder()
        .title(title)
        .description(description)
        .build()
}

/// A label-only row: the row title on the left, a dim value on the right.
/// The label is returned so the page can update it without rebuilding the row.
pub fn value_row(title: &str) -> (adw::ActionRow, gtk::Label) {
    let row = adw::ActionRow::builder().title(title).build();
    let label = gtk::Label::new(None);
    label.add_css_class("dim-label");
    label.add_css_class("numeric");
    row.add_suffix(&label);
    (row, label)
}

pub fn dim_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("dim-label");
    label.set_xalign(0.0);
    label
}

pub fn mono_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("mono");
    label.add_css_class("dim-label");
    label.set_xalign(0.0);
    label
}

pub fn pill(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("pill");
    label.set_valign(gtk::Align::Center);
    if !class.is_empty() {
        label.add_css_class(class);
    }
    label
}

pub fn latency_pill(latency_ms: Option<u32>) -> gtk::Label {
    match latency_ms {
        Some(ms) => pill(&format!("{} мс", ms), latency_class(ms)),
        None => pill("нет замера", "pill-neutral"),
    }
}

pub fn latency_class(latency_ms: u32) -> &'static str {
    if latency_ms < 70 {
        "pill-good"
    } else if latency_ms < 150 {
        "pill-warn"
    } else {
        "pill-bad"
    }
}

pub fn level_pill(level: LogLevel) -> gtk::Label {
    let class = match level {
        LogLevel::Info => "pill-neutral",
        LogLevel::Warning => "pill-warn",
        LogLevel::Error => "pill-bad",
    };
    pill(level.label(), class)
}

pub fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.add_css_class("flat");
    button.set_tooltip_text(Some(tooltip));
    button.set_valign(gtk::Align::Center);
    button
}

pub fn text_button(label: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class("flat");
    button.set_valign(gtk::Align::Center);
    button
}

pub fn suggested_button(label: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class("suggested-action");
    button.set_valign(gtk::Align::Center);
    button
}

/// Remove every row from a preferences group before re-rendering it.
///
/// AdwPreferencesGroup keeps its rows in a private GtkListBox; the direct
/// children of the widget are internal header boxes. Walking the tree to the
/// list box avoids "tried to remove non-child" criticals from libadwaita.
pub fn clear_group(group: &adw::PreferencesGroup) {
    clear_rows_below(group.upcast_ref::<gtk::Widget>());
}

fn clear_rows_below(widget: &gtk::Widget) {
    if let Some(list) = widget.downcast_ref::<gtk::ListBox>() {
        clear_list(list);
        return;
    }

    let mut child = widget.first_child();
    while let Some(node) = child {
        child = node.next_sibling();
        clear_rows_below(&node);
    }
}

pub fn clear_list(list: &gtk::ListBox) {
    let mut child = list.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        list.remove(&widget);
    }
}

/// A row that explains an empty list without an own status page.
pub fn empty_row(text: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(text).build();
    row.set_activatable(false);
    row.set_sensitive(false);
    row
}

pub fn percent(fraction: f64) -> String {
    format!("{:.0}%", (fraction * 100.0).clamp(0.0, 100.0))
}

/// Replace the text and state class of a pill in place.
pub fn set_pill(label: &gtk::Label, text: &str, class: &str) {
    label.set_text(text);
    for candidate in ["pill-good", "pill-warn", "pill-bad", "pill-neutral"] {
        label.remove_css_class(candidate);
    }
    if !class.is_empty() {
        label.add_css_class(class);
    }
}

pub fn set_latency(label: &gtk::Label, latency_ms: Option<u32>) {
    match latency_ms {
        Some(ms) => set_pill(label, &format!("{} мс", ms), latency_class(ms)),
        None => set_pill(label, "нет замера", "pill-neutral"),
    }
}
