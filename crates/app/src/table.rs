//! Pestaña de tabla: vista de datos y edición básica de filas (SQL generado).

use std::collections::{BTreeMap, HashMap};

use eframe::egui::{
    self, Align, Button, Context, Frame, Id, Label, Layout, Margin, RichText, ScrollArea, Stroke,
    TextEdit, Window,
};
use ferro_core::{ColumnMeta, DriverKind, Value};

use crate::theme::{Palette, bold_font};

#[derive(Clone, Debug)]
pub struct TableTab {
    pub path: String,
    pub table_name: String,
    pub qualifier: String,
    pub kind: DriverKind,
    pub database: Option<String>,
    pub read_only: bool,
    pub select_sql: String,
}

impl TableTab {
    pub fn new(
        path: String,
        table_name: String,
        qualifier: String,
        kind: DriverKind,
        database: Option<String>,
        read_only: bool,
        select_sql: String,
    ) -> Self {
        Self {
            path,
            table_name,
            qualifier,
            kind,
            database,
            read_only,
            select_sql,
        }
    }

    pub fn table_ref(&self) -> String {
        qualified_table_ref(self.kind, &self.qualifier, &self.table_name)
    }

    pub fn display_name(&self) -> String {
        let qualifier = self.qualifier.trim();
        let base = if qualifier.is_empty() {
            self.table_name.clone()
        } else {
            format!("{qualifier}.{}", self.table_name)
        };
        match self.database.as_deref().map(str::trim) {
            Some(database) if !database.is_empty() => format!("{database}.{base}"),
            _ => base,
        }
    }
}

pub fn quote_ident(kind: DriverKind, name: &str) -> String {
    let name = name
        .trim()
        .trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']');
    match kind {
        DriverKind::MySql => format!("`{}`", name.replace('`', "``")),
        DriverKind::SqlServer => format!("[{}]", name.replace(']', "]]")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

pub fn qualified_table_ref(kind: DriverKind, qualifier: &str, table: &str) -> String {
    let table = quote_ident(kind, table);
    let qualifier = qualifier.trim();
    if qualifier.is_empty() {
        return table;
    }
    let prefix = qualifier
        .split('.')
        .filter(|part| !part.trim().is_empty())
        .map(|part| quote_ident(kind, part))
        .collect::<Vec<_>>()
        .join(".");
    if prefix.is_empty() {
        table
    } else {
        format!("{prefix}.{table}")
    }
}

fn sql_string(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn is_numeric_type(type_name: &str) -> bool {
    let lower = type_name.to_ascii_lowercase();
    if lower.contains("char") || lower.contains("text") || lower.contains("date") {
        return false;
    }
    [
        "int",
        "serial",
        "numeric",
        "decimal",
        "real",
        "double",
        "float",
        "number",
        "money",
        "bit",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn is_bool_type(type_name: &str) -> bool {
    let lower = type_name.to_ascii_lowercase();
    lower.contains("bool") || lower.contains("bit")
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// Convierte un valor leído de la base de datos en un literal SQL del motor.
pub fn value_literal(kind: DriverKind, value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_string(),
        Value::Bool(flag) => {
            if kind == DriverKind::SqlServer {
                if *flag { "1" } else { "0" }.to_string()
            } else if *flag {
                "TRUE".to_string()
            } else {
                "FALSE".to_string()
            }
        }
        Value::Int(number) => number.to_string(),
        Value::UInt(number) => number.to_string(),
        Value::Float(number) => {
            if number.is_finite() {
                number.to_string()
            } else {
                "NULL".to_string()
            }
        }
        Value::Decimal(number) => {
            if number.trim().parse::<f64>().is_ok() {
                number.trim().to_string()
            } else {
                sql_string(number)
            }
        }
        Value::Text(text) | Value::Timestamp(text) => sql_string(text),
        Value::Bytes(bytes) => match kind {
            DriverKind::MySql | DriverKind::Sqlite => format!("X'{}'", hex_bytes(bytes)),
            DriverKind::SqlServer => format!("0x{}", hex_bytes(bytes)),
            _ => sql_string(&format!("\\x{}", hex_bytes(bytes).to_ascii_lowercase())),
        },
        Value::Json(json) => sql_string(&json.to_string()),
        Value::Array(items) => {
            let json: Vec<serde_json::Value> = items.iter().map(Value::to_json).collect();
            sql_string(&serde_json::Value::Array(json).to_string())
        }
    }
}

/// Construye la cláusula WHERE que identifica una fila por todos sus valores originales.
pub fn where_clause(
    kind: DriverKind,
    columns: &[ColumnMeta],
    row: &[Value],
) -> Result<String, String> {
    if columns.is_empty() {
        return Err("La tabla no tiene columnas para identificar la fila".to_string());
    }
    if row.len() != columns.len() {
        return Err("La fila seleccionada no coincide con las columnas de la tabla".to_string());
    }
    let mut conditions = Vec::with_capacity(columns.len());
    for (column, value) in columns.iter().zip(row) {
        let name = quote_ident(kind, &column.name);
        if value.is_null() {
            conditions.push(format!("{name} IS NULL"));
        } else {
            conditions.push(format!("{name} = {}", value_literal(kind, value)));
        }
    }
    Ok(conditions.join(" AND "))
}

pub fn delete_sql(
    table: &TableTab,
    columns: &[ColumnMeta],
    row: &[Value],
) -> Result<String, String> {
    let condition = where_clause(table.kind, columns, row)?;
    Ok(format!(
        "DELETE FROM {} WHERE {condition};",
        table.table_ref()
    ))
}

fn column_literal(kind: DriverKind, column: &ColumnMeta, text: &str) -> String {
    if is_bool_type(&column.type_name) {
        let normalized = text.trim().to_ascii_lowercase();
        if matches!(normalized.as_str(), "true" | "1" | "t" | "yes" | "y" | "on") {
            return if kind == DriverKind::SqlServer {
                "1".to_string()
            } else {
                "TRUE".to_string()
            };
        }
        if matches!(normalized.as_str(), "false" | "0" | "f" | "no" | "n" | "off") {
            return if kind == DriverKind::SqlServer {
                "0".to_string()
            } else {
                "FALSE".to_string()
            };
        }
    }
    if is_numeric_type(&column.type_name) {
        let trimmed = text.trim();
        if !trimmed.is_empty()
            && trimmed
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
        {
            return trimmed.to_string();
        }
    }
    sql_string(text)
}

fn cell_literal(kind: DriverKind, column: &ColumnMeta, text: &str, is_null: bool) -> String {
    if is_null
        || (text.is_empty()
            && (is_numeric_type(&column.type_name) || is_bool_type(&column.type_name)))
    {
        "NULL".to_string()
    } else {
        column_literal(kind, column, text)
    }
}

/// Cambio pendiente de una celda del grid (aún no guardado).
#[derive(Clone, Debug)]
pub struct CellEdit {
    pub text: String,
    pub is_null: bool,
}

/// Genera un UPDATE por cada fila con celdas editadas.
pub fn updates_from_edits(
    table: &TableTab,
    columns: &[ColumnMeta],
    rows: &[Vec<Value>],
    edits: &HashMap<(usize, usize), CellEdit>,
) -> Result<Vec<String>, String> {
    let mut by_row: BTreeMap<usize, BTreeMap<usize, &CellEdit>> = BTreeMap::new();
    for (&(row, col), edit) in edits {
        if row >= rows.len() || col >= columns.len() {
            return Err(
                "Hay cambios pendientes que ya no coinciden con la tabla actual".to_string(),
            );
        }
        by_row.entry(row).or_default().insert(col, edit);
    }
    let mut statements = Vec::with_capacity(by_row.len());
    for (row_idx, cells) in by_row {
        let row = &rows[row_idx];
        let mut assignments = Vec::with_capacity(cells.len());
        for (col_idx, edit) in cells {
            let column = &columns[col_idx];
            let name = quote_ident(table.kind, &column.name);
            let value = cell_literal(table.kind, column, &edit.text, edit.is_null);
            assignments.push(format!("{name} = {value}"));
        }
        let condition = where_clause(table.kind, columns, row)?;
        statements.push(format!(
            "UPDATE {} SET {} WHERE {condition};",
            table.table_ref(),
            assignments.join(", ")
        ));
    }
    Ok(statements)
}

#[derive(Clone, Debug)]
pub struct RowField {
    pub text: String,
    pub is_null: bool,
}

#[derive(Clone, Debug)]
pub enum RowEditorMode {
    Insert,
    Update { original: Vec<Value> },
}

#[derive(Clone, Debug)]
pub struct RowEditor {
    pub tab_id: u64,
    pub table: TableTab,
    pub columns: Vec<ColumnMeta>,
    pub mode: RowEditorMode,
    pub fields: Vec<RowField>,
    pub error: Option<String>,
}

pub enum RowEditorAction {
    None,
    Cancel,
    Execute { sql: String },
}

impl RowEditor {
    pub fn insert(tab_id: u64, table: TableTab, columns: Vec<ColumnMeta>) -> Self {
        let fields = columns
            .iter()
            .map(|_| RowField {
                text: String::new(),
                is_null: false,
            })
            .collect();
        Self {
            tab_id,
            table,
            columns,
            mode: RowEditorMode::Insert,
            fields,
            error: None,
        }
    }

    pub fn update(
        tab_id: u64,
        table: TableTab,
        columns: Vec<ColumnMeta>,
        row: &[Value],
    ) -> Result<Self, String> {
        if row.len() != columns.len() {
            return Err("La fila seleccionada no coincide con las columnas".to_string());
        }
        let fields = row
            .iter()
            .map(|value| RowField {
                text: if value.is_null() {
                    String::new()
                } else {
                    value.display()
                },
                is_null: value.is_null(),
            })
            .collect();
        Ok(Self {
            tab_id,
            table,
            columns,
            mode: RowEditorMode::Update {
                original: row.to_vec(),
            },
            fields,
            error: None,
        })
    }

    fn value_for(&self, idx: usize) -> Result<String, String> {
        let field = self
            .fields
            .get(idx)
            .ok_or_else(|| "Faltan valores para algunas columnas".to_string())?;
        let column = self
            .columns
            .get(idx)
            .ok_or_else(|| "Faltan columnas para algunos valores".to_string())?;
        Ok(cell_literal(
            self.table.kind,
            column,
            &field.text,
            field.is_null,
        ))
    }

    pub fn sql(&self) -> Result<String, String> {
        if self.columns.is_empty() {
            return Err("La tabla no tiene columnas editables".to_string());
        }
        if self.fields.len() != self.columns.len() {
            return Err("El número de valores no coincide con las columnas".to_string());
        }
        let table_ref = self.table.table_ref();
        let names = self
            .columns
            .iter()
            .map(|column| quote_ident(self.table.kind, &column.name))
            .collect::<Vec<_>>();
        let mut values = Vec::with_capacity(self.columns.len());
        for idx in 0..self.columns.len() {
            values.push(self.value_for(idx)?);
        }
        match &self.mode {
            RowEditorMode::Insert => Ok(format!(
                "INSERT INTO {table_ref} ({}) VALUES ({});",
                names.join(", "),
                values.join(", ")
            )),
            RowEditorMode::Update { original } => {
                let assignments = names
                    .iter()
                    .zip(&values)
                    .map(|(name, value)| format!("{name} = {value}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let condition = where_clause(self.table.kind, &self.columns, original)?;
                Ok(format!(
                    "UPDATE {table_ref} SET {assignments} WHERE {condition};"
                ))
            }
        }
    }

    pub fn show(&mut self, ctx: &Context, palette: &Palette) -> RowEditorAction {
        let mut action = RowEditorAction::None;
        let (title, confirm_label) = match self.mode {
            RowEditorMode::Insert => (
                format!("Nueva fila · {}", self.table.display_name()),
                "Insertar fila",
            ),
            RowEditorMode::Update { .. } => (
                format!("Editar fila · {}", self.table.display_name()),
                "Guardar cambios",
            ),
        };
        let window_width = (ctx.content_rect().width() - 40.0).clamp(320.0, 620.0);
        let label_width = (window_width * 0.34).clamp(110.0, 190.0);
        let field_width = (window_width - label_width - 110.0).max(120.0);
        Window::new(title)
            .id(Id::unique(("row_editor", self.tab_id)))
            .collapsible(false)
            .resizable(true)
            .default_width(window_width)
            .min_width(window_width.min(520.0))
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.add_space(2.0);
                ui.add(
                    Label::new(
                        RichText::new("Marca NULL para enviar un valor nulo; deja el texto vacío para una cadena vacía.")
                            .small()
                            .color(palette.muted),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                ScrollArea::vertical()
                    .id_salt(("row_editor_fields", self.tab_id))
                    .max_height(360.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (idx, column) in self.columns.iter().enumerate() {
                            let Some(field) = self.fields.get_mut(idx) else {
                                continue;
                            };
                            ui.horizontal(|ui| {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(label_width, 20.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.add(
                                            Label::new(
                                                RichText::new(&column.name)
                                                    .font(bold_font(12.0))
                                                    .color(palette.text),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(&column.name);
                                    },
                                );
                                ui.checkbox(&mut field.is_null, "NULL");
                                let response = ui.add_enabled(
                                    !field.is_null,
                                    TextEdit::singleline(&mut field.text)
                                        .desired_width(field_width)
                                        .hint_text(&column.type_name),
                                );
                                response.on_hover_text(format!(
                                    "{} ({})",
                                    column.name, column.type_name
                                ));
                            });
                            ui.add_space(2.0);
                        }
                    });
                if let Some(error) = &self.error {
                    ui.add_space(4.0);
                    Frame::new()
                        .fill(palette.danger.gamma_multiply(0.10))
                        .stroke(Stroke::new(1.0, palette.danger.gamma_multiply(0.4)))
                        .corner_radius(3)
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(error).small().color(palette.danger),
                                )
                                .wrap(),
                            );
                        });
                }
                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            Button::new(RichText::new(confirm_label).small())
                                .corner_radius(3),
                        )
                        .clicked()
                    {
                        match self.sql() {
                            Ok(sql) => {
                                action = RowEditorAction::Execute { sql };
                            }
                            Err(message) => self.error = Some(message),
                        }
                    }
                    if ui
                        .add(Button::new(RichText::new("Cancelar").small()).corner_radius(3))
                        .clicked()
                    {
                        action = RowEditorAction::Cancel;
                    }
                });
            });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns() -> Vec<ColumnMeta> {
        vec![
            ColumnMeta {
                name: "id".to_string(),
                type_name: "INT".to_string(),
            },
            ColumnMeta {
                name: "name".to_string(),
                type_name: "VARCHAR(50)".to_string(),
            },
        ]
    }

    fn table() -> TableTab {
        TableTab::new(
            "tbl".to_string(),
            "users".to_string(),
            "public".to_string(),
            DriverKind::Postgres,
            None,
            false,
            "SELECT * FROM \"public\".\"users\"".to_string(),
        )
    }

    #[test]
    fn insert_quotes_values_by_type() {
        let mut editor = RowEditor::insert(1, table(), columns());
        editor.fields[0].text = "7".to_string();
        editor.fields[1].text = "O'Reilly".to_string();
        let sql = editor.sql().unwrap();
        assert_eq!(
            sql,
            "INSERT INTO \"public\".\"users\" (\"id\", \"name\") VALUES (7, 'O''Reilly');"
        );
    }

    #[test]
    fn insert_marks_explicit_null() {
        let mut editor = RowEditor::insert(1, table(), columns());
        editor.fields[0].is_null = true;
        editor.fields[1].text = "Ana".to_string();
        let sql = editor.sql().unwrap();
        assert_eq!(
            sql,
            "INSERT INTO \"public\".\"users\" (\"id\", \"name\") VALUES (NULL, 'Ana');"
        );
    }

    #[test]
    fn update_uses_original_values_in_where() {
        let original = vec![Value::Int(7), Value::Text("Ana".to_string())];
        let mut editor =
            RowEditor::update(1, table(), columns(), &original).unwrap();
        editor.fields[1].text = "Ana María".to_string();
        let sql = editor.sql().unwrap();
        assert_eq!(
            sql,
            "UPDATE \"public\".\"users\" SET \"id\" = 7, \"name\" = 'Ana María' WHERE \"id\" = 7 AND \"name\" = 'Ana';"
        );
    }

    #[test]
    fn delete_handles_null_and_quoting() {
        let columns = columns();
        let row = vec![Value::Null, Value::Text("O'Reilly".to_string())];
        let sql = delete_sql(&table(), &columns, &row).unwrap();
        assert_eq!(
            sql,
            "DELETE FROM \"public\".\"users\" WHERE \"id\" IS NULL AND \"name\" = 'O''Reilly';"
        );
    }

    #[test]
    fn updates_cells_grouped_by_row() {
        let mut edits = HashMap::new();
        edits.insert(
            (0, 1),
            CellEdit {
                text: "Ana María".to_string(),
                is_null: false,
            },
        );
        edits.insert(
            (0, 0),
            CellEdit {
                text: "9".to_string(),
                is_null: false,
            },
        );
        edits.insert(
            (1, 1),
            CellEdit {
                text: String::new(),
                is_null: true,
            },
        );
        let rows = vec![
            vec![Value::Int(7), Value::Text("Ana".to_string())],
            vec![Value::Int(8), Value::Text("Luis".to_string())],
        ];
        let statements =
            updates_from_edits(&table(), &columns(), &rows, &edits).unwrap();
        assert_eq!(statements.len(), 2);
        assert_eq!(
            statements[0],
            "UPDATE \"public\".\"users\" SET \"id\" = 9, \"name\" = 'Ana María' WHERE \"id\" = 7 AND \"name\" = 'Ana';"
        );
        assert_eq!(
            statements[1],
            "UPDATE \"public\".\"users\" SET \"name\" = NULL WHERE \"id\" = 8 AND \"name\" = 'Luis';"
        );
    }

    #[test]
    fn quoted_refs_follow_engine() {
        assert_eq!(
            qualified_table_ref(DriverKind::MySql, "app", "users"),
            "`app`.`users`"
        );
        assert_eq!(
            qualified_table_ref(DriverKind::SqlServer, "db.dbo", "users"),
            "[db].[dbo].[users]"
        );
        assert_eq!(qualified_table_ref(DriverKind::Sqlite, "", "users"), "\"users\"");
    }
}
