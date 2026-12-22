use adw::prelude::*;
use clickwell_app::{ui::World, window};

fn main() -> gtk::glib::ExitCode {
    let app = adw::Application::builder().application_id(clickwell_core::app_id()).build();
    app.connect_startup(|_| adw::StyleManager::default().set_color_scheme(adw::ColorScheme::PreferDark));
    app.connect_activate(|app| match app.active_window() {
        Some(w) => w.present(),
        None => window::build(app, World::real()).window.present(),
    });
    app.run_with_args(&[] as &[&str])
}
