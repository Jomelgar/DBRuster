use std::collections::HashMap;

use eframe::egui::{
    self, Align, Align2, FontFamily, FontId, Key, Label, Layout, RichText, Sense, Stroke, TextEdit,
    Ui,
};
use egui_extras::{Column, TableBuilder};
use ferro_core::{ColumnMeta, Value};

use crate::clipboard;
use crate::table::CellEdit;
use crate::theme::Palette;

/// Selección rectangular de celdas del grid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GridSelection {
    pub anchor: Option<(usize, usize)>,
    pub cursor: Option<(usize, usize)>,
}

impl GridSelection {
    pub fn single(row: usize, col: usize) -> Self {
        Self {
            anchor: Some((row, col)),
            cursor: Some((row, col)),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor.is_none() || self.cursor.is_none()
    }

    /// Devuelve `(fila_inicio, col_inicio, fila_fin, col_fin)` normalizado.
    pub fn bounds(&self) -> Option<(usize, usize, usize, usize)> {
        let (ar, ac) = self.anchor?;
        let (cr, cc) = self.cursor?;
        Some((ar.min(cr), ac.min(cc), ar.max(cr), ac.max(cc)))
    }

    pub fn contains(&self, row: usize, col: usize) -> bool {
        self.bounds()
            .is_some_and(|(r0, c0, r1, c1)| row >= r0 && row <= r1 && col >= c0 && col <= c1)
    }

    pub fn select_all_cells(rows: usize, columns: usize) -> Self {
        if rows == 0 || columns == 0 {
            return Self::default();
        }
        Self {
            anchor: Some((0, 0)),
            cursor: Some((rows.saturating_sub(1), columns.saturating_sub(1))),
        }
    }
}

#[derive(Default)]
pub struct GridEditState {
    pub editing: Option<(usize, usize)>,
    pub buffer: String,
    pub is_null: bool,
    pub needs_focus: bool,
}

pub struct GridEditContext<'a> {
    pub state: &'a mut GridEditState,
    pub edits: &'a mut HashMap<(usize, usize), CellEdit>,
    pub enabled: bool,
}

pub fn start_cell_edit(
    state: &mut GridEditState,
    edits: &HashMap<(usize, usize), CellEdit>,
    rows: &[Vec<Value>],
    row: usize,
    col: usize,
) {
    let Some(value) = rows.get(row).and_then(|row| row.get(col)) else {
        return;
    };
    state.editing = Some((row, col));
    if let Some(edit) = edits.get(&(row, col)) {
        state.buffer = edit.text.clone();
        state.is_null = edit.is_null;
    } else if value.is_null() {
        state.buffer.clear();
        state.is_null = true;
    } else {
        state.buffer = value.display();
        state.is_null = false;
    }
    state.needs_focus = true;
}

fn cell_matches_original(value: &Value, text: &str, is_null: bool) -> bool {
    if is_null {
        value.is_null()
    } else if value.is_null() {
        false
    } else {
        value.display() == text
    }
}

pub fn cancel_cell_edit(state: &mut GridEditState) {
    state.editing = None;
    state.needs_focus = false;
}

pub fn commit_cell_edit(
    state: &mut GridEditState,
    edits: &mut HashMap<(usize, usize), CellEdit>,
    rows: &[Vec<Value>],
) -> Option<(usize, usize)> {
    let (row, col) = state.editing.take()?;
    state.needs_focus = false;
    let Some(original) = rows.get(row).and_then(|row| row.get(col)) else {
        return Some((row, col));
    };
    if cell_matches_original(original, &state.buffer, state.is_null) {
        edits.remove(&(row, col));
    } else {
        edits.insert(
            (row, col),
            CellEdit {
                text: state.buffer.clone(),
                is_null: state.is_null,
            },
        );
    }
    Some((row, col))
}

fn value_text(value: Option<&Value>) -> String {
    value
        .map(Value::clipboard_text)
        .unwrap_or_else(|| "NULL".to_string())
}

/// Copia una sola celda.
pub fn cell_text(rows: &[Vec<Value>], row: usize, col: usize) -> String {
    value_text(rows.get(row).and_then(|r| r.get(col)))
}

/// Copia una fila completa separada por tabuladores.
pub fn row_text(rows: &[Vec<Value>], row: usize) -> String {
    rows.get(row)
        .map(|cells| {
            cells
                .iter()
                .map(Value::clipboard_text)
                .collect::<Vec<_>>()
                .join("\t")
        })
        .unwrap_or_default()
}

fn range_text(
    columns: &[ColumnMeta],
    rows: &[Vec<Value>],
    col_start: usize,
    col_end: usize,
    row_start: usize,
    row_end: usize,
    headers: bool,
) -> String {
    if columns.is_empty() || rows.is_empty() {
        return String::new();
    }
    let col_start = col_start.min(columns.len() - 1);
    let col_end = col_end.min(columns.len() - 1);
    let row_start = row_start.min(rows.len() - 1);
    let row_end = row_end.min(rows.len() - 1);
    let mut lines = Vec::new();
    if headers {
        let names: Vec<&str> = columns[col_start..=col_end]
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        lines.push(names.join("\t"));
    }
    for row in &rows[row_start..=row_end] {
        let mut cells = Vec::with_capacity(col_end - col_start + 1);
        for idx in col_start..=col_end {
            cells.push(value_text(row.get(idx)));
        }
        lines.push(cells.join("\t"));
    }
    lines.join("\n")
}

/// Copia la selección actual; si solo hay una celda devuelve su valor.
/// Devuelve `None` si no hay nada seleccionado.
pub fn selection_text(
    columns: &[ColumnMeta],
    rows: &[Vec<Value>],
    selection: GridSelection,
    headers: bool,
) -> Option<String> {
    let (r0, c0, r1, c1) = selection.bounds()?;
    if columns.is_empty() || rows.is_empty() {
        return None;
    }
    if !headers && r0 == r1 && c0 == c1 {
        return Some(cell_text(rows, r0, c0));
    }
    Some(range_text(columns, rows, c0, c1, r0, r1, headers))
}

/// Copia todas las filas y columnas.
pub fn all_text(columns: &[ColumnMeta], rows: &[Vec<Value>], headers: bool) -> String {
    if columns.is_empty() || rows.is_empty() {
        return String::new();
    }
    range_text(
        columns,
        rows,
        0,
        columns.len() - 1,
        0,
        rows.len() - 1,
        headers,
    )
}

pub struct GridOutput {
    pub toast: Option<String>,
    /// La vista está cerca del final y el stream todavía tiene filas pendientes.
    pub needs_more: bool,
}

impl GridOutput {
    fn none() -> Self {
        Self {
            toast: None,
            needs_more: false,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    id_salt: &str,
    columns: &[ColumnMeta],
    rows: &[Vec<Value>],
    palette: &Palette,
    selection: &mut GridSelection,
    has_more: bool,
) -> GridOutput {
    show_impl(ui, id_salt, columns, rows, palette, selection, has_more, None)
}

#[allow(clippy::too_many_arguments)]
pub fn show_editable(
    ui: &mut Ui,
    id_salt: &str,
    columns: &[ColumnMeta],
    rows: &[Vec<Value>],
    palette: &Palette,
    selection: &mut GridSelection,
    has_more: bool,
    edit: GridEditContext<'_>,
) -> GridOutput {
    show_impl(
        ui,
        id_salt,
        columns,
        rows,
        palette,
        selection,
        has_more,
        Some(edit),
    )
}

#[allow(clippy::too_many_arguments)]
fn show_impl(
    ui: &mut Ui,
    id_salt: &str,
    columns: &[ColumnMeta],
    rows: &[Vec<Value>],
    palette: &Palette,
    selection: &mut GridSelection,
    has_more: bool,
    mut edit: Option<GridEditContext<'_>>,
) -> GridOutput {
    if columns.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new("La consulta no devolvió columnas").color(palette.muted));
        });
        return GridOutput::none();
    }

    let mono = FontId::new(12.0, FontFamily::Monospace);
    let small = FontId::new(10.0, FontFamily::Monospace);
    let mut toast: Option<String> = None;
    let shift = ui.input(|i| i.modifiers.shift);
    let total_rows = rows.len() + usize::from(has_more);
    let edit_enabled = edit.as_ref().is_some_and(|ctx| ctx.enabled);
    let mut start_edit: Option<(usize, usize)> = None;
    let mut set_null: Option<(usize, usize)> = None;
    let mut commit_requested = false;
    let mut cancel_requested = false;

    let table = TableBuilder::new(ui)
        .striped(false)
        .resizable(true)
        .sense(Sense::click())
        .cell_layout(Layout::left_to_right(Align::Center))
        .min_scrolled_height(0.0)
        .id_salt(id_salt)
        .column(Column::exact(54.0))
        .columns(
            Column::initial(176.0).at_least(64.0).clip(true),
            columns.len(),
        );

    let scroll_out = table
        .header(28.0, |mut header| {
            header.col(|ui| {
                let rect = ui.max_rect();
                ui.painter().rect_filled(rect, 0.0, palette.panel);
                ui.painter().line_segment(
                    [rect.right_top(), rect.right_bottom()],
                    Stroke::new(1.0, palette.border),
                );
                ui.centered_and_justified(|ui| {
                    ui.add(Label::new(
                        RichText::new("#").font(small.clone()).color(palette.muted),
                    ));
                });
            });
            for col in columns {
                header.col(|ui| {
                    let rect = ui.max_rect();
                    ui.painter().rect_filled(rect, 0.0, palette.row_alt);
                    ui.painter().line_segment(
                        [rect.right_top(), rect.right_bottom()],
                        Stroke::new(1.0, palette.border),
                    );
                    let title = if col.name.is_empty() {
                        "(sin nombre)"
                    } else {
                        col.name.as_str()
                    };
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let response = ui.add(
                            Label::new(RichText::new(title).strong().size(11.5)).truncate(),
                        );
                        if !col.type_name.is_empty() {
                            ui.add(
                                Label::new(
                                    RichText::new(&col.type_name)
                                        .font(small.clone())
                                        .color(palette.muted),
                                )
                                .truncate()
                                .selectable(false),
                            );
                            response.on_hover_text(format!("{} · {}", title, col.type_name));
                        }
                    });
                });
            }
        })
        .body(|body| {
            body.rows(22.0, total_rows, |mut row| {
                let r = row.index();
                if has_more && r == rows.len() {
                    row.col(|ui| {
                        ui.centered_and_justified(|ui| {
                            ui.spinner();
                        });
                    });
                    for c in 0..columns.len() {
                        row.col(|ui| {
                            if c == 0 {
                                ui.add(Label::new(
                                    RichText::new("Cargando más filas…")
                                        .italics()
                                        .color(palette.muted),
                                ));
                            }
                        });
                    }
                    return;
                }
                let selected_rows = selection.bounds().map(|(r0, _, r1, _)| (r0, r1));
                let row_selected =
                    selected_rows.is_some_and(|(r0, r1)| r >= r0 && r <= r1);
                let alt_row = r % 2 == 1;

                let mut row_number_clicked = false;
                row.col(|ui| {
                    let (rect, response) =
                        ui.allocate_exact_size(ui.available_size(), Sense::click());
                    ui.painter().rect_filled(rect, 0.0, palette.panel);
                    if row_selected {
                        ui.painter().rect_filled(rect, 0.0, palette.accent_soft);
                    }
                    ui.painter().line_segment(
                        [rect.right_top(), rect.right_bottom()],
                        Stroke::new(1.0, palette.border),
                    );
                    ui.painter().line_segment(
                        [rect.left_bottom(), rect.right_bottom()],
                        Stroke::new(1.0, palette.border),
                    );
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        format!("{}", r + 1),
                        small.clone(),
                        palette.muted,
                    );
                    if response.clicked() {
                        row_number_clicked = true;
                    }
                });
                if row_number_clicked {
                    if shift
                        && let Some((anchor_row, _)) = selection.anchor
                        && !columns.is_empty()
                    {
                        *selection = GridSelection {
                            anchor: Some((anchor_row, 0)),
                            cursor: Some((r, columns.len() - 1)),
                        };
                    } else if !columns.is_empty() {
                        *selection = GridSelection {
                            anchor: Some((r, 0)),
                            cursor: Some((r, columns.len() - 1)),
                        };
                    }
                }

                for c in 0..columns.len() {
                    let value = rows.get(r).and_then(|row| row.get(c));
                    let original_text = value.map(Value::display).unwrap_or_default();
                    let original_is_null = value.is_none_or(Value::is_null);
                    let pending = edit
                        .as_ref()
                        .and_then(|ctx| ctx.edits.get(&(r, c)))
                        .cloned();
                    let text = pending
                        .as_ref()
                        .map_or_else(|| original_text.clone(), |e| e.text.clone());
                    let is_null = pending
                        .as_ref()
                        .map_or(original_is_null, |e| e.is_null);
                    let numeric = matches!(
                        value,
                        Some(Value::Int(_) | Value::UInt(_) | Value::Float(_) | Value::Decimal(_))
                    );
                    let color = if pending.is_some() {
                        palette.accent
                    } else {
                        value
                            .map(|v| palette.value_color(v))
                            .unwrap_or(palette.muted)
                    };
                    let cell_selected = selection.contains(r, c);
                    let is_cursor = selection.cursor == Some((r, c));
                    let editing_this = edit.as_ref().is_some_and(|ctx| {
                        ctx.enabled && ctx.state.editing == Some((r, c))
                    });
                    let (_, response) = row.col(|ui| {
                        let cell_rect = ui.max_rect();
                        if alt_row && !cell_selected {
                            ui.painter().rect_filled(cell_rect, 0.0, palette.row_alt);
                        }
                        if pending.is_some() {
                            ui.painter().rect_filled(
                                cell_rect,
                                0.0,
                                palette.accent.gamma_multiply(if palette.dark { 0.14 } else { 0.10 }),
                            );
                        }
                        if cell_selected {
                            ui.painter()
                                .rect_filled(cell_rect, 0.0, palette.accent_soft);
                        }
                        ui.painter().line_segment(
                            [cell_rect.right_top(), cell_rect.right_bottom()],
                            Stroke::new(1.0, palette.border),
                        );
                        ui.painter().line_segment(
                            [cell_rect.left_bottom(), cell_rect.right_bottom()],
                            Stroke::new(1.0, palette.border),
                        );
                        if is_cursor {
                            ui.painter().rect_stroke(
                                cell_rect,
                                egui::CornerRadius::ZERO,
                                Stroke::new(1.2, palette.accent),
                                egui::StrokeKind::Inside,
                            );
                        }
                        if editing_this {
                            if let Some(ctx) = edit.as_mut() {
                                let id = ui.make_persistent_id((
                                    "grid_cell_editor",
                                    id_salt,
                                    r,
                                    c,
                                ));
                                let mut text_edit = TextEdit::singleline(&mut ctx.state.buffer)
                                    .id(id)
                                    .font(mono.clone())
                                    .margin(egui::Margin::symmetric(2, 0))
                                    .desired_width(ui.available_width());
                                if ctx.state.is_null {
                                    text_edit = text_edit.hint_text("NULL");
                                }
                                let response = ui.add(text_edit);
                                if ctx.state.needs_focus {
                                    response.request_focus();
                                    ctx.state.needs_focus = false;
                                }
                                if !ctx.state.buffer.is_empty() {
                                    ctx.state.is_null = false;
                                }
                                if response.has_focus() {
                                    let enter = ui.input_mut(|i| {
                                        i.consume_key(egui::Modifiers::NONE, Key::Enter)
                                    });
                                    let escape = ui.input_mut(|i| {
                                        i.consume_key(egui::Modifiers::NONE, Key::Escape)
                                    });
                                    if enter {
                                        commit_requested = true;
                                    }
                                    if escape {
                                        cancel_requested = true;
                                    }
                                }
                                if response.lost_focus() && !cancel_requested {
                                    commit_requested = true;
                                }
                            }
                        } else {
                            let shown = if is_null {
                                "NULL".to_string()
                            } else {
                                text.clone()
                            };
                            let mut rich = RichText::new(shown).font(mono.clone()).color(color);
                            if is_null {
                                rich = rich.italics();
                            }
                            let label = if numeric {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.add(Label::new(rich).truncate())
                                })
                                .inner
                            } else {
                                ui.add(Label::new(rich).truncate())
                            };
                            if !is_null && !text.is_empty() {
                                label.on_hover_text(&text);
                            }
                        }
                    });
                    if editing_this {
                        continue;
                    }
                    let clicked = response.clicked();
                    let secondary = response.secondary_clicked();
                    if edit_enabled && response.double_clicked() {
                        *selection = GridSelection::single(r, c);
                        start_edit = Some((r, c));
                    } else if clicked || secondary {
                        if shift
                            && let Some((ar, ac)) = selection.anchor
                        {
                            *selection = GridSelection {
                                anchor: Some((ar, ac)),
                                cursor: Some((r, c)),
                            };
                        } else if secondary && selection.contains(r, c) {
                            // Conserva la selección actual al abrir el menú contextual.
                        } else {
                            *selection = GridSelection::single(r, c);
                        }
                    }
                    let snapshot = *selection;
                    let mut menu_edit = false;
                    let mut menu_null = false;
                    response.context_menu(|ui| {
                        if edit_enabled {
                            if ui.button("Editar celda").clicked() {
                                menu_edit = true;
                                ui.close();
                            }
                            if ui.button("Establecer NULL").clicked() {
                                menu_null = true;
                                ui.close();
                            }
                            ui.separator();
                        }
                        if ui.button("Copiar celda").clicked() {
                            let copied = cell_text(rows, r, c);
                            clipboard::copy_text(ui.ctx(), copied);
                            toast = Some("Celda copiada al portapapeles".to_string());
                            ui.close();
                        }
                        if ui.button("Copiar fila").clicked() {
                            clipboard::copy_text(ui.ctx(), row_text(rows, r));
                            toast = Some("Fila copiada al portapapeles".to_string());
                            ui.close();
                        }
                        if ui.button("Copiar fila con cabeceras").clicked() {
                            let copied = range_text(
                                columns,
                                rows,
                                0,
                                columns.len() - 1,
                                r,
                                r,
                                true,
                            );
                            clipboard::copy_text(ui.ctx(), copied);
                            toast = Some("Fila copiada al portapapeles".to_string());
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .add_enabled(
                                selection_text(columns, rows, snapshot, false).is_some(),
                                egui::Button::new("Copiar selección"),
                            )
                            .clicked()
                            && let Some(copied) =
                                selection_text(columns, rows, snapshot, false)
                        {
                            clipboard::copy_text(ui.ctx(), copied);
                            toast = Some("Selección copiada al portapapeles".to_string());
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                selection_text(columns, rows, snapshot, true).is_some(),
                                egui::Button::new("Copiar selección con cabeceras"),
                            )
                            .clicked()
                            && let Some(copied) = selection_text(columns, rows, snapshot, true)
                        {
                            clipboard::copy_text(ui.ctx(), copied);
                            toast = Some("Selección copiada al portapapeles".to_string());
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Copiar todo").clicked() {
                            clipboard::copy_text(ui.ctx(), all_text(columns, rows, false));
                            toast = Some("Resultado copiado al portapapeles".to_string());
                            ui.close();
                        }
                        if ui.button("Copiar todo con cabeceras").clicked() {
                            clipboard::copy_text(ui.ctx(), all_text(columns, rows, true));
                            toast = Some("Resultado copiado al portapapeles".to_string());
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Seleccionar todo").clicked() {
                            *selection = GridSelection::select_all_cells(rows.len(), columns.len());
                            ui.close();
                        }
                    });
                    if menu_edit {
                        start_edit = Some((r, c));
                    }
                    if menu_null {
                        set_null = Some((r, c));
                    }
                }
            });
        });

    let offset = scroll_out.state.clamped_offset().y;
    let viewport = scroll_out.inner_rect.height();
    let content = scroll_out.content_size.y;
    let near_bottom = offset + viewport >= content - 260.0;
    if let Some(ctx) = edit.as_mut() {
        if cancel_requested {
            cancel_cell_edit(ctx.state);
        } else if commit_requested {
            commit_cell_edit(ctx.state, ctx.edits, rows);
        }
        if let Some((row, col)) = set_null {
            if ctx.state.editing == Some((row, col)) {
                cancel_cell_edit(ctx.state);
            }
            let original_is_null = rows
                .get(row)
                .and_then(|row| row.get(col))
                .is_some_and(Value::is_null);
            if original_is_null {
                ctx.edits.remove(&(row, col));
            } else {
                ctx.edits.insert(
                    (row, col),
                    CellEdit {
                        text: String::new(),
                        is_null: true,
                    },
                );
            }
        }
        if let Some((row, col)) = start_edit {
            start_cell_edit(ctx.state, ctx.edits, rows, row, col);
        }
    }
    GridOutput {
        toast,
        needs_more: has_more && near_bottom,
    }
}
