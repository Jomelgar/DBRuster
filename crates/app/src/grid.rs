use eframe::egui::{
    self, Align, Align2, FontFamily, FontId, Label, Layout, RichText, Sense, Stroke, Ui,
};
use egui_extras::{Column, TableBuilder};
use ferro_core::{ColumnMeta, Value};

use crate::clipboard;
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
                    let text = value.map(Value::display).unwrap_or_default();
                    let is_null = value.is_none_or(Value::is_null);
                    let numeric = matches!(
                        value,
                        Some(Value::Int(_) | Value::UInt(_) | Value::Float(_) | Value::Decimal(_))
                    );
                    let color = value
                        .map(|v| palette.value_color(v))
                        .unwrap_or(palette.muted);
                    let cell_selected = selection.contains(r, c);
                    let is_cursor = selection.cursor == Some((r, c));
                    let (_, response) = row.col(|ui| {
                        let cell_rect = ui.max_rect();
                        if alt_row && !cell_selected {
                            ui.painter().rect_filled(cell_rect, 0.0, palette.row_alt);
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
                    });
                    let clicked = response.clicked();
                    let secondary = response.secondary_clicked();
                    if clicked || secondary {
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
                    response.context_menu(|ui| {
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
                }
            });
        });

    let offset = scroll_out.state.clamped_offset().y;
    let viewport = scroll_out.inner_rect.height();
    let content = scroll_out.content_size.y;
    let near_bottom = offset + viewport >= content - 260.0;
    GridOutput {
        toast,
        needs_more: has_more && near_bottom,
    }
}
