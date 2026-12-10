//! `tdcat-gui` — the Windows GUI without a console window.
#![cfg_attr(windows, windows_subsystem = "windows")]
fn main() {
    tdcat_app::gui::run();
}
