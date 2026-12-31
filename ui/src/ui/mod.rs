//! GTK4 / libadwaita layer.
//!
//! One module per screen. Each screen returns a Page: a root widget plus a
//! reload closure, so the shell can refresh data every time it is shown.

pub mod app_chooser;
pub mod apps;
pub mod dashboard;
pub mod domains;
pub mod learning;
pub mod logs;
pub mod routes;
pub mod servers;
pub mod settings;
pub mod unlocker;
pub mod widgets;
pub mod window;

use std::rc::Rc;

use crate::client::DaemonClient;

/// Shared page context: the daemon client plus a way to raise a toast.
#[derive(Clone)]
pub struct Ctx {
    pub client: Rc<dyn DaemonClient>,
    toast: Rc<dyn Fn(&str)>,
}

impl Ctx {
    pub fn new(client: Rc<dyn DaemonClient>, toast: Rc<dyn Fn(&str)>) -> Self {
        Self { client, toast }
    }

    pub fn notify(&self, message: impl AsRef<str>) {
        (self.toast)(message.as_ref());
    }
}

/// A screen: its root widget and the refresh hook used by the shell.
#[derive(Clone)]
pub struct Page {
    pub root: gtk::Widget,
    pub reload: Rc<dyn Fn()>,
}
