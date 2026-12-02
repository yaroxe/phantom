#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]
#![allow(warnings)]

pub mod app;
pub mod config;
pub mod fx;
pub mod java;
pub mod launch;
pub mod modrinth;
pub mod server;
pub mod tabs;
pub mod theme;
pub mod updater;

use eframe::egui;

fn load_icon() -> Option<egui::IconData> {
    let png_bytes = include_bytes!("../phantom-64.png");
    if let Ok(img) = image::load_from_memory(png_bytes) {
        let rgba = img.to_rgba8();
        let (width, height) = rgba.dimensions();
        Some(egui::IconData {
            rgba: rgba.into_raw(),
            width,
            height,
        })
    } else {
        None
    }
}

fn parse_join_arg() -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let raw = if arg == "--join" {
            args.next().unwrap_or_default()
        } else if arg.starts_with("phantom://") {
            arg
        } else {
            continue;
        };
        let cleaned = raw
            .trim()
            .trim_start_matches("phantom://")
            .trim_start_matches("join/")
            .trim_end_matches('/')
            .to_string();
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    None
}

#[cfg(windows)]
fn register_phantom_uri_scheme() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe_str = exe.to_string_lossy();
    let cmd_val = format!("\"{}\" --join \"%1\"", exe_str);
    std::thread::spawn(move || {
        for args in [
            vec!["add", r"HKCU\Software\Classes\phantom", "/ve", "/d", "URL:Phantom Invite", "/f"],
            vec!["add", r"HKCU\Software\Classes\phantom", "/v", "URL Protocol", "/d", "", "/f"],
            vec!["add", r"HKCU\Software\Classes\phantom\shell\open\command", "/ve", "/d", &cmd_val, "/f"],
        ] {
            let _ = std::process::Command::new("reg")
                .args(args)
                .creation_flags(CREATE_NO_WINDOW)
                .output();
        }
    });
}

#[cfg(not(windows))]
fn register_phantom_uri_scheme() {}

fn main() -> eframe::Result<()> {
    register_phantom_uri_scheme();
    let pending_join = parse_join_arg();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Phantom Launcher")
        .with_inner_size([1280., 800.])
        .with_min_inner_size([900., 560.]);

    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "Phantom Launcher",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            let mut app = app::App::new();
            app.pending_join = pending_join;
            Ok(Box::new(app))
        }),
    )
}
