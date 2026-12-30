#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use std::path::PathBuf;
use std::sync::Arc;

use ferro_app::FerroApp;

fn load_window_icon() -> eframe::egui::IconData {
    let bytes = include_bytes!("../assets/icon-256.png");
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .expect("no se pudo decodificar el icono de la aplicación");
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    eframe::egui::IconData {
        rgba: rgba.into_raw(),
        width,
        height,
    }
}

fn main() -> eframe::Result {
    ferro_drivers::install_crypto_provider();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("dbruster-net")
        .enable_all()
        .build()
        .expect("no se pudo crear el runtime de tokio");

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("DbRuster — gestor de bases de datos")
            .with_app_id("dev.dbruster.dbruster")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([980.0, 640.0])
            .with_icon(Arc::new(load_window_icon())),
        ..Default::default()
    };

    let handle = runtime.handle().clone();
    let initial_file = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .find(|path| path.is_file());
    eframe::run_native(
        "dbruster",
        options,
        Box::new(move |cc| {
            Ok(Box::new(FerroApp::new_with_file(
                cc,
                handle,
                initial_file,
            )))
        }),
    )
}
