//! Diseñador de tablas: crear y alterar tablas desde la interfaz.

use std::collections::HashSet;

use eframe::egui::{
    self, Align2, Button, Checkbox, Color32, Frame, Id, Label, Margin, RichText, ScrollArea,
    Stroke, TextEdit, Window,
};
use ferro_core::DriverKind;

use crate::clipboard;
use crate::theme::{Palette, bold_font};

pub const DATA_TYPES: &[&str] = &[
    "INT",
    "INTEGER",
    "BIGINT",
    "SMALLINT",
    "TINYINT",
    "SERIAL",
    "BIGSERIAL",
    "DECIMAL(10,2)",
    "NUMERIC(10,2)",
    "REAL",
    "DOUBLE PRECISION",
    "FLOAT",
    "BOOLEAN",
    "BOOL",
    "CHAR(1)",
    "CHAR",
    "VARCHAR(255)",
    "VARCHAR",
    "TEXT",
    "DATE",
    "TIME",
    "TIMESTAMP",
    "TIMESTAMPTZ",
    "DATETIME",
    "DATETIME2",
    "UUID",
    "JSON",
    "JSONB",
    "BYTEA",
    "BLOB",
    "NVARCHAR(255)",
    "NVARCHAR",
    "NTEXT",
    "UNIQUEIDENTIFIER",
    "MONEY",
    "ENUM",
];

/// Devuelve el calificador (esquema / base de datos) de una ruta de tabla.
pub fn qualifier_from_table_path(kind: DriverKind, path: &str) -> String {
    let parts: Vec<&str> = path.split('\u{1f}').collect();
    match kind {
        DriverKind::Sqlite => String::new(),
        DriverKind::Postgres => match parts.len() {
            0..=2 => String::new(),
            3 => parts[1].to_string(),
            _ => parts[2].to_string(),
        },
        DriverKind::MySql => parts.get(1).copied().unwrap_or("").to_string(),
        DriverKind::SqlServer => {
            let db = parts.get(1).copied().unwrap_or("");
            let schema = parts.get(2).copied().unwrap_or("dbo");
            if db.is_empty() {
                schema.to_string()
            } else {
                format!("{db}.{schema}")
            }
        }
        _ => String::new(),
    }
}

/// Devuelve el calificador sugerido al crear una tabla desde un nodo del árbol.
pub fn qualifier_from_node_path(kind: DriverKind, path: &str) -> String {
    let parts: Vec<&str> = path.split('\u{1f}').collect();
    match kind {
        DriverKind::Postgres => match (parts.first().copied(), parts.len()) {
            (Some("schema"), 2) => parts[1].to_string(),
            (Some("schema"), 3) => parts[2].to_string(),
            (Some("folder"), 3) => parts[1].to_string(),
            (Some("folder"), 4) => parts[2].to_string(),
            _ => String::new(),
        },
        DriverKind::MySql if parts.first() == Some(&"db") => {
            parts.get(1).copied().unwrap_or("").to_string()
        }
        DriverKind::SqlServer if parts.first() == Some(&"db") => {
            match parts.get(1).copied().unwrap_or("") {
                "" => String::new(),
                db => format!("{db}.dbo"),
            }
        }
        _ => String::new(),
    }
}

/// Devuelve el esquema que codifica una ruta del árbol (solo PostgreSQL).
pub fn schema_from_node_path(kind: DriverKind, path: &str) -> Option<String> {
    if kind != DriverKind::Postgres {
        return None;
    }
    let parts: Vec<&str> = path.split('\u{1f}').collect();
    match (parts.first().copied()?, parts.len()) {
        ("schema", 2) => parts.get(1).map(|value| (*value).to_string()),
        ("schema", 3) => parts.get(2).map(|value| (*value).to_string()),
        ("folder", 3) => parts.get(1).map(|value| (*value).to_string()),
        ("folder", 4) => parts.get(2).map(|value| (*value).to_string()),
        _ => None,
    }
}

/// Devuelve la base de datos que codifica una ruta del árbol (solo PostgreSQL).
pub fn database_from_node_path(kind: DriverKind, path: &str) -> Option<String> {
    if kind != DriverKind::Postgres {
        return None;
    }
    let parts: Vec<&str> = path.split('\u{1f}').collect();
    let head = *parts.first()?;
    let has_db = match head {
        "database" => parts.len() >= 2,
        "schema" => parts.len() >= 3,
        "folder" | "table" | "sequence" | "type" => parts.len() >= 4,
        "column" | "function" | "trigger" | "index" => parts.len() >= 5,
        _ => false,
    };
    if has_db {
        parts.get(1).map(|value| (*value).to_string())
    } else {
        None
    }
}

#[derive(Clone)]
pub struct ColumnRow {
    pub name: String,
    pub data_type: String,
    pub primary_key: bool,
    pub not_null: bool,
    pub default_value: String,
    pub is_existing: bool,
    pub original_name: String,
    pub original_data_type: String,
    pub original_not_null: bool,
    pub original_default: String,
    pub original_primary_key: bool,
}

impl ColumnRow {
    pub fn empty() -> Self {
        Self {
            name: String::new(),
            data_type: "VARCHAR(255)".to_string(),
            primary_key: false,
            not_null: false,
            default_value: String::new(),
            is_existing: false,
            original_name: String::new(),
            original_data_type: String::new(),
            original_not_null: false,
            original_default: String::new(),
            original_primary_key: false,
        }
    }

    fn existing(
        name: &str,
        data_type: &str,
        not_null: bool,
        primary_key: bool,
    ) -> Self {
        Self {
            name: name.to_string(),
            data_type: data_type.to_string(),
            primary_key,
            not_null,
            default_value: String::new(),
            is_existing: true,
            original_name: name.to_string(),
            original_data_type: data_type.to_string(),
            original_not_null: not_null,
            original_default: String::new(),
            original_primary_key: primary_key,
        }
    }

    fn type_changed(&self) -> bool {
        self.is_existing && self.data_type.trim() != self.original_data_type.trim()
    }

    fn not_null_changed(&self) -> bool {
        self.is_existing && self.not_null != self.original_not_null
    }

    fn default_changed(&self) -> bool {
        self.is_existing && self.default_value.trim() != self.original_default.trim()
    }

    fn renamed(&self) -> bool {
        self.is_existing
            && !self.name.trim().is_empty()
            && self.name.trim() != self.original_name
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DesignerMode {
    Create,
    Alter,
}

pub enum DesignerAction {
    None,
    Close,
    Execute { title: String, sql: String },
}

pub struct TableDesigner {
    pub profile_id: String,
    pub kind: DriverKind,
    pub database: Option<String>,
    pub mode: DesignerMode,
    pub qualifier: String,
    pub table_name: String,
    pub rows: Vec<ColumnRow>,
    pub original_names: Vec<String>,
    pub error: Option<String>,
    pub show_sql: bool,
}

impl TableDesigner {
    pub fn new(profile_id: String, kind: DriverKind, qualifier: String) -> Self {
        Self {
            profile_id,
            kind,
            database: None,
            mode: DesignerMode::Create,
            qualifier,
            table_name: String::new(),
            rows: vec![ColumnRow::empty()],
            original_names: Vec::new(),
            error: None,
            show_sql: false,
        }
    }

    pub fn alter(
        profile_id: String,
        kind: DriverKind,
        qualifier: String,
        table_name: String,
        columns: Vec<(String, String, bool, bool)>,
    ) -> Self {
        let original_names: Vec<String> = columns.iter().map(|(name, _, _, _)| name.clone()).collect();
        let rows: Vec<ColumnRow> = columns
            .iter()
            .map(|(name, data_type, not_null, pk)| {
                ColumnRow::existing(name, data_type, *not_null, *pk)
            })
            .collect();
        Self {
            profile_id,
            kind,
            database: None,
            mode: DesignerMode::Alter,
            qualifier,
            table_name,
            rows,
            original_names,
            error: None,
            show_sql: false,
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        let name = name
            .trim()
            .trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']');
        match self.kind {
            DriverKind::MySql => format!("`{}`", name.replace('`', "``")),
            DriverKind::SqlServer => format!("[{}]", name.replace(']', "]]")),
            _ => format!("\"{}\"", name.replace('"', "\"\"")),
        }
    }

    fn quote_qualified(&self, name: &str) -> String {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        trimmed
            .split('.')
            .map(|part| self.quote_ident(part))
            .collect::<Vec<_>>()
            .join(".")
    }

    fn table_ref(&self) -> String {
        let table = self.table_name.trim();
        if self.qualifier.trim().is_empty() {
            self.quote_ident(table)
        } else {
            format!(
                "{}.{}",
                self.quote_qualified(&self.qualifier),
                self.quote_ident(table)
            )
        }
    }

    fn plain_table_ref(&self) -> String {
        let table = self.table_name.trim();
        if self.qualifier.trim().is_empty() {
            table.to_string()
        } else {
            format!("{}.{}", self.qualifier.trim(), table)
        }
    }

    fn validate_name(&self) -> Result<(), String> {
        if self.table_name.trim().is_empty() {
            return Err("Ponle un nombre a la tabla".to_string());
        }
        Ok(())
    }

    fn validate_columns(&self) -> Result<(), String> {
        let mut seen: HashSet<String> = HashSet::new();
        for row in &self.rows {
            let name = row.name.trim();
            if name.is_empty() {
                return Err("Toda columna debe tener nombre".to_string());
            }
            if !row.is_existing {
                if row.data_type.trim().is_empty() {
                    return Err(format!("La columna «{name}» no tiene tipo de dato"));
                }
            } else if row.type_changed() && row.data_type.trim().is_empty() {
                return Err(format!("La columna «{name}» no tiene tipo de dato"));
            }
            let key = name.to_lowercase();
            if !seen.insert(key) {
                return Err(format!("La columna «{name}» está repetida"));
            }
        }
        Ok(())
    }

    fn column_definition(&self, row: &ColumnRow) -> String {
        let name = self.quote_ident(row.name.trim());
        let mut definition = format!("{name} {}", row.data_type.trim());
        if row.not_null {
            definition.push_str(" NOT NULL");
        }
        if !row.default_value.trim().is_empty() {
            definition.push_str(&format!(" DEFAULT {}", row.default_value.trim()));
        }
        definition
    }

    /// Genera el SQL (o la lista de sentencias) según el modo.
    pub fn sql(&self) -> Result<String, String> {
        self.validate_name()?;
        self.validate_columns()?;
        match self.mode {
            DesignerMode::Create => {
                let table = self.table_ref();
                let mut definitions = Vec::new();
                let mut primary_key = Vec::new();
                for row in &self.rows {
                    if row.name.trim().is_empty() {
                        continue;
                    }
                    definitions.push(self.column_definition(row));
                    if row.primary_key {
                        primary_key.push(self.quote_ident(row.name.trim()));
                    }
                }
                if definitions.is_empty() {
                    return Err("Añade al menos una columna".to_string());
                }
                if !primary_key.is_empty() {
                    definitions.push(format!("PRIMARY KEY ({})", primary_key.join(", ")));
                }
                Ok(format!(
                    "CREATE TABLE {table} (\n  {}\n);",
                    definitions.join(",\n  ")
                ))
            }
            DesignerMode::Alter => {
                let quoted = self.table_ref();

                let present: HashSet<String> = self
                    .rows
                    .iter()
                    .filter(|r| r.is_existing)
                    .map(|r| r.original_name.clone())
                    .collect();
                let dropped: Vec<&String> = self
                    .original_names
                    .iter()
                    .filter(|name| !present.contains(*name))
                    .collect();

                if self.kind == DriverKind::Sqlite
                    && self.rows.iter().any(|r| {
                        r.is_existing && (r.type_changed() || r.not_null_changed() || r.default_changed())
                    })
                {
                    return Err(
                        "SQLite no permite cambiar el tipo, NULL ni DEFAULT de una columna existente. \
                         Solo puedes añadir, quitar o renombrar columnas."
                            .to_string(),
                    );
                }

                match self.kind {
                    DriverKind::MySql => {
                        let mut clauses: Vec<String> = Vec::new();
                        for original in &dropped {
                            clauses.push(format!(
                                "DROP COLUMN {}",
                                self.quote_ident(original)
                            ));
                        }
                        for row in self.rows.iter().filter(|r| r.is_existing) {
                            if row.renamed()
                                || row.type_changed()
                                || row.not_null_changed()
                                || row.default_changed()
                            {
                                let mut def = format!(
                                    "{} {}",
                                    row.data_type.trim(),
                                    if row.not_null { "NOT NULL" } else { "NULL" }
                                );
                                if !row.default_value.trim().is_empty() {
                                    def.push_str(&format!(
                                        " DEFAULT {}",
                                        row.default_value.trim()
                                    ));
                                }
                                if row.renamed() {
                                    clauses.push(format!(
                                        "CHANGE COLUMN {} {} {def}",
                                        self.quote_ident(&row.original_name),
                                        self.quote_ident(row.name.trim())
                                    ));
                                } else {
                                    clauses.push(format!(
                                        "MODIFY COLUMN {} {def}",
                                        self.quote_ident(row.name.trim())
                                    ));
                                }
                            }
                        }
                        for row in self.rows.iter().filter(|r| !r.is_existing) {
                            clauses.push(format!("ADD COLUMN {}", self.column_definition(row)));
                        }
                        if clauses.is_empty() {
                            return Err("No hay cambios que aplicar".to_string());
                        }
                        Ok(format!(
                            "ALTER TABLE {quoted}\n  {};",
                            clauses.join(",\n  ")
                        ))
                    }
                    DriverKind::SqlServer => {
                        let mut statements: Vec<String> = Vec::new();
                        for original in &dropped {
                            statements.push(format!(
                                "ALTER TABLE {quoted} DROP COLUMN {};",
                                self.quote_ident(original)
                            ));
                        }
                        for row in self.rows.iter().filter(|r| r.is_existing) {
                            if row.renamed() {
                                let full = format!(
                                    "{}.{}",
                                    self.plain_table_ref(),
                                    row.original_name
                                )
                                .replace('\'', "''");
                                let new_name = row.name.trim().replace('\'', "''");
                                statements.push(format!(
                                    "EXEC sp_rename '{full}', '{new_name}', 'COLUMN';"
                                ));
                            }
                            if row.type_changed() || row.not_null_changed() {
                                statements.push(format!(
                                    "ALTER TABLE {quoted} ALTER COLUMN {} {} {};",
                                    self.quote_ident(row.name.trim()),
                                    row.data_type.trim(),
                                    if row.not_null { "NOT NULL" } else { "NULL" }
                                ));
                            }
                            if row.default_changed() {
                                if row.default_value.trim().is_empty() {
                                    return Err(format!(
                                        "SQL Server no permite quitar el DEFAULT de «{}» desde el diseñador",
                                        row.name.trim()
                                    ));
                                }
                                statements.push(format!(
                                    "ALTER TABLE {quoted} ADD DEFAULT {} FOR {};",
                                    row.default_value.trim(),
                                    self.quote_ident(row.name.trim())
                                ));
                            }
                        }
                        for row in self.rows.iter().filter(|r| !r.is_existing) {
                            statements.push(format!(
                                "ALTER TABLE {quoted} ADD {};",
                                self.column_definition(row)
                            ));
                        }
                        if statements.is_empty() {
                            return Err("No hay cambios que aplicar".to_string());
                        }
                        Ok(statements.join("\n"))
                    }
                    _ => {
                        let mut statements: Vec<String> = Vec::new();
                        for original in &dropped {
                            statements.push(format!(
                                "ALTER TABLE {quoted} DROP COLUMN {};",
                                self.quote_ident(original)
                            ));
                        }
                        for row in self.rows.iter().filter(|r| r.is_existing) {
                            if row.renamed() {
                                statements.push(format!(
                                    "ALTER TABLE {quoted} RENAME COLUMN {} TO {};",
                                    self.quote_ident(&row.original_name),
                                    self.quote_ident(row.name.trim())
                                ));
                            }
                            let column = self.quote_ident(row.name.trim());
                            if row.type_changed() {
                                statements.push(format!(
                                    "ALTER TABLE {quoted} ALTER COLUMN {column} TYPE {};",
                                    row.data_type.trim()
                                ));
                            }
                            if row.not_null_changed() {
                                statements.push(format!(
                                    "ALTER TABLE {quoted} ALTER COLUMN {column} {};",
                                    if row.not_null {
                                        "SET NOT NULL"
                                    } else {
                                        "DROP NOT NULL"
                                    }
                                ));
                            }
                            if row.default_changed() {
                                if row.default_value.trim().is_empty() {
                                    statements.push(format!(
                                        "ALTER TABLE {quoted} ALTER COLUMN {column} DROP DEFAULT;"
                                    ));
                                } else {
                                    statements.push(format!(
                                        "ALTER TABLE {quoted} ALTER COLUMN {column} SET DEFAULT {};",
                                        row.default_value.trim()
                                    ));
                                }
                            }
                        }
                        for row in self.rows.iter().filter(|r| !r.is_existing) {
                            statements.push(format!(
                                "ALTER TABLE {quoted} ADD COLUMN {};",
                                self.column_definition(row)
                            ));
                        }
                        if statements.is_empty() {
                            return Err("No hay cambios que aplicar".to_string());
                        }
                        Ok(statements.join("\n"))
                    }
                }
            }
        }
    }

    /// Añade una fila vacía para crear una columna nueva sobre una tabla existente.
    pub fn add_empty_column(&mut self) {
        self.rows.push(ColumnRow::empty());
    }

    pub fn show(&mut self, ctx: &egui::Context, palette: &Palette) -> DesignerAction {
        let mut action = DesignerAction::None;
        let title = match self.mode {
            DesignerMode::Create => "Nueva tabla".to_string(),
            DesignerMode::Alter => format!("Modificar tabla · {}", self.table_name),
        };
        Window::new(title)
            .id(Id::unique("table_designer"))
            .collapsible(false)
            .resizable(true)
            .default_size([780.0, 480.0])
            .min_width(700.0)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.add_space(2.0);
                if self.mode == DesignerMode::Create {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Esquema / BD").color(palette.muted));
                        let hint = match self.kind {
                            DriverKind::Postgres => "public (opcional)",
                            DriverKind::MySql => "base de datos (opcional)",
                            DriverKind::SqlServer => "db.dbo (opcional)",
                            _ => "opcional",
                        };
                        ui.add(
                            TextEdit::singleline(&mut self.qualifier)
                                .hint_text(hint)
                                .desired_width(180.0),
                        );
                        ui.add_space(8.0);
                        ui.label(RichText::new("Nombre de la tabla").color(palette.muted));
                        ui.add(
                            TextEdit::singleline(&mut self.table_name)
                                .hint_text("mi_tabla")
                                .desired_width(220.0),
                        );
                    });
                    ui.add_space(6.0);
                } else {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Tabla").color(palette.muted));
                        ui.add(
                            Label::new(
                                RichText::new(self.plain_table_ref())
                                    .font(bold_font(13.0))
                                    .color(palette.text),
                            )
                            .selectable(false),
                        );
                    });
                    ui.add_space(4.0);
                }

                // Cabecera de columnas.
                ui.horizontal(|ui| {
                    for (label, width) in [
                        ("Columna", 165.0),
                        ("Tipo", 215.0),
                        ("PK", 34.0),
                        ("No nulo", 60.0),
                        ("Default", 140.0),
                    ] {
                        ui.add_sized(
                            [width, 18.0],
                            Label::new(
                                RichText::new(label)
                                    .font(bold_font(11.0))
                                    .color(palette.muted),
                            ),
                        );
                    }
                });
                ui.add_space(2.0);

                let allow_pk = self.mode == DesignerMode::Create;
                let sqlite_alter = self.kind == DriverKind::Sqlite
                    && self.mode == DesignerMode::Alter;
                let mut remove_index: Option<usize> = None;
                ScrollArea::vertical()
                    .id_salt("designer_columns")
                    .max_height(300.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (idx, row) in self.rows.iter_mut().enumerate() {
                            let can_edit_definition = !(sqlite_alter && row.is_existing);
                            ui.horizontal(|ui| {
                                ui.add(
                                    TextEdit::singleline(&mut row.name)
                                        .desired_width(160.0)
                                        .hint_text("nombre"),
                                );
                                ui.add_enabled_ui(can_edit_definition, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            TextEdit::singleline(&mut row.data_type)
                                                .desired_width(158.0)
                                                .hint_text("VARCHAR(255)"),
                                        );
                                        ui.menu_button("▾", |ui| {
                                            ScrollArea::vertical()
                                                .id_salt(("designer_types", idx))
                                                .max_height(240.0)
                                                .show(ui, |ui| {
                                                    for data_type in DATA_TYPES {
                                                        if ui
                                                            .selectable_label(
                                                                row.data_type == *data_type,
                                                                *data_type,
                                                            )
                                                            .clicked()
                                                        {
                                                            row.data_type =
                                                                (*data_type).to_string();
                                                            ui.close();
                                                        }
                                                    }
                                                });
                                        });
                                    });
                                });
                                ui.add_enabled(
                                    allow_pk,
                                    Checkbox::new(&mut row.primary_key, ""),
                                )
                                .on_hover_text(if allow_pk {
                                    "Clave primaria"
                                } else {
                                    "La clave primaria se define al crear la tabla"
                                });
                                ui.add_enabled(
                                    can_edit_definition,
                                    Checkbox::new(&mut row.not_null, ""),
                                );
                                ui.add_enabled(
                                    can_edit_definition,
                                    TextEdit::singleline(&mut row.default_value)
                                        .desired_width(130.0)
                                        .hint_text("default"),
                                );
                                if ui
                                    .add(
                                        Button::new(RichText::new("×").color(palette.muted))
                                            .frame(false),
                                    )
                                    .on_hover_text("Quitar columna")
                                    .clicked()
                                {
                                    remove_index = Some(idx);
                                }
                            });
                        }
                    });
                if let Some(idx) = remove_index {
                    self.rows.remove(idx);
                }

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(Button::new(RichText::new("+ Columna")).corner_radius(3))
                        .clicked()
                    {
                        self.rows.push(ColumnRow::empty());
                    }
                    ui.toggle_value(
                        &mut self.show_sql,
                        RichText::new("Ver SQL").small().color(palette.muted),
                    );
                    if let Ok(sql) = self.sql()
                        && ui
                            .add(
                                Button::new(RichText::new("Copiar SQL").small())
                                    .corner_radius(3),
                            )
                            .clicked()
                    {
                        clipboard::copy_text(ui.ctx(), sql);
                    }
                    if self.mode == DesignerMode::Alter {
                        ui.label(
                            RichText::new(
                                "Añade, quita, renombra o cambia tipo/NULL/DEFAULT de columnas.",
                            )
                            .small()
                            .color(palette.muted),
                        );
                    }
                });

                if self.show_sql {
                    ui.add_space(4.0);
                    Frame::new()
                        .fill(palette.editor_bg)
                        .stroke(Stroke::new(1.0, palette.border))
                        .corner_radius(3)
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ScrollArea::both()
                                .id_salt("designer_sql_preview")
                                .max_height(140.0)
                                .auto_shrink([false, false])
                                .show(ui, |ui| match self.sql() {
                                    Ok(sql) => {
                                        ui.add(
                                            Label::new(
                                                RichText::new(sql)
                                                    .font(egui::FontId::new(
                                                        12.0,
                                                        egui::FontFamily::Monospace,
                                                    ))
                                                    .color(palette.text),
                                            )
                                            .selectable(true),
                                        );
                                    }
                                    Err(message) => {
                                        ui.add(
                                            Label::new(
                                                RichText::new(message)
                                                    .small()
                                                    .color(palette.muted),
                                            )
                                            .wrap(),
                                        );
                                    }
                                });
                        });
                }

                if let Some(error) = &self.error {
                    ui.add_space(4.0);
                    Frame::new()
                        .fill(palette.danger.gamma_multiply(0.12))
                        .corner_radius(3)
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.add(
                                Label::new(RichText::new(error).small().color(palette.danger))
                                    .wrap(),
                            );
                        });
                }

                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    let confirm_label = match self.mode {
                        DesignerMode::Create => "Crear tabla",
                        DesignerMode::Alter => "Aplicar cambios",
                    };
                    if ui
                        .add(
                            Button::new(
                                RichText::new(confirm_label).color(Self::on_accent(palette)),
                            )
                            .fill(palette.accent)
                            .stroke(Stroke::NONE)
                            .corner_radius(3),
                        )
                        .clicked()
                    {
                        match self.sql() {
                            Ok(sql) => {
                                action = DesignerAction::Execute {
                                    title: if self.mode == DesignerMode::Create {
                                        format!("CREATE TABLE {}", self.table_name.trim())
                                    } else {
                                        format!("ALTER TABLE {}", self.table_name.trim())
                                    },
                                    sql,
                                };
                            }
                            Err(message) => self.error = Some(message),
                        }
                    }
                    if ui
                        .add(Button::new(RichText::new("Cancelar")).corner_radius(3))
                        .clicked()
                    {
                        action = DesignerAction::Close;
                    }
                });
            });
        action
    }

    fn on_accent(palette: &Palette) -> Color32 {
        if palette.dark {
            Color32::from_rgb(0x1a, 0x0d, 0x05)
        } else {
            Color32::WHITE
        }
    }
}
