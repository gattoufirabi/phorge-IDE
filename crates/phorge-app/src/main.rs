#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Phorge: a customizable multi-language IDE (PHP, JS / TS, Python, Go).
//!
//! Usage: `phorge [PROJECT_DIR | FILE]`

mod ai_tools;
mod analysis;
mod api_export;
mod app;
mod apps;
mod commands;
mod community;
mod database;
mod deploy;
mod diff;
mod docker;
mod editor;
mod file_ops;
mod find_bar;
mod framework;
mod git;
mod http_client;
mod icons;
mod images;
mod installers;
mod interpreter;
mod js;
mod local_history;
mod markdown_view;
mod palette;
mod panels;
mod plugin_install;
mod plugin_routes;
mod settings_ui;
mod tasks;
mod terminal;
mod testing;
mod theme;
mod toolchains;
mod updates;
mod wasm;

fn main() -> eframe::Result {
    // `phorge --mcp <file>`: how an AI assistant reaches the running IDE.
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == "--mcp") {
        let file = std::path::PathBuf::from(args.next().unwrap_or_default());
        if let Err(e) = phorge_ai::ide_server::bridge(&file) {
            eprintln!("Cannot reach Phorge (is it still running?): {e}");
            std::process::exit(1);
        }
        std::process::exit(0);
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let initial = std::env::args_os().nth(1).map(std::path::PathBuf::from);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Phorge")
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([640.0, 400.0])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../../../packaging/phorge.png"))
                    .unwrap_or_default(),
            ),
        persist_window: true,
        ..Default::default()
    };
    eframe::run_native(
        "Phorge",
        options,
        Box::new(move |cc| Ok(Box::new(app::PhorgeApp::new(cc, initial)))),
    )
}
