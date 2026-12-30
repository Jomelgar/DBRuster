//! Acceso al portapapeles del sistema.

use eframe::egui;

/// Copia texto al portapapeles nativo del sistema operativo (arboard).
/// Si falla, usa el canal de egui como respaldo.
pub fn copy_text(ctx: &egui::Context, text: impl Into<String>) {
    let text = text.into();
    if !set_text(text.clone()) {
        ctx.copy_text(text);
    }
}

/// Escribe directo en el portapapeles del sistema (arboard). Se usa cuando
/// no hace falta pasar por el frame de egui.
pub fn set_text(text: impl Into<String>) -> bool {
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(text.into()))
        .is_ok()
}

/// Lee texto del portapapeles del sistema.
pub fn paste_text() -> Option<String> {
    arboard::Clipboard::new()
        .ok()
        .and_then(|mut clipboard| clipboard.get_text().ok())
}
