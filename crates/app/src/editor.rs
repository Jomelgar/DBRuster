use eframe::egui::text::{CCursor, LayoutJob, TextFormat};
use eframe::egui::widgets::text_edit::TextEditState;
use eframe::egui::{
    self, Align2, FontFamily, FontId, Frame, Frame as EguiFrame, Label, Margin, RichText,
    ScrollArea, Shape, Stroke, TextBuffer, TextEdit, Ui,
};
use ferro_core::DriverKind;

use crate::diagnostics::{Diagnostic, Severity};
use crate::highlight;
use crate::theme::Palette;

/// Resultado del editor, para que la app pueda calcular el autocompletado.
pub struct EditorOutput {
    pub focused: bool,
    pub cursor_char: Option<usize>,
    pub cursor_rect: Option<egui::Rect>,
}

/// Editor de consultas con numeración de líneas y resaltado de sintaxis.
pub fn show(
    ui: &mut Ui,
    id: egui::Id,
    text: &mut String,
    kind: DriverKind,
    palette: &Palette,
    diagnostics: &[Diagnostic],
) -> EditorOutput {
    let font_id = FontId::new(13.0, FontFamily::Monospace);
    let palette_copy = *palette;
    let mut cursor_info: Option<(Option<usize>, Option<egui::Rect>)> = None;

    Frame::new()
        .fill(palette.editor_bg)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(8)
        .inner_margin(Margin::same(0))
        .show(ui, |ui| {
            let height = ui.available_height().max(96.0);
            ScrollArea::both()
                .id_salt(("editor_scroll", id))
                .auto_shrink([false, false])
                .max_height(height)
                .show(ui, |ui| {
                    ui.add_space(8.0);
                    ui.horizontal_top(|ui| {
                        ui.add_space(10.0);
                        let line_count =
                            text.lines().count().max(1) + usize::from(text.ends_with('\n'));
                        let marked_lines: Vec<usize> = diagnostics
                            .iter()
                            .filter(|d| d.severity == Severity::Error)
                            .map(|d| d.line)
                            .collect();
                        let mut numbers_job = LayoutJob::default();
                        for n in 1..=line_count {
                            let has_error = marked_lines.contains(&n);
                            let (label, color) = if has_error {
                                (format!("{n:>2}●"), palette.danger)
                            } else {
                                (format!("{n:>3}"), palette.muted)
                            };
                            numbers_job.append(
                                &label,
                                0.0,
                                TextFormat {
                                    font_id: font_id.clone(),
                                    color,
                                    ..Default::default()
                                },
                            );
                            if n < line_count {
                                numbers_job.append(
                                    "\n",
                                    0.0,
                                    TextFormat {
                                        font_id: font_id.clone(),
                                        color,
                                        ..Default::default()
                                    },
                                );
                            }
                        }
                        ui.add(Label::new(numbers_job).selectable(false));
                        ui.add_space(2.0);
                        let mut layouter = |ui: &Ui, buf: &dyn TextBuffer, _wrap_width: f32| {
                            let job = highlight::highlight(
                                buf.as_str(),
                                kind,
                                &palette_copy,
                                font_id.clone(),
                            );
                            ui.ctx().fonts_mut(|f| f.layout_job(job))
                        };
                        let output = TextEdit::multiline(text)
                            .id(id)
                            .font(font_id.clone())
                            .frame(EguiFrame::NONE)
                            .desired_width(f32::INFINITY)
                            .desired_rows(line_count.max(6))
                            .lock_focus(true)
                            .layouter(&mut layouter)
                            .show(ui);
                        cursor_info = Some((
                            output.cursor_range.map(|range| range.primary.index.0),
                            output.cursor_range.map(|range| {
                                output
                                    .galley
                                    .pos_from_cursor(range.primary)
                                    .translate(output.galley_pos.to_vec2())
                            }),
                        ));
                        if text.is_empty() {
                            let pos = output.response.rect.left_top() + egui::vec2(4.0, 2.0);
                            ui.painter().text(
                                pos,
                                Align2::LEFT_TOP,
                                kind.editor_hint(),
                                font_id.clone(),
                                palette.muted,
                            );
                        }
                        if !diagnostics.is_empty() {
                            let char_len = text.chars().count();
                            let painter = ui.painter().with_clip_rect(output.text_clip_rect);
                            let caret = |index: usize| {
                                output
                                    .galley
                                    .pos_from_cursor(CCursor::new(index.min(char_len)))
                                    .translate(output.galley_pos.to_vec2())
                            };
                            for diag in diagnostics {
                                let start = diag.start.min(char_len);
                                let end = diag.end.min(char_len).max(start);
                                let p0 = caret(start);
                                let p1 = caret(end);
                                let x0 = p0.left();
                                let mut x1 = p1.left();
                                if x1 - x0 < 3.0 {
                                    x1 = x0 + 7.0;
                                }
                                let y_base = p0.bottom() - 1.0;
                                let color = match diag.severity {
                                    Severity::Error => palette.danger,
                                    Severity::Warning => palette.accent,
                                };
                                let mut points = Vec::new();
                                let mut x = x0;
                                let mut phase = 0.0f32;
                                while x <= x1 {
                                    points.push(egui::pos2(x, y_base + (phase).sin() * 1.15));
                                    x += 2.0;
                                    phase += 1.7;
                                }
                                if points.len() < 2 {
                                    points.push(egui::pos2(x1, y_base));
                                }
                                painter.add(Shape::line(points, Stroke::new(1.15, color)));
                            }
                            if let Some(pointer) = output.response.hover_pos() {
                                let local = pointer - output.galley_pos;
                                let index = output.galley.cursor_from_pos(local).index.0;
                                if let Some(diag) = diagnostics
                                    .iter()
                                    .find(|d| {
                                        index >= d.start
                                            && (index < d.end
                                                || (d.start == d.end && index == d.start))
                                    })
                                {
                                    let title = match diag.severity {
                                        Severity::Error => "Error de sintaxis",
                                        Severity::Warning => "Advertencia",
                                    };
                                    let color = match diag.severity {
                                        Severity::Error => palette.danger,
                                        Severity::Warning => palette.accent,
                                    };
                                    let message = diag.message.clone();
                                    let location = format!(
                                        "Línea {}, columna {}",
                                        diag.line, diag.column
                                    );
                                    output.response.response.clone().on_hover_ui_at_pointer(|ui| {
                                        ui.set_max_width(340.0);
                                        ui.label(
                                            RichText::new(format!("● {title}"))
                                                .strong()
                                                .color(color),
                                        );
                                        ui.add_space(2.0);
                                        ui.label(RichText::new(message).color(palette.text));
                                        ui.add_space(2.0);
                                        ui.label(
                                            RichText::new(location)
                                                .small()
                                                .color(palette.muted),
                                        );
                                    });
                                }
                            }
                        }
                        ui.add_space(12.0);
                    });
                    ui.add_space(8.0);
                });
        });

    let (cursor_char, cursor_rect) = cursor_info.unwrap_or((None, None));
    let focused = ui.ctx().memory(|m| m.has_focus(id));
    EditorOutput {
        focused,
        cursor_char,
        cursor_rect,
    }
}

/// Texto seleccionado en el editor, si hay una selección no vacía.
pub fn selected_text(ctx: &egui::Context, id: egui::Id, source: &str) -> Option<String> {
    let state = TextEditState::load(ctx, id)?;
    let range = state.cursor.char_range()?;
    let (start, end) = if range.primary.index.0 <= range.secondary.index.0 {
        (range.primary.index.0, range.secondary.index.0)
    } else {
        (range.secondary.index.0, range.primary.index.0)
    };
    if start == end {
        return None;
    }
    let chars: Vec<char> = source.chars().collect();
    if end > chars.len() {
        return None;
    }
    let selected: String = chars[start..end].iter().collect();
    if selected.trim().is_empty() {
        None
    } else {
        Some(selected)
    }
}
