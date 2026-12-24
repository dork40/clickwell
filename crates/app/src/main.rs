use adw::prelude::*;
use clickwell_app::{ui::World, window};
use clickwell_core::devices::openrgb;
use gtk::glib;

fn main() -> glib::ExitCode {
    let app = adw::Application::builder().application_id(clickwell_core::app_id()).build();
    app.connect_startup(|app| {
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::PreferDark);
        for signal in [1, 2, 15] {
            let app = app.downgrade();
            glib_unix::unix_signal_add_local(signal, move || {
                if let Some(app) = app.upgrade() {
                    app.windows().iter().for_each(|w| w.close()); // saves what was waiting
                    app.quit();
                }
                glib::ControlFlow::Break
            });
        }
    });
    app.connect_activate(|app| match app.active_window() {
        Some(w) => w.present(),
        None => window::build(app, World::real()).window.present(),
    });
    let code = app.run_with_args(&[] as &[&str]);
    openrgb::stop_server(); // only if Clickwell started it
    code
}
