#![forbid(unsafe_code)]
use eframe::egui;

fn main() -> std::process::ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--version") => {
            println!("pogue-manager {}", env!("CARGO_PKG_VERSION"));
            return 0.into();
        }
        Some("--reset-code") => {
            return match pogue_manager::reset_code() {
                Ok(()) => {
                    println!("The code is gone: Pogue Manager opens without one.");
                    0.into()
                }
                Err(e) => {
                    eprintln!("{e}");
                    1.into()
                }
            };
        }
        Some(_) => {
            eprintln!("usage: pogue-manager [--version | --reset-code]");
            return 2.into();
        }
    }
    let icon = image::load_from_memory(include_bytes!("../icon.png")).expect("the icon").into_rgba8();
    let (width, height) = icon.dimensions();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_app_id("pogue-manager").with_inner_size([1180.0, 760.0]).with_min_inner_size([760.0, 520.0])
            .with_icon(egui::IconData { rgba: icon.into_raw(), width, height }),
        ..Default::default()
    };
    let run = eframe::run_native(pogue_manager::NAME, options, Box::new(|cc| {
        let app = pogue_manager::App::new(&cc.egui_ctx, &pogue_manager::folder())?;
        Ok(Box::new(pogue_manager::Window::new(app, &cc.egui_ctx)))
    }));
    if let Err(e) = run {
        eprintln!("pogue-manager: {e}");
        return 1.into();
    }
    0.into()
}
