//! vpn-split - GTK4 / libadwaita prototype user interface.
//!
//! The prototype talks to a DaemonClient trait. The real control socket is the
//! default; set VPNSPLIT_CLIENT=mock to develop without a daemon.

mod antigravity;
mod app;
mod app_match;
mod client;
mod desktop;
mod mock;
mod model;
mod service;
mod tray;
mod ui;

fn main() -> gtk::glib::ExitCode {
    app::run()
}
