use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::widgets::text_edit::TextEditState;
use eframe::egui::{
    self, Align, Align2, Button, Color32, ComboBox, Context, CornerRadius, FontFamily, FontId,
    Frame, Grid, Id, Label, Layout, Margin, Order, RichText, ScrollArea, Sense, Stroke, TextEdit,
    Ui, Window,
};
use ferro_core::export;
use ferro_core::{
    ColumnMeta, Connection, ConnectionConfig, DbError, DriverKind, HistoryEntry, ObjectKind,
    ObjectNode, QueryEvent, QuerySummary, Value, format_elapsed,
};
use ferro_store::Store;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{self, UnboundedSender};

use crate::clipboard;
use crate::complete::{self, Completion, SchemaIndex};
use crate::diagnostics::{self, Diagnostic, Severity};
use crate::designer::{
    DesignerAction, TableDesigner, database_from_node_path, qualifier_from_node_path,
    qualifier_from_table_path, schema_from_node_path,
};
use crate::editor;
use crate::grid::{self, GridSelection};
use crate::icons::{self, Icon};
use crate::logos;
use crate::table::{self, RowEditor, RowEditorAction, TableTab};
use crate::theme::{self, Palette, bold_font};

const MAX_RESULT_ROWS: usize = 50_000;
const INITIAL_PREFETCH: usize = 500;
const PREFETCH_STEP: usize = 1_000;
const TREE_RENDER_BUDGET: usize = 800;
const TERMINAL_RESULT_ROWS: usize = 100;

fn editor_id(tab_id: u64) -> Id {
    Id::unique(("dbruster_editor", tab_id))
}

fn tree_filter_id() -> Id {
    Id::unique("tree_filter_input")
}

/// Devuelve `(inicio, fin)` de la selección actual del editor en índices de carácter.
fn editor_char_range(ctx: &Context, tab_id: u64, len: usize) -> (usize, usize) {
    let id = editor_id(tab_id);
    let Some(state) = TextEditState::load(ctx, id) else {
        return (len, len);
    };
    let Some(range) = state.cursor.char_range() else {
        return (len, len);
    };
    let a = range.primary.index.0.min(len);
    let b = range.secondary.index.0.min(len);
    (a.min(b), a.max(b))
}

fn load_app_icon(ctx: &Context) -> egui::TextureHandle {
    let bytes = include_bytes!("../assets/icon-256.png");
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .expect("no se pudo decodificar el icono de la aplicación");
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    let color_image =
        egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba);
    ctx.load_texture("app_icon", color_image, egui::TextureOptions::LINEAR)
}

fn now_ts() -> i64 {
    chrono::Utc::now().timestamp()
}

fn short_info(info: &str) -> String {
    let first = info.split(',').next().unwrap_or(info).trim();
    let first = first.split(" on ").next().unwrap_or(first).trim();
    if first.chars().count() > 70 {
        let shortened: String = first.chars().take(67).collect();
        format!("{shortened}…")
    } else {
        first.to_string()
    }
}

/// Indica si una sentencia es DDL (cambia la estructura: tablas, vistas, índices…).
fn is_ddl(sql: &str) -> bool {
    let keyword = sql
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    matches!(
        keyword.as_str(),
        "CREATE" | "DROP" | "ALTER" | "TRUNCATE" | "RENAME" | "VACUUM"
    )
}

fn find_node_mut<'a>(nodes: &'a mut [TreeNode], path: &str) -> Option<&'a mut TreeNode> {
    for node in nodes {
        if node.node.path == path {
            return Some(node);
        }
        if let Some(children) = node.children.as_mut()
            && let Some(found) = find_node_mut(children, path)
        {
            return Some(found);
        }
    }
    None
}

fn nodes_to_tree(nodes: Vec<ObjectNode>) -> Vec<TreeNode> {
    nodes
        .into_iter()
        .map(|node| TreeNode {
            node,
            children: None,
            expanded: false,
            loading: false,
        })
        .collect()
}

fn filter_tree(nodes: &[TreeNode], query: &str) -> Vec<TreeNode> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return nodes.to_vec();
    }
    nodes
        .iter()
        .filter_map(|tree_node| {
            let filtered_children: Vec<TreeNode> = tree_node
                .children
                .as_ref()
                .map(|children| filter_tree(children, &q))
                .unwrap_or_default();
            let matches = tree_node.node.name.to_lowercase().contains(&q)
                || tree_node
                    .node
                    .detail
                    .as_deref()
                    .is_some_and(|d| d.to_lowercase().contains(&q));
            if matches || !filtered_children.is_empty() {
                let mut clone = tree_node.clone();
                if clone.children.is_some() {
                    if !filtered_children.is_empty() {
                        clone.expanded = true;
                    }
                    clone.children = Some(filtered_children);
                }
                Some(clone)
            } else {
                None
            }
        })
        .collect()
}

/// Construye un índice de esquema a partir de las ramas ya cargadas del árbol.
fn schema_from_tree(nodes: &[TreeNode]) -> SchemaIndex {
    let mut index = SchemaIndex::default();
    walk_schema(nodes, &mut index);
    index.tables.sort();
    index.tables.dedup();
    index
}

fn walk_schema(nodes: &[TreeNode], index: &mut SchemaIndex) {
    for tree_node in nodes {
        match tree_node.node.kind {
            ObjectKind::Table | ObjectKind::View | ObjectKind::Collection => {
                index.tables.push(tree_node.node.name.clone());
                if let Some(children) = &tree_node.children {
                    for child in children {
                        if child.node.kind == ObjectKind::Column {
                            index
                                .columns
                                .push((tree_node.node.name.clone(), child.node.name.clone()));
                        }
                    }
                }
            }
            ObjectKind::Key => {
                index.tables.push(tree_node.node.name.clone());
            }
            _ => {}
        }
        if let Some(children) = &tree_node.children {
            walk_schema(children, index);
        }
    }
}

#[derive(Clone)]
enum ConnState {
    Disconnected,
    Connecting,
    Connected,
    Error(String),
}

#[derive(Clone)]
struct TreeNode {
    node: ObjectNode,
    children: Option<Vec<TreeNode>>,
    expanded: bool,
    loading: bool,
}

struct Session {
    conn: Option<Arc<dyn Connection>>,
    state: ConnState,
    tree: Vec<TreeNode>,
    root_loaded: bool,
    tree_error: Option<String>,
    info: String,
    databases: Vec<String>,
    schemas: HashMap<String, Vec<String>>,
}

#[derive(Default)]
struct ResultState {
    columns: Vec<ColumnMeta>,
    rows: Vec<Vec<Value>>,
    truncated: bool,
    affected: Option<u64>,
    message: Option<String>,
    error: Option<String>,
    elapsed_ms: u64,
    selected: GridSelection,
}

struct DefinitionPane {
    node: ObjectNode,
    text: Option<String>,
    loading: bool,
    error: Option<String>,
}

#[derive(Clone)]
struct TerminalResultSnapshot {
    columns: Vec<ColumnMeta>,
    rows: Vec<Vec<Value>>,
    total_rows: usize,
    truncated: bool,
}

#[derive(Clone)]
struct TerminalEntry {
    time: String,
    tab_id: u64,
    tab_title: String,
    database: Option<String>,
    sql: String,
    ok: bool,
    elapsed_ms: u64,
    rows: usize,
    messages: Vec<String>,
    error: Option<String>,
    result: Option<TerminalResultSnapshot>,
    selection: GridSelection,
}

struct QueryTab {
    id: u64,
    profile_id: String,
    database: Option<String>,
    schema: Option<String>,
    file_path: Option<PathBuf>,
    title: String,
    sql: String,
    running: bool,
    rx: Option<mpsc::Receiver<Result<QueryEvent, DbError>>>,
    result: Option<ResultState>,
    started: Option<Instant>,
    last_executed: String,
    completion: Option<Completion>,
    last_sql: String,
    diagnostics: Vec<Diagnostic>,
    lint_sql: String,
    want_rows: usize,
    table: Option<TableTab>,
    definition: Option<DefinitionPane>,
    show_definition: bool,
    table_edits: HashMap<(usize, usize), table::CellEdit>,
    table_edit: grid::GridEditState,
    save_error: Option<String>,
    console: Vec<String>,
}

impl QueryTab {
    fn has_pending_rows(&self) -> bool {
        self.rx
            .as_ref()
            .is_some_and(|rx| !rx.is_empty() || !rx.is_closed())
    }
}

fn terminal_entry_from_tab(tab: &QueryTab) -> Option<TerminalEntry> {
    let state = tab.result.as_ref()?;
    let is_query_tab = tab.table.is_none() && tab.definition.is_none();
    let messages = if is_query_tab {
        tab.console.clone()
    } else {
        let mut lines = Vec::new();
        if let Some(affected) = state.affected {
            lines.push(format!(
                "{} fila{} afectada{}",
                affected,
                if affected == 1 { "" } else { "s" },
                if affected == 1 { "" } else { "s" }
            ));
        }
        if let Some(message) = &state.message {
            lines.push(message.clone());
        }
        lines
    };
    let error = state.error.clone();
    if state.columns.is_empty() && error.is_none() && messages.is_empty() {
        return None;
    }
    let result = if error.is_none() && !state.columns.is_empty() {
        let rows = state
            .rows
            .iter()
            .take(TERMINAL_RESULT_ROWS)
            .cloned()
            .collect::<Vec<_>>();
        Some(TerminalResultSnapshot {
            columns: state.columns.clone(),
            rows,
            total_rows: state.rows.len(),
            truncated: state.truncated || state.rows.len() > TERMINAL_RESULT_ROWS,
        })
    } else {
        None
    };
    let sql = if tab.last_executed.trim().is_empty() {
        tab.sql.clone()
    } else {
        tab.last_executed.clone()
    };
    Some(TerminalEntry {
        time: chrono::Local::now().format("%H:%M:%S").to_string(),
        tab_id: tab.id,
        tab_title: tab.title.clone(),
        database: tab.database.clone(),
        sql,
        ok: error.is_none(),
        elapsed_ms: state.elapsed_ms,
        rows: state.rows.len(),
        messages,
        error,
        result,
        selection: GridSelection::default(),
    })
}

struct PendingRowDelete {
    tab_id: u64,
    table_label: String,
    sql: String,
}

enum TableUiAction {
    Refresh,
    NewRow,
    EditRow(usize),
    DeleteRow(usize),
    NewColumn,
    AlterTable,
    Save,
    Discard,
    ToggleDefinition,
}

enum AppEvent {
    Connected {
        profile_id: String,
        result: Result<ConnectedInfo, String>,
    },
    Children {
        profile_id: String,
        parent_path: Option<String>,
        result: Result<Vec<ObjectNode>, String>,
    },
    QueryFinished {
        tab_id: u64,
        result: Result<QuerySummary, String>,
        elapsed_ms: u64,
    },
    TableSaved {
        tab_id: u64,
        result: Result<QuerySummary, String>,
        elapsed_ms: u64,
    },
    DefinitionLoaded {
        tab_id: u64,
        result: Result<String, String>,
    },
    SchemasLoaded {
        profile_id: String,
        database: Option<String>,
        result: Result<Vec<String>, String>,
    },
    DialogTest {
        result: Result<String, String>,
    },
    AlterColumns {
        profile_id: String,
        database: Option<String>,
        qualifier: String,
        table_name: String,
        add_column: bool,
        result: Result<Vec<ObjectNode>, String>,
    },
}

struct ConnectedInfo {
    conn: Arc<dyn Connection>,
    info: String,
    databases: Vec<String>,
    schemas: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Info,
    Success,
    Error,
}

struct Toast {
    kind: ToastKind,
    text: String,
    created: Instant,
}

#[derive(Clone, Copy)]
enum TopCommand {
    NewConnection,
    NewQuery,
    OpenFile,
    SaveQuery,
    SaveQueryAs,
    CloseTab,
    CloseAll,
    Quit,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Execute,
    ExecuteSelection,
    Cancel,
    RefreshResults,
    RefreshExplorer,
    NewTable,
    ExportCsv,
    ExportJson,
    CopyResults,
    CopyResultsHeaders,
    CopySql,
    Shortcuts,
    ToggleTheme,
    About,
}

struct ConnectionDialog {
    editing_id: Option<String>,
    name: String,
    kind: DriverKind,
    host: String,
    port: String,
    user: String,
    password: String,
    database: String,
    show_all_databases: bool,
    save_password: bool,
    testing: bool,
    test_result: Option<Result<String, String>>,
    error: Option<String>,
}

enum DialogAction {
    None,
    Close,
    Save { connect: bool },
    Test,
}

impl ConnectionDialog {
    fn from_kind(kind: DriverKind) -> Self {
        Self {
            editing_id: None,
            name: String::new(),
            kind,
            host: "localhost".to_string(),
            port: kind.default_port().to_string(),
            user: kind.default_user().to_string(),
            password: String::new(),
            database: String::new(),
            show_all_databases: false,
            save_password: true,
            testing: false,
            test_result: None,
            error: None,
        }
    }

    fn from_profile(profile: &ConnectionConfig) -> Self {
        Self {
            editing_id: Some(profile.id.clone()),
            name: profile.name.clone(),
            kind: profile.kind,
            host: profile.host.clone(),
            port: if profile.port == 0 {
                String::new()
            } else {
                profile.port.to_string()
            },
            user: profile.user.clone(),
            password: profile.password.clone(),
            database: profile.database.clone(),
            show_all_databases: profile.show_all_databases,
            save_password: !profile.password.is_empty(),
            testing: false,
            test_result: None,
            error: None,
        }
    }

    fn set_kind(&mut self, kind: DriverKind) {
        let old_port = self.kind.default_port().to_string();
        let old_user = self.kind.default_user().to_string();
        if self.port.trim().is_empty() || self.port.trim() == old_port {
            let new_port = kind.default_port();
            self.port = if new_port == 0 {
                String::new()
            } else {
                new_port.to_string()
            };
        }
        if self.user.trim().is_empty() || self.user == old_user {
            self.user = kind.default_user().to_string();
        }
        self.kind = kind;
        self.test_result = None;
        self.error = None;
    }

    fn to_config(&self) -> Result<ConnectionConfig, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Ponle un nombre a la conexión".to_string());
        }
        let id = self.editing_id.clone().unwrap_or_else(ferro_core::new_id);
        if self.kind.is_file_based() {
            let path = self.database.trim();
            if path.is_empty() {
                return Err("Elige el archivo de la base de datos SQLite".to_string());
            }
            return Ok(ConnectionConfig {
                id,
                name: name.to_string(),
                kind: self.kind,
                host: String::new(),
                port: 0,
                user: String::new(),
                password: String::new(),
                database: path.to_string(),
                show_all_databases: false,
            });
        }
        let host = self.host.trim();
        if host.is_empty() {
            return Err("Falta el host".to_string());
        }
        let port: u16 = self
            .port
            .trim()
            .parse()
            .map_err(|_| "Puerto inválido (debe ser un número entre 1 y 65535)".to_string())?;
        if port == 0 {
            return Err("El puerto debe ser mayor que 0".to_string());
        }
        Ok(ConnectionConfig {
            id,
            name: name.to_string(),
            kind: self.kind,
            host: host.to_string(),
            port,
            user: self.user.trim().to_string(),
            password: self.password.clone(),
            database: self.database.trim().to_string(),
            show_all_databases: self.kind == DriverKind::Postgres
                && self.show_all_databases,
        })
    }
}

enum TreeAction {
    Connect(String),
    Disconnect(String),
    Edit(String),
    Delete(String),
    ConfirmDelete(String),
    CancelDelete,
    SelectSession(String),
    NewTab(String),
    NewTable {
        profile_id: String,
        qualifier: String,
        database: Option<String>,
    },
    NewProfile,
    RefreshTree(String),
    ToggleNode {
        profile_id: String,
        node: ObjectNode,
    },
    AlterTable {
        profile_id: String,
        node: ObjectNode,
    },
    OpenPreview {
        profile_id: String,
        title: String,
        sql: String,
        database: Option<String>,
    },
    OpenTable {
        profile_id: String,
        node: ObjectNode,
    },
    OpenDefinition {
        profile_id: String,
        node: ObjectNode,
    },
    BindQueryContext {
        profile_id: String,
        database: Option<String>,
        schema: Option<String>,
    },
    NewQueryInContext {
        profile_id: String,
        database: Option<String>,
        schema: Option<String>,
    },
}

#[derive(Default)]
struct CentralActions {
    run_full: bool,
    run_selection: bool,
    cancel: bool,
    export_csv: bool,
    export_json: bool,
    new_tab: bool,
    new_connection: bool,
    refresh_results: bool,
    refresh_tab: Option<u64>,
    refresh_explorer: bool,
    new_table: bool,
    new_table_profile: Option<String>,
    copy_sql: bool,
    copy_sql_tab: Option<u64>,
    copy_results: bool,
    copy_results_headers: bool,
    editor_copy: bool,
    editor_cut: bool,
    editor_paste: bool,
    duplicate_tab: bool,
    close_tab: bool,
    close_others: bool,
    close_all: bool,
    open_shortcuts: bool,
    toast: Option<String>,
    schemas_request: Option<(String, Option<String>)>,
}

pub struct FerroApp {
    rt: Handle,
    store: Store,
    palette: Palette,
    dark: bool,
    icon: egui::TextureHandle,
    events_tx: UnboundedSender<AppEvent>,
    events_rx: mpsc::UnboundedReceiver<AppEvent>,
    sessions: HashMap<String, Session>,
    active_session: Option<String>,
    tabs: Vec<QueryTab>,
    active_tab: Option<u64>,
    next_tab: u64,
    query_counter: usize,
    dialog: Option<ConnectionDialog>,
    picker: bool,
    designer: Option<TableDesigner>,
    row_editor: Option<RowEditor>,
    pending_row_delete: Option<PendingRowDelete>,
    toasts: Vec<Toast>,
    confirm_delete: Option<String>,
    tree_filter: String,
    picker_filter: String,
    show_shortcuts: bool,
    terminal: Vec<TerminalEntry>,
    show_terminal: bool,
    selected_result: Option<u64>,
    pending_open: Option<PathBuf>,
}

impl FerroApp {
    pub fn new(cc: &eframe::CreationContext<'_>, rt: Handle) -> Self {
        Self::new_with_file(cc, rt, None)
    }

    pub fn new_with_file(
        cc: &eframe::CreationContext<'_>,
        rt: Handle,
        initial_file: Option<PathBuf>,
    ) -> Self {
        theme::setup_fonts(&cc.egui_ctx);
        let palette = Palette::dark();
        theme::apply(&cc.egui_ctx, &palette);
        let icon = load_app_icon(&cc.egui_ctx);
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        Self {
            rt,
            store: Store::load(),
            palette,
            dark: true,
            icon,
            events_tx,
            events_rx,
            sessions: HashMap::new(),
            active_session: None,
            tabs: Vec::new(),
            active_tab: None,
            next_tab: 1,
            query_counter: 0,
            dialog: None,
            picker: false,
            designer: None,
            row_editor: None,
            pending_row_delete: None,
            toasts: Vec::new(),
            confirm_delete: None,
            tree_filter: String::new(),
            picker_filter: String::new(),
            show_shortcuts: false,
            terminal: Vec::new(),
            show_terminal: false,
            selected_result: None,
            pending_open: initial_file,
        }
    }

    fn on_accent(palette: &Palette) -> Color32 {
        if palette.dark {
            Color32::from_rgb(0x1a, 0x0d, 0x05)
        } else {
            Color32::WHITE
        }
    }

    fn toast(&mut self, kind: ToastKind, text: impl Into<String>) {
        self.toasts.push(Toast {
            kind,
            text: text.into(),
            created: Instant::now(),
        });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
    }

    fn poll_events(&mut self, ctx: &Context) {
        loop {
            match self.events_rx.try_recv() {
                Ok(event) => self.handle_event(event, ctx),
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => break,
            }
        }
    }

    fn handle_event(&mut self, event: AppEvent, ctx: &Context) {
        match event {
            AppEvent::Connected { profile_id, result } => match result {
                Ok(info) => {
                    let session =
                        self.sessions
                            .entry(profile_id.clone())
                            .or_insert_with(|| Session {
                                conn: None,
                                state: ConnState::Connecting,
                                tree: Vec::new(),
                                root_loaded: false,
                                tree_error: None,
                                info: String::new(),
                                databases: Vec::new(),
                                schemas: HashMap::new(),
                            });
                    session.conn = Some(info.conn.clone());
                    session.state = ConnState::Connected;
                    session.info = info.info.clone();
                    session.databases = info.databases.clone();
                    session.schemas.clear();
                    session
                        .schemas
                        .insert(String::new(), info.schemas.clone());
                    session.tree.clear();
                    session.root_loaded = false;
                    session.tree_error = None;
                    self.active_session = Some(profile_id.clone());
                    self.request_children(profile_id, None, ctx);
                }
                Err(message) => {
                    if let Some(session) = self.sessions.get_mut(&profile_id) {
                        session.state = ConnState::Error(message.clone());
                        session.conn = None;
                    }
                    let name = self
                        .store
                        .profile(&profile_id)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| "Conexión".to_string());
                    self.toast(ToastKind::Error, format!("{name}: {message}"));
                }
            },
            AppEvent::Children {
                profile_id,
                parent_path,
                result,
            } => {
                let Some(session) = self.sessions.get_mut(&profile_id) else {
                    return;
                };
                match result {
                    Ok(nodes) => {
                        let tree = nodes_to_tree(nodes);
                        if let Some(path) = parent_path {
                            if let Some(target) = find_node_mut(&mut session.tree, &path) {
                                target.children = Some(tree);
                                target.loading = false;
                                target.expanded = true;
                            }
                        } else {
                            session.tree = tree;
                            session.root_loaded = true;
                            session.tree_error = None;
                        }
                    }
                    Err(message) => {
                        if let Some(path) = parent_path {
                            if let Some(target) = find_node_mut(&mut session.tree, &path) {
                                target.loading = false;
                                target.expanded = false;
                            }
                            self.toast(ToastKind::Error, message);
                        } else {
                            session.root_loaded = true;
                            session.tree_error = Some(message);
                        }
                    }
                }
            }
            AppEvent::QueryFinished {
                tab_id,
                result,
                elapsed_ms,
            } => {
                let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
                    return;
                };
                let history_data = {
                    let tab = &mut self.tabs[idx];
                    tab.running = false;
                    tab.started = None;
                    let mut console_lines = Vec::new();
                    let (ok, rows) = {
                        let state = tab.result.get_or_insert_with(ResultState::default);
                        state.elapsed_ms = elapsed_ms;
                        match &result {
                            Ok(summary) => {
                                if let Some(n) = summary.rows_affected {
                                    state.affected = Some(n);
                                    console_lines.push(format!(
                                        "{} fila{} afectada{}",
                                        n,
                                        if n == 1 { "" } else { "s" },
                                        if n == 1 { "" } else { "s" }
                                    ));
                                }
                                if let Some(message) = &summary.message {
                                    state.message = Some(message.clone());
                                    console_lines.push(message.clone());
                                }
                                if state.error.is_none() && !state.columns.is_empty() {
                                    console_lines.push(format!(
                                        "{} fila{} devuelta{} · {}",
                                        state.rows.len(),
                                        if state.rows.len() == 1 { "" } else { "s" },
                                        if state.rows.len() == 1 { "" } else { "s" },
                                        format_elapsed(elapsed_ms)
                                    ));
                                } else if state.error.is_none() && console_lines.is_empty() {
                                    console_lines.push(format!(
                                        "Sentencia ejecutada · {}",
                                        format_elapsed(elapsed_ms)
                                    ));
                                }
                            }
                            Err(message) => {
                                state.error = Some(message.clone());
                                console_lines.push(format!("Error: {message}"));
                            }
                        }
                        let ok = result.is_ok() && state.error.is_none();
                        (ok, state.rows.len())
                    };
                    let mut terminal_entry = None;
                    if tab.table.is_none() && tab.definition.is_none() {
                        for line in console_lines {
                            if tab.console.last() != Some(&line) {
                                tab.console.push(line);
                            }
                        }
                        let error = tab
                            .result
                            .as_ref()
                            .and_then(|state| state.error.clone());
                        let result = tab.result.as_ref().and_then(|state| {
                            if state.error.is_some() || state.columns.is_empty() {
                                return None;
                            }
                            let rows = state
                                .rows
                                .iter()
                                .take(TERMINAL_RESULT_ROWS)
                                .cloned()
                                .collect::<Vec<_>>();
                            Some(TerminalResultSnapshot {
                                columns: state.columns.clone(),
                                rows,
                                total_rows: state.rows.len(),
                                truncated: state.truncated
                                    || state.rows.len() > TERMINAL_RESULT_ROWS,
                            })
                        });
                        terminal_entry = Some(TerminalEntry {
                            time: chrono::Local::now().format("%H:%M:%S").to_string(),
                            tab_id,
                            tab_title: tab.title.clone(),
                            database: tab.database.clone(),
                            sql: tab.last_executed.clone(),
                            ok,
                            elapsed_ms,
                            rows,
                            messages: tab.console.clone(),
                            error,
                            result,
                            selection: GridSelection::default(),
                        });
                    }
                    let profile_id = tab.profile_id.clone();
                    (
                        profile_id,
                        tab.last_executed.clone(),
                        ok,
                        rows,
                        terminal_entry,
                    )
                };
                let (profile_id, sql, ok, rows, terminal_entry) = history_data;
                if let Some(entry) = terminal_entry {
                    let tab_id = entry.tab_id;
                    if let Some(pos) = self
                        .terminal
                        .iter()
                        .position(|existing| existing.tab_id == tab_id)
                    {
                        self.terminal.remove(pos);
                    }
                    self.terminal.push(entry);
                    if self.terminal.len() > 500 {
                        let excess = self.terminal.len() - 500;
                        self.terminal.drain(..excess);
                    }
                    self.selected_result = Some(tab_id);
                    self.show_terminal = true;
                }
                let connection = self
                    .store
                    .profile(&profile_id)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "(perfil eliminado)".to_string());
                let refresh_explorer = ok && is_ddl(&sql);
                self.store.add_history(HistoryEntry {
                    ts: now_ts(),
                    connection,
                    sql,
                    ok,
                    rows,
                    elapsed_ms,
                });

                // Si fue DDL, refresca el explorador para que aparezca la nueva tabla.
                if refresh_explorer {
                    self.refresh_explorer(profile_id, ctx);
                }
                // Tras una escritura (INSERT/UPDATE/DELETE) en una pestaña de tabla,
                // vuelve a cargar los datos de la tabla.
                let table_refresh = if ok {
                    self.tabs.iter().find(|tab| tab.id == tab_id).and_then(|tab| {
                        let table = tab.table.as_ref()?;
                        (tab.last_executed.trim() != table.select_sql.trim())
                            .then(|| table.select_sql.clone())
                    })
                } else {
                    None
                };
                if let Some(select_sql) = table_refresh {
                    self.toast(ToastKind::Success, "Cambios aplicados en la tabla");
                    self.run_tab_sql(tab_id, select_sql, ctx);
                }
            }
            AppEvent::TableSaved {
                tab_id,
                result,
                elapsed_ms,
            } => {
                let Some(idx) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
                    return;
                };
                match result {
                    Ok(summary) => {
                        let select_sql;
                        let affected = summary.rows_affected.unwrap_or(0);
                        {
                            let tab = &mut self.tabs[idx];
                            tab.running = false;
                            tab.started = None;
                            tab.table_edits.clear();
                            tab.table_edit = grid::GridEditState::default();
                            tab.save_error = None;
                            select_sql = tab.table.as_ref().map(|table| table.select_sql.clone());
                        }
                        self.toast(
                            ToastKind::Success,
                            format!(
                                "Cambios guardados · {affected} fila{} afectada{} · {}",
                                if affected == 1 { "" } else { "s" },
                                if affected == 1 { "" } else { "s" },
                                format_elapsed(elapsed_ms)
                            ),
                        );
                        if let Some(select_sql) = select_sql {
                            self.run_tab_sql(tab_id, select_sql, ctx);
                        }
                    }
                    Err(message) => {
                        {
                            let tab = &mut self.tabs[idx];
                            tab.running = false;
                            tab.started = None;
                            tab.save_error = Some(message.clone());
                        }
                        self.toast(ToastKind::Error, format!("Error al guardar: {message}"));
                    }
                }
                ctx.request_repaint();
            }
            AppEvent::SchemasLoaded {
                profile_id,
                database,
                result,
            } => {
                if let Some(session) = self.sessions.get_mut(&profile_id) {
                    session
                        .schemas
                        .insert(database.unwrap_or_default(), result.unwrap_or_default());
                }
                ctx.request_repaint();
            }
            AppEvent::DefinitionLoaded { tab_id, result } => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id)
                    && let Some(definition) = tab.definition.as_mut()
                {
                    definition.loading = false;
                    match result {
                        Ok(text) => {
                            definition.text = Some(text);
                            definition.error = None;
                        }
                        Err(message) => {
                            definition.error = Some(message);
                        }
                    }
                }
                ctx.request_repaint();
            }
            AppEvent::DialogTest { result } => {
                if let Some(dialog) = self.dialog.as_mut() {
                    dialog.testing = false;
                    dialog.test_result = Some(result);
                }
                ctx.request_repaint();
            }
            AppEvent::AlterColumns {
                profile_id,
                database,
                qualifier,
                table_name,
                add_column,
                result,
            } => {
                let kind = self
                    .store
                    .profile(&profile_id)
                    .map(|p| p.kind)
                    .unwrap_or(DriverKind::Sqlite);
                match result {
                    Ok(columns) => {
                        let pairs: Vec<(String, String, bool, bool)> = columns
                            .into_iter()
                            .filter(|c| c.kind == ObjectKind::Column)
                            .map(|c| {
                                let detail = c.detail.as_deref().unwrap_or("");
                                let mut parts = detail.split(" · ");
                                let data_type = parts.next().unwrap_or("").trim().to_string();
                                let mut not_null = false;
                                let mut pk = false;
                                for flag in parts {
                                    if flag.eq_ignore_ascii_case("NOT NULL") {
                                        not_null = true;
                                    } else if flag.eq_ignore_ascii_case("PK") {
                                        pk = true;
                                    }
                                }
                                (c.name, data_type, not_null, pk)
                            })
                            .collect();
                        let mut designer = TableDesigner::alter(
                            profile_id,
                            kind,
                            qualifier,
                            table_name,
                            pairs,
                        );
                        if add_column {
                            designer.add_empty_column();
                        }
                        designer.database = database;
                        self.designer = Some(designer);
                    }
                    Err(message) => {
                        self.toast(ToastKind::Error, message);
                    }
                }
                ctx.request_repaint();
            }
        }
    }

    fn poll_tab_queries(&mut self) {
        for tab in &mut self.tabs {
            let Some(rx) = tab.rx.as_mut() else {
                continue;
            };
            let mut drop_rx = false;
            loop {
                if rx.is_closed() && rx.is_empty() {
                    drop_rx = true;
                    break;
                }
                let loaded = tab.result.as_ref().map_or(0, |state| state.rows.len());
                if loaded >= MAX_RESULT_ROWS {
                    if let Some(state) = tab.result.as_mut() {
                        state.truncated = true;
                    }
                    drop_rx = true;
                    break;
                }
                if loaded >= tab.want_rows {
                    break;
                }
                match rx.try_recv() {
                    Ok(Ok(QueryEvent::Columns(columns))) => {
                        let state = tab.result.get_or_insert_with(ResultState::default);
                        state.columns = columns;
                    }
                    Ok(Ok(QueryEvent::Rows(batch))) => {
                        let state = tab.result.get_or_insert_with(ResultState::default);
                        let remaining = MAX_RESULT_ROWS.saturating_sub(state.rows.len());
                        if remaining == 0 {
                            state.truncated = true;
                            drop_rx = true;
                        } else if batch.len() > remaining {
                            state.truncated = true;
                            state.rows.extend(batch.into_iter().take(remaining));
                            drop_rx = true;
                        } else {
                            state.rows.extend(batch);
                        }
                        if state.rows.len() >= MAX_RESULT_ROWS {
                            state.truncated = true;
                            drop_rx = true;
                        }
                        if drop_rx {
                            break;
                        }
                    }
                    Ok(Ok(QueryEvent::Affected(n))) => {
                        let state = tab.result.get_or_insert_with(ResultState::default);
                        state.affected = Some(n);
                    }
                    Ok(Ok(QueryEvent::Notice(message))) => {
                        let state = tab.result.get_or_insert_with(ResultState::default);
                        state.message = Some(message.clone());
                        if tab.table.is_none() && tab.definition.is_none() {
                            let line = format!("Aviso: {message}");
                            if tab.console.last() != Some(&line) {
                                tab.console.push(line);
                            }
                        }
                    }
                    Ok(Err(err)) => {
                        let state = tab.result.get_or_insert_with(ResultState::default);
                        state.error = Some(err.message.clone());
                        if tab.table.is_none() && tab.definition.is_none() {
                            let line = format!("Error: {}", err.message);
                            if tab.console.last() != Some(&line) {
                                tab.console.push(line);
                            }
                        }
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        drop_rx = true;
                        break;
                    }
                }
            }
            if drop_rx {
                tab.rx = None;
            }
        }
    }

    fn connect_profile(&mut self, profile_id: &str, ctx: &Context) {
        let Some(profile) = self.store.profile(profile_id).cloned() else {
            self.toast(ToastKind::Error, "El perfil ya no existe");
            return;
        };
        self.sessions.insert(
            profile_id.to_string(),
            Session {
                conn: None,
                state: ConnState::Connecting,
                tree: Vec::new(),
                root_loaded: false,
                tree_error: None,
                info: String::new(),
                databases: Vec::new(),
                schemas: HashMap::new(),
            },
        );
        self.active_session = Some(profile_id.to_string());
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        let id = profile_id.to_string();
        self.rt.spawn(async move {
            let result = match ferro_drivers::connect(&profile).await {
                Ok(conn) => {
                    let info = conn.server_info();
                    let databases = conn.databases().await.unwrap_or_default();
                    let schemas = conn.schemas(None).await.unwrap_or_default();
                    Ok(ConnectedInfo {
                        conn,
                        info,
                        databases,
                        schemas,
                    })
                }
                Err(err) => Err(err.message),
            };
            let _ = tx.send(AppEvent::Connected {
                profile_id: id,
                result,
            });
            ctx2.request_repaint();
        });
    }

    fn disconnect_profile(&mut self, profile_id: &str) {
        for tab in &self.tabs {
            if tab.running
                && tab.profile_id == profile_id
                && let Some(conn) = self
                    .sessions
                    .get(profile_id)
                    .and_then(|session| session.conn.clone())
                && let Some(handle) = conn.cancel_handle()
            {
                self.rt.spawn(async move { handle.cancel().await });
            }
        }
        self.sessions.remove(profile_id);
        if self.active_session.as_deref() == Some(profile_id) {
            self.active_session = None;
        }
        self.toast(ToastKind::Info, "Desconectado");
    }

    /// Recarga el explorador de objetos de una conexión (tras un DDL, p. ej.).
    fn refresh_explorer(&mut self, profile_id: String, ctx: &Context) {
        let connected = self
            .sessions
            .get(&profile_id)
            .is_some_and(|session| session.conn.is_some());
        if connected {
            self.request_children(profile_id, None, ctx);
        }
    }

    /// Carga las columnas de una tabla y abre el diseñador en modo alterar.
    fn open_alter_table(&mut self, profile_id: String, table: ObjectNode, ctx: &Context) {
        self.open_alter_table_columns(profile_id, table, false, ctx);
    }

    /// Abre el diseñador para una pestaña de tabla, opcionalmente con una columna vacía.
    fn open_alter_table_for(
        &mut self,
        profile_id: String,
        table_name: String,
        path: String,
        add_column: bool,
        ctx: &Context,
    ) {
        let table = ObjectNode {
            path,
            name: table_name,
            kind: ObjectKind::Table,
            expandable: true,
            detail: None,
            preview: None,
        };
        self.open_alter_table_columns(profile_id, table, add_column, ctx);
    }

    fn open_alter_table_columns(
        &mut self,
        profile_id: String,
        table: ObjectNode,
        add_column: bool,
        ctx: &Context,
    ) {
        let Some(conn) = self
            .sessions
            .get(&profile_id)
            .and_then(|session| session.conn.clone())
        else {
            self.toast(ToastKind::Error, "La conexión no está activa");
            return;
        };
        let table_name = table.name.clone();
        let kind = self
            .store
            .profile(&profile_id)
            .map(|p| p.kind)
            .unwrap_or(DriverKind::Sqlite);
        let qualifier = qualifier_from_table_path(kind, &table.path);
        let database = database_from_node_path(kind, &table.path);
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        self.rt.spawn(async move {
            let result = conn
                .children(Some(&table))
                .await
                .map_err(|err| err.message);
            let _ = tx.send(AppEvent::AlterColumns {
                profile_id,
                database,
                qualifier,
                table_name,
                add_column,
                result,
            });
            ctx2.request_repaint();
        });
    }

    fn request_children(&mut self, profile_id: String, parent: Option<ObjectNode>, ctx: &Context) {
        let Some(conn) = self
            .sessions
            .get(&profile_id)
            .and_then(|session| session.conn.clone())
        else {
            return;
        };
        let parent_path = parent.as_ref().map(|p| p.path.clone());
        if let Some(session) = self.sessions.get_mut(&profile_id) {
            match &parent_path {
                Some(path) => {
                    if let Some(target) = find_node_mut(&mut session.tree, path) {
                        target.loading = true;
                        target.expanded = true;
                        target.children = None;
                    }
                }
                None => {
                    session.root_loaded = false;
                    session.tree_error = None;
                }
            }
        }
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        self.rt.spawn(async move {
            let result = conn
                .children(parent.as_ref())
                .await
                .map_err(|err| err.message);
            let _ = tx.send(AppEvent::Children {
                profile_id,
                parent_path,
                result,
            });
            ctx2.request_repaint();
        });
    }

    fn toggle_node(&mut self, profile_id: &str, node: ObjectNode, ctx: &Context) {
        let should_load = {
            let Some(session) = self.sessions.get_mut(profile_id) else {
                return;
            };
            let Some(target) = find_node_mut(&mut session.tree, &node.path) else {
                return;
            };
            if !target.node.expandable {
                return;
            }
            if target.expanded {
                target.expanded = false;
                false
            } else if target.children.is_some() {
                target.expanded = true;
                false
            } else {
                target.expanded = true;
                target.loading = true;
                true
            }
        };
        if should_load {
            self.request_children(profile_id.to_string(), Some(node), ctx);
        }
    }

    fn create_tab(
        &mut self,
        profile_id: String,
        title: String,
        sql: String,
        run: bool,
        ctx: &Context,
    ) {
        self.create_tab_with_context(profile_id, title, sql, run, None, None, ctx);
    }

    fn create_tab_with_database(
        &mut self,
        profile_id: String,
        title: String,
        sql: String,
        run: bool,
        database: Option<String>,
        ctx: &Context,
    ) {
        self.create_tab_with_context(profile_id, title, sql, run, database, None, ctx);
    }

    #[allow(clippy::too_many_arguments)]
    fn create_tab_with_context(
        &mut self,
        profile_id: String,
        title: String,
        sql: String,
        run: bool,
        database: Option<String>,
        schema: Option<String>,
        ctx: &Context,
    ) {
        let tab_id = self.next_tab;
        self.next_tab += 1;
        self.tabs.push(QueryTab {
            id: tab_id,
            profile_id: profile_id.clone(),
            database,
            schema,
            file_path: None,
            title,
            sql,
            running: false,
            rx: None,
            result: None,
            started: None,
            last_executed: String::new(),
            completion: None,
            last_sql: String::new(),
            diagnostics: Vec::new(),
            lint_sql: String::new(),
            want_rows: INITIAL_PREFETCH,
            table: None,
            definition: None,
            show_definition: true,
            table_edits: HashMap::new(),
            table_edit: grid::GridEditState::default(),
            save_error: None,
            console: Vec::new(),
        });
        self.active_tab = Some(tab_id);
        if run {
            let connected = self
                .sessions
                .get(&profile_id)
                .is_some_and(|session| session.conn.is_some());
            if connected {
                self.execute_tab(tab_id, false, ctx);
            } else {
                self.toast(
                    ToastKind::Info,
                    "Conéctate al perfil para ejecutar la consulta",
                );
            }
        }
    }

    fn spawn_definition_load(&mut self, tab_id: u64, node: ObjectNode, ctx: &Context) {
        let Some(profile_id) = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .map(|tab| tab.profile_id.clone())
        else {
            return;
        };
        let Some(conn) = self
            .sessions
            .get(&profile_id)
            .and_then(|session| session.conn.clone())
        else {
            if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id)
                && let Some(definition) = tab.definition.as_mut()
            {
                definition.loading = false;
                definition.error = Some("La conexión no está activa".to_string());
            }
            return;
        };
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id)
            && let Some(definition) = tab.definition.as_mut()
        {
            definition.loading = true;
            definition.error = None;
        }
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        self.rt.spawn(async move {
            let result = conn
                .definition(&node)
                .await
                .map_err(|err| err.message);
            let _ = tx.send(AppEvent::DefinitionLoaded { tab_id, result });
            ctx2.request_repaint();
        });
    }

    fn reload_definition(&mut self, tab_id: u64, ctx: &Context) {
        let Some(node) = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .and_then(|tab| tab.definition.as_ref().map(|def| def.node.clone()))
        else {
            return;
        };
        self.spawn_definition_load(tab_id, node, ctx);
    }

    fn request_schemas(
        &mut self,
        profile_id: String,
        database: Option<String>,
        ctx: &Context,
    ) {
        if profile_id.is_empty() {
            return;
        }
        let key = database.clone().unwrap_or_default();
        let Some(conn) = self
            .sessions
            .get(&profile_id)
            .and_then(|session| session.conn.clone())
        else {
            return;
        };
        let already = self
            .sessions
            .get(&profile_id)
            .is_some_and(|session| session.schemas.contains_key(&key));
        if already {
            return;
        }
        if let Some(session) = self.sessions.get_mut(&profile_id) {
            session.schemas.insert(key, Vec::new());
        }
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        self.rt.spawn(async move {
            let result = conn
                .schemas(database.as_deref())
                .await
                .map_err(|err| err.message);
            let _ = tx.send(AppEvent::SchemasLoaded {
                profile_id,
                database,
                result,
            });
            ctx2.request_repaint();
        });
    }

    fn open_definition_tab(&mut self, profile_id: String, node: ObjectNode, ctx: &Context) {
        let connected = self
            .sessions
            .get(&profile_id)
            .is_some_and(|session| session.conn.is_some());
        if !connected {
            self.toast(
                ToastKind::Error,
                "Conéctate a la conexión para ver la definición",
            );
            return;
        }
        if let Some(tab) = self.tabs.iter().find(|tab| {
            tab.profile_id == profile_id
                && tab.table.is_none()
                && tab
                    .definition
                    .as_ref()
                    .is_some_and(|definition| definition.node.path == node.path)
        }) {
            self.active_tab = Some(tab.id);
            return;
        }
        let kind = self
            .store
            .profile(&profile_id)
            .map(|profile| profile.kind)
            .unwrap_or(DriverKind::Sqlite);
        let database = database_from_node_path(kind, &node.path);
        let tab_id = self.next_tab;
        self.next_tab += 1;
        self.tabs.push(QueryTab {
            id: tab_id,
            profile_id,
            database,
            schema: None,
            file_path: None,
            title: node.name.clone(),
            sql: String::new(),
            running: false,
            rx: None,
            result: None,
            started: None,
            last_executed: String::new(),
            completion: None,
            last_sql: String::new(),
            diagnostics: Vec::new(),
            lint_sql: String::new(),
            want_rows: INITIAL_PREFETCH,
            table: None,
            definition: Some(DefinitionPane {
                node: node.clone(),
                text: None,
                loading: true,
                error: None,
            }),
            show_definition: true,
            table_edits: HashMap::new(),
            table_edit: grid::GridEditState::default(),
            save_error: None,
            console: Vec::new(),
        });
        self.active_tab = Some(tab_id);
        self.spawn_definition_load(tab_id, node, ctx);
    }

    fn new_query_tab(&mut self, ctx: &Context) {
        let active = self
            .active_tab
            .and_then(|id| self.tabs.iter().find(|tab| tab.id == id));
        let database = active.and_then(|tab| tab.database.clone());
        let schema = active.and_then(|tab| tab.schema.clone());
        let profile_id = active
            .map(|tab| tab.profile_id.clone())
            .filter(|profile_id| !profile_id.is_empty())
            .or_else(|| self.active_session.clone())
            .or_else(|| self.store.profiles().first().map(|p| p.id.clone()));
        let Some(profile_id) = profile_id else {
            self.picker = true;
            return;
        };
        self.query_counter += 1;
        let title = format!("Consulta {}", self.query_counter);
        self.create_tab_with_context(profile_id, title, String::new(), false, database, schema, ctx);
    }

    fn focus_tab(&mut self, tab_id: u64) {
        self.active_tab = Some(tab_id);
        if self.terminal.iter().any(|entry| entry.tab_id == tab_id) {
            self.selected_result = Some(tab_id);
        }
    }

    fn active_profile_id(&self) -> Option<String> {
        self.active_tab
            .and_then(|id| self.tabs.iter().find(|t| t.id == id))
            .map(|t| t.profile_id.clone())
            .filter(|profile_id| !profile_id.is_empty())
            .or_else(|| self.active_session.clone())
    }

    fn default_qualifier_for(&self, profile_id: &str, kind: DriverKind) -> String {
        fn walk(nodes: &[TreeNode], kind: DriverKind) -> Option<String> {
            for node in nodes {
                if matches!(node.node.kind, ObjectKind::Database | ObjectKind::Schema) {
                    let qualifier = qualifier_from_node_path(kind, &node.node.path);
                    if !qualifier.is_empty() {
                        return Some(qualifier);
                    }
                }
                if let Some(children) = &node.children
                    && let Some(found) = walk(children, kind)
                {
                    return Some(found);
                }
            }
            None
        }
        self.sessions
            .get(profile_id)
            .and_then(|session| walk(&session.tree, kind))
            .unwrap_or_default()
    }

    fn open_new_table(&mut self, profile_id: String, qualifier: String, database: Option<String>) {
        let Some(profile) = self.store.profile(&profile_id).cloned() else {
            self.toast(ToastKind::Error, "El perfil ya no existe");
            return;
        };
        if !profile.kind.is_sql() {
            self.toast(
                ToastKind::Info,
                "El diseñador de tablas solo está disponible para motores SQL",
            );
            return;
        }
        let connected = self
            .sessions
            .get(&profile_id)
            .is_some_and(|session| session.conn.is_some());
        if !connected {
            self.toast(
                ToastKind::Error,
                "Conéctate a la conexión para crear tablas",
            );
            return;
        }
        let qualifier = if qualifier.is_empty() {
            self.default_qualifier_for(&profile_id, profile.kind)
        } else {
            qualifier
        };
        let mut designer = TableDesigner::new(profile_id, profile.kind, qualifier);
        designer.database = database;
        self.designer = Some(designer);
    }

    fn cycle_tab(&mut self, forward: bool) {
        if self.tabs.is_empty() {
            return;
        }
        let current = self
            .active_tab
            .and_then(|id| self.tabs.iter().position(|t| t.id == id))
            .unwrap_or(0);
        let len = self.tabs.len();
        let next = if forward {
            (current + 1) % len
        } else {
            (current + len - 1) % len
        };
        self.focus_tab(self.tabs[next].id);
    }

    fn close_all_tabs(&mut self) {
        let running: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| t.running)
            .map(|t| t.id)
            .collect();
        for id in running {
            self.cancel_tab(id);
        }
        self.tabs.clear();
        self.active_tab = None;
    }

    fn copy_tab_sql(&mut self, ctx: &Context, tab_id: u64) {
        let Some(sql) = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.sql.clone())
        else {
            return;
        };
        if sql.is_empty() {
            self.toast(ToastKind::Info, "El editor está vacío");
            return;
        }
        clipboard::copy_text(ctx, sql);
        self.toast(ToastKind::Success, "SQL copiado al portapapeles");
    }

    fn copy_active_results(&mut self, ctx: &Context, headers: bool) {
        let text = self
            .active_tab
            .and_then(|id| self.tabs.iter().find(|t| t.id == id))
            .and_then(|tab| tab.result.as_ref())
            .map(|result| grid::all_text(&result.columns, &result.rows, headers))
            .unwrap_or_default();
        if text.is_empty() {
            self.toast(ToastKind::Info, "No hay resultados que copiar");
            return;
        }
        clipboard::copy_text(ctx, text);
        self.toast(
            ToastKind::Success,
            if headers {
                "Resultados copiados con cabeceras"
            } else {
                "Resultados copiados al portapapeles"
            },
        );
    }

    fn editor_clipboard_copy(&mut self, ctx: &Context, tab_id: u64, cut: bool) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let len = self.tabs[idx].sql.chars().count();
        let (start, end) = editor_char_range(ctx, tab_id, len);
        if cut && start == end {
            self.toast(ToastKind::Info, "Selecciona texto para cortar");
            return;
        }
        let chars: Vec<char> = self.tabs[idx].sql.chars().collect();
        let text: String = if start == end {
            self.tabs[idx].sql.clone()
        } else {
            chars[start..end].iter().collect()
        };
        if text.is_empty() {
            self.toast(ToastKind::Info, "Nada que copiar");
            return;
        }
        clipboard::copy_text(ctx, text);
        if cut {
            let mut new_sql = String::with_capacity(self.tabs[idx].sql.len());
            new_sql.extend(chars[..start].iter());
            new_sql.extend(chars[end..].iter());
            let tab = &mut self.tabs[idx];
            tab.sql = new_sql;
            tab.last_sql = tab.sql.clone();
            tab.completion = None;
            set_textedit_cursor(ctx, editor_id(tab_id), start);
            self.toast(ToastKind::Success, "Cortado al portapapeles");
        } else {
            self.toast(
                ToastKind::Success,
                if start == end {
                    "SQL copiado al portapapeles"
                } else {
                    "Selección copiada al portapapeles"
                },
            );
        }
        ctx.request_repaint();
    }

    fn editor_paste(&mut self, ctx: &Context, tab_id: u64) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let Some(text) = clipboard::paste_text() else {
            self.toast(
                ToastKind::Info,
                "El portapapeles está vacío o no contiene texto",
            );
            return;
        };
        if text.is_empty() {
            self.toast(ToastKind::Info, "El portapapeles está vacío");
            return;
        }
        let chars: Vec<char> = self.tabs[idx].sql.chars().collect();
        let (start, end) = editor_char_range(ctx, tab_id, chars.len());
        let mut new_sql = String::with_capacity(self.tabs[idx].sql.len() + text.len());
        new_sql.extend(chars[..start].iter());
        new_sql.push_str(&text);
        new_sql.extend(chars[end..].iter());
        let cursor = start + text.chars().count();
        let tab = &mut self.tabs[idx];
        tab.sql = new_sql;
        tab.last_sql = tab.sql.clone();
        tab.completion = None;
        set_textedit_cursor(ctx, editor_id(tab_id), cursor);
        self.toast(ToastKind::Success, "Pegado desde el portapapeles");
        ctx.request_repaint();
    }

    fn execute_tab(&mut self, tab_id: u64, use_selection: bool, ctx: &Context) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let mut sql = self.tabs[idx].sql.clone();
        if use_selection && let Some(selected) = editor::selected_text(ctx, editor_id(tab_id), &sql)
        {
            sql = selected;
        }
        if sql.trim().is_empty() {
            self.toast(ToastKind::Info, "Escribe una consulta para ejecutar");
            return;
        }
        self.run_tab_sql(tab_id, sql, ctx);
    }

    fn run_tab_sql(&mut self, tab_id: u64, sql: String, ctx: &Context) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        if self.tabs[idx].running {
            return;
        }
        let profile_id = self.tabs[idx].profile_id.clone();
        let database = self.tabs[idx].database.clone();
        let schema = self.tabs[idx].schema.clone();
        let Some(conn) = self
            .sessions
            .get(&profile_id)
            .and_then(|session| session.conn.clone())
        else {
            self.toast(
                ToastKind::Error,
                "La conexión no está activa; conéctate primero",
            );
            return;
        };
        if sql.trim().is_empty() {
            self.toast(ToastKind::Info, "Escribe una consulta para ejecutar");
            return;
        }
        let (tx, rx) = mpsc::channel(16);
        {
            let tab = &mut self.tabs[idx];
            tab.running = true;
            tab.rx = Some(rx);
            tab.started = Some(Instant::now());
            tab.result = Some(ResultState::default());
            tab.last_executed = sql.clone();
            tab.want_rows = INITIAL_PREFETCH;
            if tab.table.is_some() {
                tab.table_edits.clear();
                tab.table_edit = grid::GridEditState::default();
                tab.save_error = None;
            }
            if tab.table.is_none() && tab.definition.is_none() {
                tab.console.clear();
            }
        }
        let events_tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        let started = Instant::now();
        self.rt.spawn(async move {
            let result = conn
                .query_in_schema(database.as_deref(), schema.as_deref(), &sql, tx)
                .await;
            let elapsed_ms = started.elapsed().as_millis() as u64;
            let _ = events_tx.send(AppEvent::QueryFinished {
                tab_id,
                result: result.map_err(|err| err.message),
                elapsed_ms,
            });
            ctx2.request_repaint();
        });
    }

    fn save_table_edits(&mut self, tab_id: u64, ctx: &Context) {
        let Some(idx) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return;
        };
        if self.tabs[idx].table.is_none() {
            return;
        }
        if self.tabs[idx].running {
            self.toast(ToastKind::Info, "Espera a que termine la operación actual");
            return;
        }
        {
            let QueryTab {
                result,
                table_edit,
                table_edits,
                ..
            } = &mut self.tabs[idx];
            if let Some(result) = result.as_ref() {
                grid::commit_cell_edit(table_edit, table_edits, &result.rows);
            }
        }
        let mut error = None;
        let statements = {
            let QueryTab {
                table,
                result,
                table_edits,
                ..
            } = &self.tabs[idx];
            let Some(table) = table.as_ref() else {
                return;
            };
            let Some(result) = result.as_ref() else {
                return;
            };
            if result.error.is_some() || result.columns.is_empty() {
                error = Some("No hay datos de tabla disponibles para guardar".to_string());
                Vec::new()
            } else if table_edits.is_empty() {
                error = Some("No hay cambios pendientes".to_string());
                Vec::new()
            } else {
                match table::updates_from_edits(table, &result.columns, &result.rows, table_edits) {
                    Ok(statements) => statements,
                    Err(message) => {
                        error = Some(message);
                        Vec::new()
                    }
                }
            }
        };
        if let Some(message) = error {
            if message == "No hay cambios pendientes" {
                self.toast(ToastKind::Info, message);
            } else {
                self.toast(ToastKind::Error, message);
            }
            return;
        }
        if statements.is_empty() {
            self.toast(ToastKind::Info, "No hay cambios pendientes");
            return;
        }
        let profile_id = self.tabs[idx].profile_id.clone();
        let database = self.tabs[idx].database.clone();
        let Some(conn) = self
            .sessions
            .get(&profile_id)
            .and_then(|session| session.conn.clone())
        else {
            self.toast(
                ToastKind::Error,
                "La conexión no está activa; conéctate primero",
            );
            return;
        };
        {
            let tab = &mut self.tabs[idx];
            tab.running = true;
            tab.started = Some(Instant::now());
            tab.save_error = None;
        }
        let events_tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        let started = Instant::now();
        self.rt.spawn(async move {
            let mut affected = 0u64;
            let mut failure = None;
            for sql in statements {
                let (tx, mut rx) = mpsc::channel(64);
                let outcome = conn.query_in(database.as_deref(), &sql, tx).await;
                while rx.try_recv().is_ok() {}
                match outcome {
                    Ok(summary) => {
                        if let Some(count) = summary.rows_affected {
                            affected = affected.saturating_add(count);
                        }
                    }
                    Err(err) => {
                        failure = Some(format!("{sql}\n{}", err.message));
                        break;
                    }
                }
            }
            let elapsed_ms = started.elapsed().as_millis() as u64;
            let result = match failure {
                Some(message) => Err(message),
                None => Ok(QuerySummary {
                    rows_affected: Some(affected),
                    message: None,
                }),
            };
            let _ = events_tx.send(AppEvent::TableSaved {
                tab_id,
                result,
                elapsed_ms,
            });
            ctx2.request_repaint();
        });
    }

    fn refresh_tab_results(&mut self, tab_id: u64, ctx: &Context) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        if tab.running {
            self.toast(ToastKind::Info, "La consulta todavía está en curso");
            return;
        }
        if tab.table.is_none() && tab.definition.is_some() {
            self.reload_definition(tab_id, ctx);
            return;
        }
        if tab.table.is_some()
            && (!tab.table_edits.is_empty() || tab.table_edit.editing.is_some())
        {
            self.toast(
                ToastKind::Info,
                "Guarda o descarta los cambios pendientes antes de refrescar",
            );
            return;
        }
        let sql = if let Some(table) = &tab.table {
            table.select_sql.clone()
        } else if !tab.last_executed.trim().is_empty() {
            tab.last_executed.clone()
        } else {
            tab.sql.clone()
        };
        if sql.trim().is_empty() {
            self.toast(ToastKind::Info, "No hay consulta que refrescar");
            return;
        }
        self.run_tab_sql(tab_id, sql, ctx);
    }

    fn cancel_tab(&mut self, tab_id: u64) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        let profile_id = tab.profile_id.clone();
        let Some(conn) = self
            .sessions
            .get(&profile_id)
            .and_then(|session| session.conn.clone())
        else {
            return;
        };
        let Some(handle) = conn.cancel_handle() else {
            self.toast(
                ToastKind::Info,
                "Este motor no permite cancelar la consulta en curso",
            );
            return;
        };
        self.rt.spawn(async move { handle.cancel().await });
    }

    /// Inserta la sugerencia elegida y coloca el cursor tras el texto insertado.
    fn apply_completion(&mut self, tab_id: u64, item_idx: usize, ctx: &Context) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let Some(comp) = self.tabs[idx].completion.clone() else {
            return;
        };
        let Some(item) = comp.items.get(item_idx).cloned() else {
            self.tabs[idx].completion = None;
            return;
        };
        let tab = &mut self.tabs[idx];
        let chars: Vec<char> = tab.sql.chars().collect();
        let start = comp.start.min(chars.len());
        let end = comp.end.min(chars.len());
        let mut new_sql = String::with_capacity(tab.sql.len() + item.insert.len());
        new_sql.extend(chars[..start].iter());
        new_sql.push_str(&item.insert);
        new_sql.extend(chars[end..].iter());
        let cursor_char = start + item.insert.chars().count();
        tab.sql = new_sql;
        tab.completion = None;
        tab.last_sql = tab.sql.clone();
        set_textedit_cursor(ctx, editor_id(tab_id), cursor_char);
    }

    /// Navegación por teclado del autocompletado. Devuelve `true` si consumió la tecla.
    fn handle_completion_keys(&mut self, ctx: &Context) -> bool {
        let Some(idx) = self
            .active_tab
            .and_then(|id| self.tabs.iter().position(|t| t.id == id))
        else {
            return false;
        };
        if self.tabs[idx].completion.is_none() {
            return false;
        }
        let up = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp));
        let down = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
        let escape = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let enter = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let tab_key = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab));

        if up {
            if let Some(comp) = self.tabs[idx].completion.as_mut() {
                comp.selected = comp.selected.saturating_sub(1);
            }
        } else if down {
            if let Some(comp) = self.tabs[idx].completion.as_mut() {
                let len = comp.items.len().max(1);
                comp.selected = (comp.selected + 1).min(len - 1);
            }
        } else if escape {
            self.tabs[idx].completion = None;
        } else if enter || tab_key {
            let selected = self.tabs[idx]
                .completion
                .as_ref()
                .map(|c| c.selected)
                .unwrap_or(0);
            self.apply_completion(self.tabs[idx].id, selected, ctx);
            return true;
        }
        ctx.request_repaint();
        false
    }

    /// Deshace o rehace el último cambio en el editor.
    fn editor_undo_redo(&mut self, ctx: &Context, tab_id: u64, redo: bool) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let id = editor_id(tab_id);
        let Some(mut state) = TextEditState::load(ctx, id) else {
            return;
        };
        let cursor_range = state
            .cursor
            .char_range()
            .unwrap_or(CCursorRange::one(CCursor::new(
                self.tabs[idx].sql.chars().count(),
            )));
        let current = (cursor_range, self.tabs[idx].sql.clone());
        let mut undoer = state.undoer();
        let applied = if redo {
            undoer
                .redo(&current)
                .map(|(range, text)| (*range, text.clone()))
        } else {
            undoer
                .undo(&current)
                .map(|(range, text)| (*range, text.clone()))
        };
        state.set_undoer(undoer);
        if let Some((range, text)) = applied {
            self.tabs[idx].sql = text.clone();
            self.tabs[idx].last_sql = text;
            self.tabs[idx].completion = None;
            state.cursor.set_char_range(Some(range));
            state.store(ctx, id);
        }
        ctx.request_repaint();
    }

    /// Selecciona todo el texto del editor.
    fn open_table_tab(&mut self, profile_id: String, node: ObjectNode, ctx: &Context) {
        let Some(profile) = self.store.profile(&profile_id).cloned() else {
            self.toast(ToastKind::Error, "El perfil ya no existe");
            return;
        };
        let is_data_object = matches!(node.kind, ObjectKind::Table | ObjectKind::View);
        if !profile.kind.is_sql() || !is_data_object {
            let database = database_from_node_path(profile.kind, &node.path);
            if let Some(preview) = &node.preview {
                self.create_tab_with_database(
                    profile_id,
                    node.name,
                    preview.clone(),
                    true,
                    database,
                    ctx,
                );
            }
            return;
        }
        let connected = self
            .sessions
            .get(&profile_id)
            .is_some_and(|session| session.conn.is_some());
        if !connected {
            self.toast(
                ToastKind::Error,
                "Conéctate a la conexión para abrir la tabla",
            );
            return;
        }
        let qualifier = qualifier_from_table_path(profile.kind, &node.path);
        let database = database_from_node_path(profile.kind, &node.path);
        if let Some(tab) = self.tabs.iter().find(|tab| {
            tab.profile_id == profile_id
                && tab
                    .table
                    .as_ref()
                    .is_some_and(|table| table.path == node.path)
        }) {
            self.active_tab = Some(tab.id);
            return;
        }
        let table_ref = table::qualified_table_ref(profile.kind, &qualifier, &node.name);
        let select_sql = node
            .preview
            .clone()
            .unwrap_or_else(|| format!("SELECT * FROM {table_ref}"));
        let read_only = node.kind == ObjectKind::View;
        let table = TableTab::new(
            node.path.clone(),
            node.name.clone(),
            qualifier,
            profile.kind,
            database.clone(),
            read_only,
            select_sql.clone(),
        );
        let tab_id = self.next_tab;
        self.next_tab += 1;
        self.tabs.push(QueryTab {
            id: tab_id,
            profile_id,
            database,
            schema: None,
            file_path: None,
            title: node.name.clone(),
            sql: select_sql,
            running: false,
            rx: None,
            result: None,
            started: None,
            last_executed: String::new(),
            completion: None,
            last_sql: String::new(),
            diagnostics: Vec::new(),
            lint_sql: String::new(),
            want_rows: INITIAL_PREFETCH,
            table: Some(table),
            definition: Some(DefinitionPane {
                node: node.clone(),
                text: None,
                loading: true,
                error: None,
            }),
            show_definition: true,
            table_edits: HashMap::new(),
            table_edit: grid::GridEditState::default(),
            save_error: None,
            console: Vec::new(),
        });
        self.active_tab = Some(tab_id);
        self.execute_tab(tab_id, false, ctx);
        self.spawn_definition_load(tab_id, node, ctx);
    }

    fn editor_select_all(&mut self, ctx: &Context, tab_id: u64) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let id = editor_id(tab_id);
        let len = self.tabs[idx].sql.chars().count();
        if let Some(mut state) = TextEditState::load(ctx, id) {
            state
                .cursor
                .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(len))));
            state.store(ctx, id);
        }
        ctx.memory_mut(|m| m.request_focus(id));
        ctx.request_repaint();
    }

    fn close_tab(&mut self, tab_id: u64) {
        let running = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .is_some_and(|t| t.running);
        if running {
            self.cancel_tab(tab_id);
        }
        let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        self.tabs.remove(idx);
        if self.active_tab == Some(tab_id) {
            self.active_tab = self
                .tabs
                .get(idx)
                .or_else(|| self.tabs.get(idx.wrapping_sub(1)))
                .map(|t| t.id);
        }
    }

    /// Cierra todas las pestañas salvo la indicada.
    fn close_other_tabs(&mut self, keep_id: u64) {
        let running: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| t.id != keep_id && t.running)
            .map(|t| t.id)
            .collect();
        for id in running {
            self.cancel_tab(id);
        }
        self.tabs.retain(|t| t.id == keep_id);
        self.active_tab = Some(keep_id);
    }

    /// Duplica una pestaña (mismo SQL y conexión).
    fn duplicate_tab(&mut self, tab_id: u64) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        let (profile_id, sql, title, database, schema) = (
            tab.profile_id.clone(),
            tab.sql.clone(),
            tab.title.clone(),
            tab.database.clone(),
            tab.schema.clone(),
        );
        let new_id = self.next_tab;
        self.next_tab += 1;
        let title = format!("{title} (copia)");
        self.tabs.push(QueryTab {
            id: new_id,
            profile_id,
            database,
            schema,
            file_path: None,
            title,
            sql,
            running: false,
            rx: None,
            result: None,
            started: None,
            last_executed: String::new(),
            completion: None,
            last_sql: String::new(),
            diagnostics: Vec::new(),
            lint_sql: String::new(),
            want_rows: INITIAL_PREFETCH,
            table: None,
            definition: None,
            show_definition: true,
            table_edits: HashMap::new(),
            table_edit: grid::GridEditState::default(),
            save_error: None,
            console: Vec::new(),
        });
        self.active_tab = Some(new_id);
    }

    fn export_active(&mut self, json: bool) {
        let Some(tab) = self
            .active_tab
            .and_then(|id| self.tabs.iter().find(|t| t.id == id))
        else {
            return;
        };
        let Some(result) = &tab.result else {
            return;
        };
        if result.columns.is_empty() {
            return;
        }
        let contents = if json {
            export::to_json(&result.columns, &result.rows)
        } else {
            export::to_csv(&result.columns, &result.rows)
        };
        let dialog = if json {
            rfd::FileDialog::new()
                .add_filter("JSON", &["json"])
                .set_file_name("resultado.json")
        } else {
            rfd::FileDialog::new()
                .add_filter("CSV", &["csv"])
                .set_file_name("resultado.csv")
        };
        let Some(path) = dialog.save_file() else {
            return;
        };
        match std::fs::write(&path, contents) {
            Ok(()) => self.toast(
                ToastKind::Success,
                format!("Exportado a {}", path.display()),
            ),
            Err(err) => self.toast(ToastKind::Error, format!("No se pudo exportar: {err}")),
        }
    }

    fn open_file_dialog(&mut self, ctx: &Context) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "Consultas SQL y bases SQLite",
                &["sql", "db", "sqlite", "sqlite3", "db3"],
            )
            .add_filter("Consultas SQL", &["sql"])
            .add_filter("Bases SQLite", &["db", "sqlite", "sqlite3", "db3"])
            .pick_file()
        else {
            return;
        };
        self.open_file_path(path, ctx);
    }

    fn open_file_path(&mut self, path: PathBuf, ctx: &Context) {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match extension.as_str() {
            "sql" => self.open_sql_file(path, ctx),
            "db" | "sqlite" | "sqlite3" | "db3" => self.open_sqlite_file(path, ctx),
            _ => self.toast(
                ToastKind::Error,
                "Archivo no soportado: abre un .sql o una base SQLite (.db, .sqlite, .sqlite3, .db3)",
            ),
        }
    }

    fn open_sql_file(&mut self, path: PathBuf, _ctx: &Context) {
        let sql = match std::fs::read_to_string(&path) {
            Ok(sql) => sql,
            Err(err) => {
                self.toast(
                    ToastKind::Error,
                    format!("No se pudo leer {}: {err}", path.display()),
                );
                return;
            }
        };
        let profile_id = self
            .active_profile_id()
            .or_else(|| self.store.profiles().first().map(|profile| profile.id.clone()))
            .unwrap_or_default();
        let database = self
            .active_tab
            .and_then(|id| self.tabs.iter().find(|tab| tab.id == id))
            .and_then(|tab| tab.database.clone());
        let schema = self
            .active_tab
            .and_then(|id| self.tabs.iter().find(|tab| tab.id == id))
            .and_then(|tab| tab.schema.clone());
        let title = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Consulta.sql")
            .to_string();
        let tab_id = self.next_tab;
        self.next_tab += 1;
        self.tabs.push(QueryTab {
            id: tab_id,
            profile_id,
            database,
            schema,
            file_path: Some(path.clone()),
            title,
            sql,
            running: false,
            rx: None,
            result: None,
            started: None,
            last_executed: String::new(),
            completion: None,
            last_sql: String::new(),
            diagnostics: Vec::new(),
            lint_sql: String::new(),
            want_rows: INITIAL_PREFETCH,
            table: None,
            definition: None,
            show_definition: true,
            table_edits: HashMap::new(),
            table_edit: grid::GridEditState::default(),
            save_error: None,
            console: Vec::new(),
        });
        self.active_tab = Some(tab_id);
        self.toast(
            ToastKind::Success,
            format!("Consulta abierta: {}", path.display()),
        );
    }

    fn open_sqlite_file(&mut self, path: PathBuf, ctx: &Context) {
        let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !canonical.is_file() {
            self.toast(
                ToastKind::Error,
                format!("No se encontró el archivo {}", path.display()),
            );
            return;
        }
        let path_string = canonical.to_string_lossy().into_owned();
        let existing = self
            .store
            .profiles()
            .iter()
            .find(|profile| {
                profile.kind == DriverKind::Sqlite
                    && std::fs::canonicalize(Path::new(&profile.database))
                        .map(|stored| stored == canonical)
                        .unwrap_or_else(|_| profile.database == path_string)
            })
            .map(|profile| profile.id.clone());
        let profile_id = if let Some(id) = existing {
            id
        } else {
            let name = canonical
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("SQLite")
                .to_string();
            let mut config = ConnectionConfig::new(name, DriverKind::Sqlite);
            config.database = path_string;
            let id = config.id.clone();
            if let Err(err) = self.store.upsert_profile(config, false) {
                self.toast(ToastKind::Error, err.to_string());
                return;
            }
            id
        };
        self.connect_profile(&profile_id, ctx);
        self.toast(
            ToastKind::Success,
            format!("Abriendo SQLite: {}", path.display()),
        );
    }

    fn save_query_tab(&mut self, tab_id: u64, ctx: &Context, save_as: bool) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) else {
            return;
        };
        if tab.table.is_some() || tab.definition.is_some() {
            return;
        }
        let sql = tab.sql.clone();
        let current_path = tab.file_path.clone();
        let target = if !save_as && current_path.is_some() {
            current_path
        } else {
            let default_name = current_path
                .as_ref()
                .and_then(|path| path.file_name())
                .and_then(|name| name.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    let title = tab.title.trim();
                    if title.is_empty() {
                        "consulta.sql".to_string()
                    } else if title.to_ascii_lowercase().ends_with(".sql") {
                        title.to_string()
                    } else {
                        format!("{title}.sql")
                    }
                });
            let dialog = rfd::FileDialog::new()
                .add_filter("SQL", &["sql"])
                .set_file_name(default_name);
            match dialog.save_file() {
                Some(path) => Some(path),
                None => {
                    let _ = ctx;
                    return;
                }
            }
        };
        let Some(path) = target else {
            return;
        };
        match std::fs::write(&path, sql) {
            Ok(()) => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    tab.file_path = Some(path.clone());
                    if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                        tab.title = name.to_string();
                    }
                }
                self.toast(
                    ToastKind::Success,
                    format!("Consulta guardada en {}", path.display()),
                );
            }
            Err(err) => self.toast(
                ToastKind::Error,
                format!("No se pudo guardar la consulta: {err}"),
            ),
        }
    }

    fn save_dialog(&mut self, dialog: &mut ConnectionDialog, connect: bool, ctx: &Context) -> bool {
        match dialog.to_config() {
            Ok(config) => {
                let id = config.id.clone();
                match self.store.upsert_profile(config, dialog.save_password) {
                    Ok(()) => {
                        self.toast(ToastKind::Success, "Conexión guardada");
                        if connect {
                            self.connect_profile(&id, ctx);
                        }
                        true
                    }
                    Err(err) => {
                        dialog.error = Some(err.to_string());
                        false
                    }
                }
            }
            Err(message) => {
                dialog.error = Some(message);
                false
            }
        }
    }

    // ------------------------------------------------------------------
    // Interfaz
    // ------------------------------------------------------------------

    fn ui_topbar(&mut self, ui: &mut Ui, ctx: &Context) {
        let palette = self.palette;
        let theme_label = if self.dark {
            "Tema claro"
        } else {
            "Tema oscuro"
        };
        let has_tab = self.active_tab.is_some();
        let active_running = self.active_tab.is_some_and(|id| {
            self.tabs
                .iter()
                .find(|t| t.id == id)
                .is_some_and(|t| t.running)
        });
        let can_cancel = self.active_tab.is_some_and(|id| {
            self.tabs
                .iter()
                .any(|t| t.running && t.id == id)
        });
        let has_profile = self.active_profile_id().is_some();
        let has_results = self.active_tab.is_some_and(|id| {
            self.tabs
                .iter()
                .find(|t| t.id == id)
                .and_then(|t| t.result.as_ref())
                .is_some_and(|r| !r.columns.is_empty())
        });
        let can_save_query = self.active_tab.is_some_and(|id| {
            self.tabs
                .iter()
                .find(|t| t.id == id)
                .is_some_and(|t| t.table.is_none() && t.definition.is_none())
        });
        let mut command: Option<TopCommand> = None;

        egui::Panel::top("topbar")
            .frame(
                Frame::new()
                    .fill(palette.panel)
                    .inner_margin(Margin::symmetric(8, 4)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.add(
                        egui::Image::from_texture((self.icon.id(), egui::vec2(18.0, 18.0)))
                            .fit_to_exact_size(egui::vec2(18.0, 18.0)),
                    );
                    ui.add(
                        Label::new(
                            RichText::new("DbRuster")
                                .font(bold_font(14.0))
                                .color(palette.text),
                        )
                        .selectable(false),
                    );
                    ui.add_space(8.0);
                    menu_button_icon(ui, Icon::MenuFile, "Archivo", |ui| {
                        ui.set_min_width(220.0);
                        if ui.button("Nueva conexión…").clicked() {
                            command = Some(TopCommand::NewConnection);
                            ui.close();
                        }
                        if ui.button("Nueva consulta").clicked() {
                            command = Some(TopCommand::NewQuery);
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Abrir archivo (.sql / SQLite)…").clicked() {
                            command = Some(TopCommand::OpenFile);
                            ui.close();
                        }
                        if ui
                            .add_enabled(can_save_query, Button::new("Guardar consulta (Ctrl+S)"))
                            .clicked()
                        {
                            command = Some(TopCommand::SaveQuery);
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                can_save_query,
                                Button::new("Guardar consulta como… (Ctrl+Shift+S)"),
                            )
                            .clicked()
                        {
                            command = Some(TopCommand::SaveQueryAs);
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .add_enabled(has_tab, Button::new("Cerrar pestaña"))
                            .clicked()
                        {
                            command = Some(TopCommand::CloseTab);
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_tab, Button::new("Cerrar todas las pestañas"))
                            .clicked()
                        {
                            command = Some(TopCommand::CloseAll);
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Salir").clicked() {
                            command = Some(TopCommand::Quit);
                            ui.close();
                        }
                    });
                    menu_button_icon(ui, Icon::MenuEdit, "Editar", |ui| {
                        ui.set_min_width(210.0);
                        if ui
                            .add_enabled(has_tab, Button::new("Deshacer"))
                            .clicked()
                        {
                            command = Some(TopCommand::Undo);
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_tab, Button::new("Rehacer"))
                            .clicked()
                        {
                            command = Some(TopCommand::Redo);
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .add_enabled(has_tab, Button::new("Cortar"))
                            .clicked()
                        {
                            command = Some(TopCommand::Cut);
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_tab, Button::new("Copiar"))
                            .clicked()
                        {
                            command = Some(TopCommand::Copy);
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_tab, Button::new("Pegar"))
                            .clicked()
                        {
                            command = Some(TopCommand::Paste);
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_tab, Button::new("Seleccionar todo"))
                            .clicked()
                        {
                            command = Some(TopCommand::SelectAll);
                            ui.close();
                        }
                    });
                    menu_button_icon(ui, Icon::MenuView, "Ver", |ui| {
                        ui.set_min_width(180.0);
                        if ui.button(theme_label).clicked() {
                            command = Some(TopCommand::ToggleTheme);
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Atajos de teclado…").clicked() {
                            command = Some(TopCommand::Shortcuts);
                            ui.close();
                        }
                    });
                    menu_button_icon(ui, Icon::MenuNavigator, "Navegador", |ui| {
                        ui.set_min_width(220.0);
                        if ui.button("Nueva conexión…").clicked() {
                            command = Some(TopCommand::NewConnection);
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_profile, Button::new("Refrescar explorador"))
                            .clicked()
                        {
                            command = Some(TopCommand::RefreshExplorer);
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_profile, Button::new("Nueva tabla…"))
                            .clicked()
                        {
                            command = Some(TopCommand::NewTable);
                            ui.close();
                        }
                        if ui.button("Nueva consulta").clicked() {
                            command = Some(TopCommand::NewQuery);
                            ui.close();
                        }
                    });
                    menu_button_icon(ui, Icon::MenuSql, "SQL", |ui| {
                        ui.set_min_width(220.0);
                        if ui
                            .add_enabled(
                                has_tab && !active_running,
                                Button::new("Ejecutar (Ctrl+Enter)"),
                            )
                            .clicked()
                        {
                            command = Some(TopCommand::Execute);
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                has_tab && !active_running,
                                Button::new("Ejecutar selección (Ctrl+Shift+Enter)"),
                            )
                            .clicked()
                        {
                            command = Some(TopCommand::ExecuteSelection);
                            ui.close();
                        }
                        if ui
                            .add_enabled(can_cancel, Button::new("Cancelar consulta"))
                            .clicked()
                        {
                            command = Some(TopCommand::Cancel);
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .add_enabled(has_tab, Button::new("Copiar SQL"))
                            .clicked()
                        {
                            command = Some(TopCommand::CopySql);
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_tab, Button::new("Refrescar resultados (F5)"))
                            .clicked()
                        {
                            command = Some(TopCommand::RefreshResults);
                            ui.close();
                        }
                    });
                    menu_button_icon(ui, Icon::MenuResults, "Resultados", |ui| {
                        ui.set_min_width(220.0);
                        if ui
                            .add_enabled(has_results, Button::new("Copiar todo"))
                            .clicked()
                        {
                            command = Some(TopCommand::CopyResults);
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_results, Button::new("Copiar con cabeceras"))
                            .clicked()
                        {
                            command = Some(TopCommand::CopyResultsHeaders);
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .add_enabled(has_results, Button::new("Exportar CSV…"))
                            .clicked()
                        {
                            command = Some(TopCommand::ExportCsv);
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_results, Button::new("Exportar JSON…"))
                            .clicked()
                        {
                            command = Some(TopCommand::ExportJson);
                            ui.close();
                        }
                    });
                    menu_button_icon(ui, Icon::MenuTools, "Herramientas", |ui| {
                        ui.set_min_width(220.0);
                        if ui
                            .add_enabled(has_profile, Button::new("Nueva tabla…"))
                            .clicked()
                        {
                            command = Some(TopCommand::NewTable);
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_profile, Button::new("Refrescar explorador"))
                            .clicked()
                        {
                            command = Some(TopCommand::RefreshExplorer);
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Atajos de teclado…").clicked() {
                            command = Some(TopCommand::Shortcuts);
                            ui.close();
                        }
                    });
                    menu_button_icon(ui, Icon::MenuHelp, "Ayuda", |ui| {
                        ui.set_min_width(180.0);
                        if ui.button("Atajos de teclado…").clicked() {
                            command = Some(TopCommand::Shortcuts);
                            ui.close();
                        }
                        if ui.button("Acerca de DbRuster").clicked() {
                            command = Some(TopCommand::About);
                            ui.close();
                        }
                    });
                });
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    if toolbar_button(ui, true, Icon::NewConnection, "Conexión", "Nueva conexión") {
                        command = Some(TopCommand::NewConnection);
                    }
                    if toolbar_button(ui, true, Icon::NewQuery, "Consulta", "Nueva pestaña de consulta (Ctrl+T)") {
                        command = Some(TopCommand::NewQuery);
                    }
                    ui.separator();
                    if toolbar_button(
                        ui,
                        has_tab && !active_running,
                        Icon::Execute,
                        "Ejecutar",
                        "Ejecutar consulta (Ctrl+Enter)",
                    ) {
                        command = Some(TopCommand::Execute);
                    }
                    if toolbar_button(
                        ui,
                        has_tab && !active_running,
                        Icon::ExecuteSelection,
                        "Selección",
                        "Ejecutar solo la selección (Ctrl+Shift+Enter)",
                    ) {
                        command = Some(TopCommand::ExecuteSelection);
                    }
                    if toolbar_button(
                        ui,
                        can_cancel,
                        Icon::Stop,
                        "Detener",
                        "Cancelar la consulta en curso",
                    ) {
                        command = Some(TopCommand::Cancel);
                    }
                    if toolbar_button(
                        ui,
                        has_tab,
                        Icon::Refresh,
                        "Refrescar",
                        "Refrescar resultados (F5)",
                    ) {
                        command = Some(TopCommand::RefreshResults);
                    }
                    ui.separator();
                    if toolbar_button(ui, has_results, Icon::Export, "CSV", "Exportar resultados a CSV") {
                        command = Some(TopCommand::ExportCsv);
                    }
                    if toolbar_button(ui, has_results, Icon::Export, "JSON", "Exportar resultados a JSON") {
                        command = Some(TopCommand::ExportJson);
                    }
                    if toolbar_button(
                        ui,
                        has_results,
                        Icon::Copy,
                        "Copiar",
                        "Copiar todos los resultados (Ctrl+Shift+C en el grid incluye cabeceras)",
                    ) {
                        command = Some(TopCommand::CopyResults);
                    }
                    ui.separator();
                    if toolbar_button(ui, true, Icon::Keyboard, "Atajos", "Ver atajos de teclado") {
                        command = Some(TopCommand::Shortcuts);
                    }
                    if toolbar_button(ui, true, Icon::Theme, "Tema", theme_label) {
                        command = Some(TopCommand::ToggleTheme);
                    }
                });
            });

        if let Some(command) = command {
            self.run_top_command(command, ctx);
        }
    }

    fn run_top_command(&mut self, command: TopCommand, ctx: &Context) {
        let tab_id = self.active_tab;
        match command {
            TopCommand::NewConnection => self.picker = true,
            TopCommand::NewQuery => self.new_query_tab(ctx),
            TopCommand::OpenFile => self.open_file_dialog(ctx),
            TopCommand::SaveQuery => {
                if let Some(id) = tab_id {
                    self.save_query_tab(id, ctx, false);
                }
            }
            TopCommand::SaveQueryAs => {
                if let Some(id) = tab_id {
                    self.save_query_tab(id, ctx, true);
                }
            }
            TopCommand::CloseTab => {
                if let Some(id) = tab_id {
                    self.close_tab(id);
                }
            }
            TopCommand::CloseAll => self.close_all_tabs(),
            TopCommand::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            TopCommand::Undo => {
                if let Some(id) = tab_id {
                    self.editor_undo_redo(ctx, id, false);
                }
            }
            TopCommand::Redo => {
                if let Some(id) = tab_id {
                    self.editor_undo_redo(ctx, id, true);
                }
            }
            TopCommand::Cut => {
                if let Some(id) = tab_id {
                    self.editor_clipboard_copy(ctx, id, true);
                }
            }
            TopCommand::Copy => {
                if let Some(id) = tab_id {
                    self.editor_clipboard_copy(ctx, id, false);
                }
            }
            TopCommand::Paste => {
                if let Some(id) = tab_id {
                    self.editor_paste(ctx, id);
                }
            }
            TopCommand::SelectAll => {
                if let Some(id) = tab_id {
                    self.editor_select_all(ctx, id);
                }
            }
            TopCommand::Execute => {
                if let Some(id) = tab_id {
                    self.execute_tab(id, false, ctx);
                }
            }
            TopCommand::ExecuteSelection => {
                if let Some(id) = tab_id {
                    self.execute_tab(id, true, ctx);
                }
            }
            TopCommand::Cancel => {
                if let Some(id) = tab_id {
                    self.cancel_tab(id);
                }
            }
            TopCommand::RefreshResults => {
                if let Some(id) = tab_id {
                    self.refresh_tab_results(id, ctx);
                }
            }
            TopCommand::RefreshExplorer => {
                if let Some(profile_id) = self.active_profile_id() {
                    self.refresh_explorer(profile_id, ctx);
                }
            }
            TopCommand::NewTable => {
                if let Some(profile_id) = self.active_profile_id() {
                    self.open_new_table(profile_id, String::new(), None);
                }
            }
            TopCommand::ExportCsv => self.export_active(false),
            TopCommand::ExportJson => self.export_active(true),
            TopCommand::CopyResults => self.copy_active_results(ctx, false),
            TopCommand::CopyResultsHeaders => self.copy_active_results(ctx, true),
            TopCommand::CopySql => {
                if let Some(id) = tab_id {
                    self.copy_tab_sql(ctx, id);
                }
            }
            TopCommand::Shortcuts => self.show_shortcuts = true,
            TopCommand::ToggleTheme => {
                self.dark = !self.dark;
                self.palette = if self.dark {
                    Palette::dark()
                } else {
                    Palette::light()
                };
                theme::apply(ctx, &self.palette);
            }
            TopCommand::About => {
                self.toast(
                    ToastKind::Info,
                    format!("DbRuster {} · gestor de bases de datos multi-motor", env!("CARGO_PKG_VERSION")),
                );
            }
        }
    }

    fn ui_status(&mut self, ui: &mut Ui, _ctx: &Context) {
        let palette = self.palette;
        let active_profile = self
            .active_tab
            .and_then(|id| self.tabs.iter().find(|t| t.id == id))
            .map(|t| t.profile_id.clone());
        let session_info = active_profile.as_ref().and_then(|profile_id| {
            self.sessions
                .get(profile_id)
                .and_then(|session| match &session.state {
                    ConnState::Connected => Some((
                        self.store
                            .profile(profile_id)
                            .map(|p| p.name.clone())
                            .unwrap_or_default(),
                        short_info(&session.info),
                    )),
                    _ => None,
                })
        });
        egui::Panel::bottom("status")
            .frame(
                Frame::new()
                    .fill(palette.panel)
                    .inner_margin(Margin::symmetric(12, 4)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (dot_rect, _) =
                        ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
                    let (color, text) = match &session_info {
                        Some((name, info)) => (palette.success, format!("{name} · {info}")),
                        None => (palette.muted, "Sin conexión activa".to_string()),
                    };
                    ui.painter().circle_filled(dot_rect.center(), 3.0, color);
                    ui.add(Label::new(RichText::new(text).small().color(palette.muted)));
                    ui.separator();
                    ui.add(
                        Label::new(
                            RichText::new("Listo").small().color(palette.muted),
                        )
                        .selectable(false),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(
                            Label::new(
                                RichText::new(format!("DbRuster {}", env!("CARGO_PKG_VERSION")))
                                    .small()
                                    .color(palette.muted),
                            )
                            .selectable(false),
                        );
                        ui.separator();
                        if ui
                            .add(
                                Button::new(
                                    RichText::new(format!(
                                        "Resultados ({})",
                                        self.terminal.len()
                                    ))
                                    .small()
                                    .color(if self.show_terminal {
                                        palette.accent
                                    } else {
                                        palette.muted
                                    }),
                                )
                                .frame(false),
                            )
                            .on_hover_text(
                                "Mostrar los resultados globales (Ctrl+J)",
                            )
                            .clicked()
                        {
                            self.show_terminal = !self.show_terminal;
                        }
                    });
                });
            });
    }

    fn ui_sidebar(&mut self, ui: &mut Ui, ctx: &Context) {
        let palette = self.palette;
        let profiles: Vec<ConnectionConfig> = self.store.profiles().to_vec();
        let mut actions: Vec<TreeAction> = Vec::new();
        let active_connected = self.active_profile_id().filter(|profile_id| {
            self.sessions
                .get(profile_id)
                .is_some_and(|session| matches!(session.state, ConnState::Connected))
        });

        egui::Panel::left("sidebar")
            .resizable(true)
            .default_size(300.0)
            .min_size(240.0)
            .max_size(400.0)
            .frame(
                Frame::new()
                    .fill(palette.panel)
                    .inner_margin(Margin::symmetric(10, 8)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let width = (ui.available_width() - 56.0).max(80.0);
                    ui.add_sized(
                        [width, 22.0],
                        Label::new(
                            RichText::new("Navegador de BD")
                                .font(FontId::new(11.0, FontFamily::Name("bold".into())))
                                .color(palette.muted),
                        )
                        .truncate()
                        .selectable(false),
                    );
                    if icon_button(ui, true, Icon::NewConnection, "Nueva conexión (Ctrl+N)") {
                        actions.push(TreeAction::NewProfile);
                    }
                    if icon_button(
                        ui,
                        active_connected.is_some(),
                        Icon::Refresh,
                        "Refrescar explorador (Ctrl+Shift+R)",
                    ) && let Some(profile_id) = &active_connected
                    {
                        actions.push(TreeAction::RefreshTree(profile_id.clone()));
                    }
                });
                ui.add_space(2.0);
                ui.separator();
                ui.add_space(4.0);

                ScrollArea::vertical()
                    .id_salt("sidebar_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if profiles.is_empty() {
                            Frame::new()
                                .fill(palette.surface)
                                .stroke(Stroke::new(1.0, palette.border))
                                .corner_radius(4)
                                .inner_margin(Margin::same(12))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.add(
                                        Label::new(
                                            RichText::new("Aún no tienes conexiones guardadas.")
                                                .small()
                                                .color(palette.muted),
                                        )
                                        .wrap(),
                                    );
                                    ui.add_space(8.0);
                                    if ui
                                        .add_sized(
                                            [ui.available_width(), 28.0],
                                            Button::new(
                                                RichText::new("Nueva conexión")
                                                    .color(FerroApp::on_accent(&palette)),
                                            )
                                            .fill(palette.accent)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(3),
                                        )
                                        .clicked()
                                    {
                                        actions.push(TreeAction::NewProfile);
                                    }
                                });
                        }

                        for profile in &profiles {
                            let session = self.sessions.get(&profile.id);
                            let state = session
                                .map(|s| s.state.clone())
                                .unwrap_or(ConnState::Disconnected);
                            let is_active =
                                self.active_session.as_deref() == Some(profile.id.as_str());
                            let border = if is_active {
                                palette.border_strong
                            } else {
                                palette.border
                            };
                            let address = if profile.kind.is_file_based() {
                                profile.database.clone()
                            } else {
                                format!("{}@{}:{}", profile.user, profile.host, profile.port)
                            };
                            Frame::new()
                                .fill(palette.surface)
                                .stroke(Stroke::new(1.0, border))
                                .corner_radius(4)
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let (dot_rect, _) = ui.allocate_exact_size(
                                            egui::vec2(8.0, 16.0),
                                            Sense::hover(),
                                        );
                                        let dot_color = match &state {
                                            ConnState::Connected => palette.success,
                                            ConnState::Connecting => palette.warning,
                                            ConnState::Error(_) => palette.danger,
                                            ConnState::Disconnected => palette.muted,
                                        };
                                        ui.painter().circle_filled(dot_rect.center(), 3.0, dot_color);
                                        logos::show(ui, profile.kind, 20.0, &palette);

                                        let name_width = (ui.available_width() - 60.0).max(40.0);
                                        let name_response = ui.add_sized(
                                            [name_width, 20.0],
                                            Label::new(
                                                RichText::new(&profile.name)
                                                    .strong()
                                                    .color(palette.text),
                                            )
                                            .truncate()
                                            .sense(Sense::click()),
                                        );
                                        if name_response.clicked() {
                                            actions.push(TreeAction::SelectSession(
                                                profile.id.clone(),
                                            ));
                                        }
                                        name_response.on_hover_text(format!(
                                            "{} · {}",
                                            profile.kind.label(),
                                            address
                                        ));

                                        if icon_button(ui, true, Icon::Edit, "Editar conexión") {
                                            actions.push(TreeAction::Edit(profile.id.clone()));
                                        }
                                        if icon_button(ui, true, Icon::Delete, "Eliminar conexión")
                                        {
                                            actions.push(TreeAction::Delete(profile.id.clone()));
                                        }
                                    });

                                    if !address.is_empty() {
                                        ui.add(
                                            Label::new(
                                                RichText::new(address)
                                                    .small()
                                                    .color(palette.muted),
                                            )
                                            .truncate()
                                            .selectable(false),
                                        );
                                    }

                                    if let ConnState::Error(message) = &state {
                                        Frame::new()
                                            .fill(palette.danger.gamma_multiply(0.12))
                                            .corner_radius(3)
                                            .inner_margin(Margin::same(6))
                                            .show(ui, |ui| {
                                                ui.add(
                                                    Label::new(
                                                        RichText::new(message)
                                                            .small()
                                                            .color(palette.danger),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                    }

                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        match state {
                                            ConnState::Connected => {
                                                if ui
                                                    .add(
                                                        Button::new(
                                                            RichText::new("Desconectar").small(),
                                                        )
                                                        .corner_radius(3),
                                                    )
                                                    .clicked()
                                                {
                                                    actions.push(TreeAction::Disconnect(
                                                        profile.id.clone(),
                                                    ));
                                                }
                                                if ui
                                                    .add(
                                                        Button::new((
                                                            icon_atom(Icon::NewQuery),
                                                            RichText::new("Consulta").small(),
                                                        ))
                                                        .corner_radius(3),
                                                    )
                                                    .clicked()
                                                {
                                                    actions.push(TreeAction::NewTab(
                                                        profile.id.clone(),
                                                    ));
                                                }
                                            }
                                            ConnState::Connecting => {
                                                ui.spinner();
                                                ui.add(
                                                    Label::new(
                                                        RichText::new("Conectando…")
                                                            .small()
                                                            .color(palette.muted),
                                                    ),
                                                );
                                            }
                                            _ => {
                                                if ui
                                                    .add(
                                                        Button::new(
                                                            RichText::new("Conectar")
                                                                .small()
                                                                .color(palette.text),
                                                        )
                                                        .fill(palette.accent_soft)
                                                        .stroke(Stroke::new(1.0, palette.accent))
                                                        .corner_radius(3),
                                                    )
                                                    .clicked()
                                                {
                                                    actions.push(TreeAction::Connect(
                                                        profile.id.clone(),
                                                    ));
                                                }
                                            }
                                        }
                                    });

                                    if self.confirm_delete.as_deref() == Some(profile.id.as_str()) {
                                        ui.separator();
                                        ui.horizontal_wrapped(|ui| {
                                            ui.add(
                                                Label::new(
                                                    RichText::new("¿Eliminar este perfil?")
                                                        .small()
                                                        .color(palette.text),
                                                ),
                                            );
                                            if ui.button(RichText::new("Sí").small()).clicked() {
                                                actions.push(TreeAction::ConfirmDelete(
                                                    profile.id.clone(),
                                                ));
                                            }
                                            if ui.button(RichText::new("No").small()).clicked() {
                                                actions.push(TreeAction::CancelDelete);
                                            }
                                        });
                                    }

                                    if is_active && matches!(state, ConnState::Connected) {
                                        ui.separator();
                                        ui.add_sized(
                                            [ui.available_width(), 24.0],
                                            TextEdit::singleline(&mut self.tree_filter)
                                                .id(tree_filter_id())
                                                .hint_text("Filtrar objetos…")
                                                .desired_width(f32::INFINITY)
                                                .font(FontId::new(
                                                    12.0,
                                                    FontFamily::Proportional,
                                                )),
                                        );
                                        ui.add_space(2.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            if profile.kind.is_sql()
                                                && ui
                                                    .add(
                                                        Button::new((
                                                            icon_atom(Icon::Table),
                                                            RichText::new("Tabla").small(),
                                                        ))
                                                        .corner_radius(3),
                                                    )
                                                    .on_hover_text("Crear tabla (diseñador)")
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .clicked()
                                            {
                                                actions.push(TreeAction::NewTable {
                                                    profile_id: profile.id.clone(),
                                                    qualifier: String::new(),
                                                    database: None,
                                                });
                                            }
                                            if ui
                                                .add(
                                                    Button::new((
                                                        icon_atom(Icon::Refresh),
                                                        RichText::new("Refrescar").small(),
                                                    ))
                                                    .corner_radius(3),
                                                )
                                                .on_hover_text(
                                                    "Refrescar explorador (Ctrl+Shift+R / Ctrl+F5)",
                                                )
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .clicked()
                                            {
                                                actions.push(TreeAction::RefreshTree(
                                                    profile.id.clone(),
                                                ));
                                            }
                                        });
                                        ui.add_space(2.0);
                                        let filter = self.tree_filter.trim().to_string();
                                        let (tree, root_loaded, tree_error) = self
                                            .sessions
                                            .get(&profile.id)
                                            .map(|s| {
                                                (
                                                    s.tree.clone(),
                                                    s.root_loaded,
                                                    s.tree_error.clone(),
                                                )
                                            })
                                            .unwrap_or_default();
                                        if let Some(err) = tree_error {
                                            ui.add(
                                                Label::new(
                                                    RichText::new(err)
                                                        .small()
                                                        .color(palette.danger),
                                                )
                                                .wrap(),
                                            );
                                        } else if !root_loaded {
                                            ui.horizontal(|ui| {
                                                ui.spinner();
                                                ui.add(
                                                    Label::new(
                                                        RichText::new("Cargando objetos…")
                                                            .small()
                                                            .color(palette.muted),
                                                    ),
                                                );
                                            });
                                        } else {
                                            let filtered = filter_tree(&tree, &filter);
                                            if filtered.is_empty() {
                                                ui.add(
                                                    Label::new(
                                                        RichText::new(if filter.is_empty() {
                                                            "Sin objetos"
                                                        } else {
                                                            "Sin coincidencias"
                                                        })
                                                        .small()
                                                        .color(palette.muted),
                                                    ),
                                                );
                                            } else {
                                                let mut budget = TREE_RENDER_BUDGET;
                                                draw_tree(
                                                    ui,
                                                    &filtered,
                                                    0,
                                                    &palette,
                                                    &profile.id,
                                                    profile.kind,
                                                    &mut actions,
                                                    &mut budget,
                                                );
                                            }
                                        }
                                    }
                                });
                            ui.add_space(6.0);
                        }
                    });
            });

        // Aplicar acciones
        for action in actions {
            match action {
                TreeAction::Connect(id) => self.connect_profile(&id, ctx),
                TreeAction::Disconnect(id) => self.disconnect_profile(&id),
                TreeAction::Edit(id) => {
                    if let Some(profile) = self.store.profile(&id) {
                        self.dialog = Some(ConnectionDialog::from_profile(profile));
                    }
                }
                TreeAction::Delete(id) => self.confirm_delete = Some(id),
                TreeAction::ConfirmDelete(id) => {
                    if self.sessions.contains_key(&id) {
                        self.disconnect_profile(&id);
                    }
                    if let Err(err) = self.store.remove_profile(&id) {
                        self.toast(ToastKind::Error, err.to_string());
                    } else {
                        self.toast(ToastKind::Success, "Perfil eliminado");
                    }
                    if self.active_session.as_deref() == Some(id.as_str()) {
                        self.active_session = None;
                    }
                    if self.confirm_delete.as_deref() == Some(id.as_str()) {
                        self.confirm_delete = None;
                    }
                }
                TreeAction::CancelDelete => self.confirm_delete = None,
                TreeAction::SelectSession(id) => {
                    if self.sessions.contains_key(&id) {
                        self.active_session = Some(id);
                    }
                }
                TreeAction::NewTab(id) => {
                    self.active_session = Some(id.clone());
                    self.query_counter += 1;
                    let title = format!("Consulta {}", self.query_counter);
                    self.create_tab(id, title, String::new(), false, ctx);
                }
                TreeAction::NewTable {
                    profile_id,
                    qualifier,
                    database,
                } => self.open_new_table(profile_id, qualifier, database),
                TreeAction::NewProfile => self.picker = true,
                TreeAction::RefreshTree(profile_id) => self.refresh_explorer(profile_id, ctx),
                TreeAction::ToggleNode { profile_id, node } => {
                    self.toggle_node(&profile_id, node, ctx)
                }
                TreeAction::AlterTable { profile_id, node } => {
                    self.open_alter_table(profile_id, node, ctx)
                }
                TreeAction::OpenPreview {
                    profile_id,
                    title,
                    sql,
                    database,
                } => {
                    self.create_tab_with_database(profile_id, title, sql, true, database, ctx);
                }
                TreeAction::OpenTable { profile_id, node } => {
                    self.open_table_tab(profile_id, node, ctx);
                }
                TreeAction::OpenDefinition { profile_id, node } => {
                    self.open_definition_tab(profile_id, node, ctx);
                }
                TreeAction::BindQueryContext {
                    profile_id,
                    database,
                    schema,
                } => {
                    let Some(tab_id) = self.active_tab else {
                        self.toast(
                            ToastKind::Info,
                            "Abre una consulta SQL para vincularla a este contexto",
                        );
                        continue;
                    };
                    let is_query = self.tabs.iter().find(|tab| tab.id == tab_id).is_some_and(
                        |tab| tab.table.is_none() && tab.definition.is_none(),
                    );
                    if !is_query {
                        self.toast(
                            ToastKind::Info,
                            "La pestaña activa no es una consulta SQL",
                        );
                        continue;
                    }
                    if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                        tab.profile_id = profile_id.clone();
                        tab.database = database.clone();
                        tab.schema = schema.clone();
                    }
                    self.request_schemas(profile_id, database.clone(), ctx);
                    let mut context = Vec::new();
                    if let Some(database) = database {
                        context.push(database);
                    }
                    if let Some(schema) = schema {
                        context.push(schema);
                    }
                    let label = if context.is_empty() {
                        "la conexión actual".to_string()
                    } else {
                        context.join(" · ")
                    };
                    self.toast(
                        ToastKind::Success,
                        format!("Consulta vinculada a {label}"),
                    );
                }
                TreeAction::NewQueryInContext {
                    profile_id,
                    database,
                    schema,
                } => {
                    self.query_counter += 1;
                    let title = format!("Consulta {}", self.query_counter);
                    self.create_tab_with_context(
                        profile_id.clone(),
                        title,
                        String::new(),
                        false,
                        database.clone(),
                        schema,
                        ctx,
                    );
                    self.request_schemas(profile_id, database, ctx);
                }
            }
        }
    }

    fn ui_central(&mut self, ui: &mut Ui, ctx: &Context) {
        let palette = self.palette;
        let mut actions = CentralActions::default();

        egui::CentralPanel::no_frame()
            .frame(Frame::new().fill(palette.bg).inner_margin(Margin::same(10)))
            .show(ui, |ui| {
                // Barra de pestañas
                let mut switch_to: Option<u64> = None;
                let mut close_tab: Option<u64> = None;
                let mut close_others: Option<u64> = None;
                let mut duplicate: Option<u64> = None;
                let mut new_tab = false;
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            Button::new(RichText::new("+").size(16.0).color(palette.muted))
                                .frame(false),
                        )
                        .on_hover_text("Nueva consulta (Ctrl+T)")
                        .clicked()
                    {
                        new_tab = true;
                    }
                    ui.menu_button(
                        RichText::new("⋯").size(15.0).color(palette.muted),
                        |ui| {
                            ui.set_min_width(220.0);
                            let has_active = self.active_tab.is_some();
                            if ui
                                .add_enabled(
                                    has_active,
                                    Button::new("Ejecutar (Ctrl+Enter)"),
                                )
                                .clicked()
                            {
                                actions.run_full = true;
                                ui.close();
                            }
                            if ui
                                .add_enabled(
                                    has_active,
                                    Button::new("Ejecutar selección (Ctrl+Shift+Enter)"),
                                )
                                .clicked()
                            {
                                actions.run_selection = true;
                                ui.close();
                            }
                            if has_active && ui.button("Cancelar consulta").clicked() {
                                actions.cancel = true;
                                ui.close();
                            }
                            ui.separator();
                            if ui
                                .add_enabled(has_active, Button::new("Refrescar datos (F5)"))
                                .clicked()
                            {
                                actions.refresh_results = true;
                                ui.close();
                            }
                            if ui
                                .button("Refrescar explorador (Ctrl+Shift+R)")
                                .clicked()
                            {
                                actions.refresh_explorer = true;
                                ui.close();
                            }
                            if let Some(profile_id) = self.active_profile_id() {
                                let is_sql = self
                                    .store
                                    .profile(&profile_id)
                                    .is_some_and(|p| p.kind.is_sql());
                                if ui
                                    .add_enabled(is_sql, Button::new("Nueva tabla…"))
                                    .clicked()
                                {
                                    actions.new_table_profile = Some(profile_id);
                                    ui.close();
                                }
                            }
                            ui.separator();
                            if ui
                                .add_enabled(has_active, Button::new("Copiar SQL"))
                                .clicked()
                            {
                                actions.copy_sql = true;
                                ui.close();
                            }
                            if ui
                                .add_enabled(has_active, Button::new("Pegar en el editor"))
                                .clicked()
                            {
                                actions.editor_paste = true;
                                ui.close();
                            }
                            if ui
                                .add_enabled(has_active, Button::new("Duplicar pestaña"))
                                .clicked()
                            {
                                actions.duplicate_tab = true;
                                ui.close();
                            }
                            if has_active && ui.button("Cerrar pestaña (Ctrl+W)").clicked() {
                                actions.close_tab = true;
                                ui.close();
                            }
                            if has_active && ui.button("Cerrar las demás").clicked() {
                                actions.close_others = true;
                                ui.close();
                            }
                            if !self.tabs.is_empty() && ui.button("Cerrar todas").clicked() {
                                actions.close_all = true;
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("Exportar CSV").clicked() {
                                actions.export_csv = true;
                                ui.close();
                            }
                            if ui.button("Exportar JSON").clicked() {
                                actions.export_json = true;
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("Atajos de teclado…").clicked() {
                                actions.open_shortcuts = true;
                                ui.close();
                            }
                        },
                    )
                    .response
                    .on_hover_text("Opciones de pestaña");
                    ScrollArea::horizontal()
                        .id_salt("tabbar_scroll")
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for tab in &self.tabs {
                                    let active = self.active_tab == Some(tab.id);
                                    let fill = if active {
                                        palette.surface
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    let stroke = if active {
                                        Stroke::new(1.0, palette.border)
                                    } else {
                                        Stroke::NONE
                                    };
                                    let tab_is_sql = self
                                        .store
                                        .profile(&tab.profile_id)
                                        .is_some_and(|p| p.kind.is_sql());
                                    let tab_frame = Frame::new()
                                        .fill(fill)
                                        .stroke(stroke)
                                        .corner_radius(CornerRadius {
                                            nw: 4,
                                            ne: 4,
                                            sw: 0,
                                            se: 0,
                                        })
                                        .inner_margin(Margin::symmetric(10, 5))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                if tab.running {
                                                    ui.spinner();
                                                }
                                                let label = ui.add(
                                                    Label::new(RichText::new(&tab.title).color(
                                                        if active {
                                                            palette.text
                                                        } else {
                                                            palette.muted
                                                        },
                                                    ))
                                                    .sense(Sense::click()),
                                                );
                                                if label.clicked() {
                                                    switch_to = Some(tab.id);
                                                }
                                                if ui
                                                    .add(
                                                        Button::new(
                                                            RichText::new("×")
                                                                .small()
                                                                .color(palette.muted),
                                                        )
                                                        .frame(false),
                                                    )
                                                    .on_hover_text("Cerrar pestaña (Ctrl+W)")
                                                    .clicked()
                                                {
                                                    close_tab = Some(tab.id);
                                                }
                                            });
                                        });
                                    if active {
                                        let rect = tab_frame.response.rect;
                                        ui.painter().line_segment(
                                            [
                                                egui::pos2(rect.left() + 8.0, rect.bottom() - 1.0),
                                                egui::pos2(rect.right() - 8.0, rect.bottom() - 1.0),
                                            ],
                                            Stroke::new(2.0, palette.accent),
                                        );
                                    }
                                    tab_frame.response.context_menu(|ui| {
                                        ui.set_min_width(200.0);
                                        if ui.button("Refrescar datos (F5)").clicked() {
                                            actions.refresh_tab = Some(tab.id);
                                            ui.close();
                                        }
                                        if ui.button("Copiar SQL").clicked() {
                                            actions.copy_sql_tab = Some(tab.id);
                                            ui.close();
                                        }
                                        if tab_is_sql && ui.button("Nueva tabla…").clicked() {
                                            actions.new_table_profile =
                                                Some(tab.profile_id.clone());
                                            ui.close();
                                        }
                                        ui.separator();
                                        if ui.button("Duplicar pestaña").clicked() {
                                            duplicate = Some(tab.id);
                                            ui.close();
                                        }
                                        if ui.button("Cerrar pestaña").clicked() {
                                            close_tab = Some(tab.id);
                                            ui.close();
                                        }
                                        if ui.button("Cerrar las demás").clicked() {
                                            close_others = Some(tab.id);
                                            ui.close();
                                        }
                                        if ui.button("Cerrar todas").clicked() {
                                            actions.close_all = true;
                                            ui.close();
                                        }
                                    });
                                }
                            });
                        });
                });
                if let Some(id) = switch_to {
                    self.focus_tab(id);
                }
                if let Some(id) = close_tab {
                    self.close_tab(id);
                }
                if let Some(id) = close_others {
                    self.close_other_tabs(id);
                }
                if let Some(id) = duplicate {
                    self.duplicate_tab(id);
                }
                if new_tab {
                    actions.new_tab = true;
                }

                let Some(idx) = self
                    .active_tab
                    .and_then(|id| self.tabs.iter().position(|t| t.id == id))
                else {
                    welcome_ui(ui, &palette, &self.icon, &mut actions);
                    return;
                };

                let profile_id = self.tabs[idx].profile_id.clone();
                let profile = self.store.profile(&profile_id).cloned();
                let profile_name = profile
                    .as_ref()
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| {
                        if profile_id.is_empty() {
                            "Sin conexión".to_string()
                        } else {
                            "(perfil eliminado)".to_string()
                        }
                    });
                let kind = profile
                    .as_ref()
                    .map(|p| p.kind)
                    .unwrap_or(DriverKind::Sqlite);
                let server_info = self
                    .sessions
                    .get(&profile_id)
                    .and_then(|s| s.conn.as_ref().map(|_| s.info.clone()));
                let schema = self
                    .sessions
                    .get(&profile_id)
                    .map(|s| schema_from_tree(&s.tree))
                    .unwrap_or_default();
                let databases = self
                    .sessions
                    .get(&profile_id)
                    .map(|s| s.databases.clone())
                    .unwrap_or_default();
                let schema_key = self.tabs[idx].database.clone().unwrap_or_default();
                let schemas = self
                    .sessions
                    .get(&profile_id)
                    .and_then(|session| session.schemas.get(&schema_key))
                    .cloned()
                    .unwrap_or_default();
                let profiles = self.store.profiles().to_vec();

                if self.tabs[idx].table.is_some() {
                    self.ui_table_tab(ui, ctx, idx);
                } else if self.tabs[idx].definition.is_some() {
                    self.ui_definition_tab(ui, ctx, idx);
                } else {
                // Editor
                let mut diag_jump: Option<(usize, usize)> = None;
                let editor_out = ui
                    .allocate_ui_with_layout(
                        ui.available_size(),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            let tab = &mut self.tabs[idx];
                        ui.horizontal(|ui| {
                            let exec_text = if tab.running {
                                "Ejecutando…"
                            } else {
                                "Ejecutar"
                            };
                            let exec_button =
                                Button::new(RichText::new(format!("▶ {exec_text}")).color(if tab.running {
                                    palette.muted
                                } else {
                                    palette.text
                                }))
                                .fill(if tab.running {
                                    palette.surface
                                } else {
                                    palette.accent_soft
                                })
                                .stroke(Stroke::new(
                                    1.0,
                                    if tab.running {
                                        palette.border
                                    } else {
                                        palette.accent
                                    },
                                ))
                                .corner_radius(3);
                            if ui
                                .add_enabled(!tab.running, exec_button)
                                .on_hover_text("Ctrl+Enter")
                                .clicked()
                            {
                                actions.run_full = true;
                            }
                            if tab.running
                                && ui
                                    .add(
                                        Button::new(
                                            RichText::new("■ Cancelar").color(palette.danger),
                                        )
                                        .stroke(Stroke::new(1.0, palette.danger))
                                        .corner_radius(3),
                                    )
                                    .clicked()
                            {
                                actions.cancel = true;
                            }
                            ui.separator();
                            if ui
                                .add(
                                    Button::new(RichText::new("Copiar").small())
                                        .frame(false),
                                )
                                .on_hover_text("Copiar selección o todo el editor (Ctrl+C)")
                                .clicked()
                            {
                                actions.editor_copy = true;
                            }
                            if ui
                                .add(
                                    Button::new(RichText::new("Cortar").small())
                                        .frame(false),
                                )
                                .on_hover_text("Cortar selección (Ctrl+X)")
                                .clicked()
                            {
                                actions.editor_cut = true;
                            }
                            if ui
                                .add(
                                    Button::new(RichText::new("Pegar").small())
                                        .frame(false),
                                )
                                .on_hover_text("Pegar desde el portapapeles (Ctrl+V)")
                                .clicked()
                            {
                                actions.editor_paste = true;
                            }
                            ui.separator();
                            if ui
                                .add(
                                    Button::new(RichText::new("⟳").small().color(palette.muted))
                                        .frame(false),
                                )
                                .on_hover_text("Refrescar datos (F5)")
                                .clicked()
                            {
                                actions.refresh_results = true;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let kind_color = palette.driver_color(kind);
                                let (dot_rect, _) =
                                    ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
                                let dot_color = if server_info.is_some() {
                                    palette.success
                                } else {
                                    palette.muted
                                };
                                ui.painter()
                                    .circle_filled(dot_rect.center(), 3.0, dot_color);
                                let chip = Frame::new()
                                    .fill(kind_color.gamma_multiply(if palette.dark {
                                        0.20
                                    } else {
                                        0.12
                                    }))
                                    .corner_radius(3)
                                    .inner_margin(Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            logos::show(ui, kind, 15.0, &palette);
                                            ui.add(Label::new(
                                                RichText::new(profile_name.clone())
                                                    .small()
                                                    .color(palette.text),
                                            ));
                                        });
                                    });
                                match &server_info {
                                    Some(info) => {
                                        chip.response.on_hover_text(short_info(info));
                                    }
                                    None => {
                                        chip.response
                                            .on_hover_text("Sin conexión activa para este perfil");
                                    }
                                }
                                let default_db = profile
                                    .as_ref()
                                    .map(|p| p.database.trim().to_string())
                                    .unwrap_or_default();
                                let db_label = tab.database.clone().unwrap_or_else(|| {
                                    if default_db.is_empty() {
                                        "actual".to_string()
                                    } else {
                                        default_db.clone()
                                    }
                                });
                                let schema_label = tab
                                    .schema
                                    .clone()
                                    .unwrap_or_else(|| "actual".to_string());
                                ui.menu_button(
                                    RichText::new(format!(
                                        "Contexto: {profile_name} · {db_label} · {schema_label} ▾"
                                    ))
                                    .small()
                                    .color(palette.text),
                                    |ui| {
                                        ui.set_min_width(260.0);
                                        ui.add(
                                            Label::new(
                                                RichText::new("Conexión")
                                                    .small()
                                                    .color(palette.muted),
                                            )
                                            .selectable(false),
                                        );
                                        for connection in &profiles {
                                            let selected = connection.id == tab.profile_id;
                                            if ui
                                                .selectable_label(selected, &connection.name)
                                                .clicked()
                                            {
                                                tab.profile_id = connection.id.clone();
                                                tab.database = None;
                                                tab.schema = None;
                                                actions.schemas_request = Some((
                                                    connection.id.clone(),
                                                    None,
                                                ));
                                                ui.close();
                                            }
                                        }
                                        ui.separator();
                                        ui.add(
                                            Label::new(
                                                RichText::new("Base de datos")
                                                    .small()
                                                    .color(palette.muted),
                                            )
                                            .selectable(false),
                                        );
                                        if ui
                                            .selectable_label(
                                                tab.database.is_none(),
                                                "Base por defecto del perfil",
                                            )
                                            .clicked()
                                        {
                                            tab.database = None;
                                            tab.schema = None;
                                            actions.schemas_request = Some((
                                                tab.profile_id.clone(),
                                                None,
                                            ));
                                            ui.close();
                                        }
                                        for database in &databases {
                                            let selected = tab.database.as_deref()
                                                == Some(database.as_str());
                                            if ui
                                                .selectable_label(selected, database)
                                                .clicked()
                                            {
                                                tab.database = Some(database.clone());
                                                tab.schema = None;
                                                actions.schemas_request = Some((
                                                    tab.profile_id.clone(),
                                                    Some(database.clone()),
                                                ));
                                                ui.close();
                                            }
                                        }
                                        ui.separator();
                                        ui.add(
                                            Label::new(
                                                RichText::new("Esquema")
                                                    .small()
                                                    .color(palette.muted),
                                            )
                                            .selectable(false),
                                        );
                                        if ui
                                            .selectable_label(
                                                tab.schema.is_none(),
                                                "Esquema actual / por defecto",
                                            )
                                            .clicked()
                                        {
                                            tab.schema = None;
                                            ui.close();
                                        }
                                        for schema_name in &schemas {
                                            let selected = tab.schema.as_deref()
                                                == Some(schema_name.as_str());
                                            if ui
                                                .selectable_label(selected, schema_name)
                                                .clicked()
                                            {
                                                tab.schema = Some(schema_name.clone());
                                                ui.close();
                                            }
                                        }
                                        if schemas.is_empty() {
                                            ui.add(
                                                Label::new(
                                                    RichText::new(
                                                        "Sin esquemas cargados para esta base",
                                                    )
                                                    .small()
                                                    .color(palette.muted),
                                                )
                                                .selectable(false),
                                            );
                                        }
                                    },
                                )
                                .response
                                .on_hover_text(
                                    "Elegir conexión, base de datos y esquema activos para esta consulta",
                                );
                            });
                        });
                        ui.add_space(6.0);
                        let id = editor_id(tab.id);
                        if tab.lint_sql != tab.sql {
                            tab.lint_sql = tab.sql.clone();
                            tab.diagnostics = diagnostics::validate(kind, &tab.sql);
                        }
                        let out = editor::show(
                            ui,
                            id,
                            &mut tab.sql,
                            kind,
                            &palette,
                            &tab.diagnostics,
                        );
                        if !tab.diagnostics.is_empty() {
                            ui.add_space(4.0);
                            let errors = tab
                                .diagnostics
                                .iter()
                                .filter(|d| d.severity == Severity::Error)
                                .count();
                            Frame::new()
                                .fill(palette.danger.gamma_multiply(if palette.dark {
                                    0.12
                                } else {
                                    0.07
                                }))
                                .stroke(Stroke::new(
                                    1.0,
                                    palette.danger.gamma_multiply(0.45),
                                ))
                                .corner_radius(3)
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.add(
                                            Label::new(
                                                RichText::new(format!(
                                                    "● {errors} error{} de sintaxis",
                                                    if errors == 1 { "" } else { "es" }
                                                ))
                                                .font(bold_font(11.0))
                                                .color(palette.danger),
                                            )
                                            .selectable(false),
                                        );
                                        for (i, diag) in tab.diagnostics.iter().take(2).enumerate()
                                        {
                                            if i > 0 {
                                                ui.add(
                                                    Label::new(
                                                        RichText::new("·")
                                                            .small()
                                                            .color(palette.muted),
                                                    )
                                                    .selectable(false),
                                                );
                                            }
                                            let text = format!(
                                                "L{}:{} {}",
                                                diag.line, diag.column, diag.message
                                            );
                                            if ui
                                                .add(
                                                    Button::new(
                                                        RichText::new(text)
                                                            .small()
                                                            .color(palette.danger),
                                                    )
                                                    .frame(false),
                                                )
                                                .on_hover_text("Clic para seleccionar el error")
                                                .clicked()
                                            {
                                                diag_jump = Some((diag.start, diag.end));
                                            }
                                        }
                                        if tab.diagnostics.len() > 2 {
                                            ui.add(
                                                Label::new(
                                                    RichText::new(format!(
                                                        "+{} más",
                                                        tab.diagnostics.len() - 2
                                                    ))
                                                    .small()
                                                    .color(palette.muted),
                                                )
                                                .selectable(false),
                                            );
                                        }
                                    });
                                });
                        }
                        out
                    })
                    .inner;
                if let Some((start, end)) = diag_jump {
                    set_textedit_range(ctx, editor_id(self.tabs[idx].id), start, end);
                }

                // Recalcular el autocompletado si el texto cambió.
                let mut accept_idx: Option<usize> = None;
                {
                    let tab = &mut self.tabs[idx];
                    let text_changed = tab.sql != tab.last_sql;
                    if text_changed {
                        tab.last_sql = tab.sql.clone();
                        if editor_out.focused {
                            tab.completion = editor_out.cursor_char.and_then(|cursor| {
                                complete::compute(&tab.sql, cursor, &schema, kind)
                            });
                        } else {
                            tab.completion = None;
                        }
                    } else if !editor_out.focused {
                        tab.completion = None;
                    }
                    if let Some(comp) = tab.completion.as_mut()
                        && let Some(cursor_rect) = editor_out.cursor_rect
                    {
                        let anchor = cursor_rect.left_bottom() + egui::vec2(0.0, 4.0);
                        accept_idx = completion_popup(ctx, anchor, comp, &palette);
                    }
                }
                if let Some(accepted) = accept_idx {
                    let tab_id = self.tabs[idx].id;
                    self.apply_completion(tab_id, accepted, ctx);
                }

                }
            });

        // Aplicar acciones de la zona central
        if actions.new_connection {
            self.picker = true;
        }
        if actions.new_tab {
            self.new_query_tab(ctx);
        }
        if actions.close_all {
            self.close_all_tabs();
        } else {
            if actions.close_tab
                && let Some(tab_id) = self.active_tab
            {
                self.close_tab(tab_id);
            }
            if actions.close_others
                && let Some(tab_id) = self.active_tab
            {
                self.close_other_tabs(tab_id);
            }
        }
        if actions.duplicate_tab
            && let Some(tab_id) = self.active_tab
        {
            self.duplicate_tab(tab_id);
        }
        if let Some(tab_id) = self.active_tab {
            if actions.run_full {
                self.execute_tab(tab_id, false, ctx);
            } else if actions.run_selection {
                self.execute_tab(tab_id, true, ctx);
            }
            if actions.cancel {
                self.cancel_tab(tab_id);
            }
        }
        if let Some(tab_id) = actions.refresh_tab {
            self.refresh_tab_results(tab_id, ctx);
        } else if actions.refresh_results
            && let Some(tab_id) = self.active_tab
        {
            self.refresh_tab_results(tab_id, ctx);
        }
        if actions.refresh_explorer
            && let Some(profile_id) = self.active_profile_id()
        {
            self.refresh_explorer(profile_id, ctx);
        }
        if let Some(profile_id) = actions.new_table_profile {
            self.open_new_table(profile_id, String::new(), None);
        } else if actions.new_table
            && let Some(profile_id) = self.active_profile_id()
        {
            self.open_new_table(profile_id, String::new(), None);
        }
        if let Some(tab_id) = actions.copy_sql_tab {
            self.copy_tab_sql(ctx, tab_id);
        } else if actions.copy_sql
            && let Some(tab_id) = self.active_tab
        {
            self.copy_tab_sql(ctx, tab_id);
        }
        if let Some(tab_id) = self.active_tab {
            if actions.editor_copy {
                self.editor_clipboard_copy(ctx, tab_id, false);
            }
            if actions.editor_cut {
                self.editor_clipboard_copy(ctx, tab_id, true);
            }
            if actions.editor_paste {
                self.editor_paste(ctx, tab_id);
            }
        }
        if actions.copy_results {
            self.copy_active_results(ctx, false);
        }
        if actions.copy_results_headers {
            self.copy_active_results(ctx, true);
        }
        if let Some((profile_id, database)) = actions.schemas_request {
            self.request_schemas(profile_id, database, ctx);
        }
        if let Some(message) = actions.toast {
            self.toast(ToastKind::Success, message);
        }
        if actions.open_shortcuts {
            self.show_shortcuts = true;
        }
        if actions.export_csv {
            self.export_active(false);
        }
        if actions.export_json {
            self.export_active(true);
        }
    }

    fn ui_definition_tab(&mut self, ui: &mut Ui, ctx: &Context, idx: usize) {
        let palette = self.palette;
        let tab_id = self.tabs[idx].id;
        let Some((kind, name, loading)) = self.tabs[idx].definition.as_ref().map(|definition| {
            (
                definition.node.kind,
                definition.node.name.clone(),
                definition.loading,
            )
        }) else {
            return;
        };
        let mut refresh = false;
        egui::Panel::top(Id::unique(("definition_tab_toolbar", tab_id)))
            .resizable(false)
            .frame(Frame::new().fill(palette.bg).inner_margin(Margin::symmetric(0, 2)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let kind_color = palette.object_color(kind);
                    Frame::new()
                        .fill(kind_color.gamma_multiply(if palette.dark { 0.20 } else { 0.14 }))
                        .corner_radius(3)
                        .inner_margin(Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(kind.label().to_uppercase())
                                        .font(FontId::new(9.5, FontFamily::Monospace))
                                        .color(kind_color),
                                )
                                .selectable(false),
                            );
                        });
                    ui.add(
                        Label::new(
                            RichText::new(&name)
                                .font(bold_font(13.5))
                                .color(palette.text),
                        )
                        .selectable(false),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                Button::new((
                                    icon_atom(Icon::Refresh),
                                    RichText::new("Refrescar").small(),
                                ))
                                .corner_radius(3),
                            )
                            .on_hover_text("Recargar la definición (F5)")
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            refresh = true;
                        }
                        if loading {
                            ui.spinner();
                        }
                    });
                });
                ui.add_space(2.0);
                ui.add(
                    Label::new(
                        RichText::new("Definición del objeto · sin editor ni ejecución de consultas")
                            .small()
                            .color(palette.muted),
                    )
                    .selectable(false),
                );
            });
        if refresh {
            self.reload_definition(tab_id, ctx);
        }
        let toast = {
            let QueryTab { definition, .. } = &mut self.tabs[idx];
            match definition.as_mut() {
                Some(definition) => {
                    definition_ui(ui, &palette, definition, &format!("def_tab_{tab_id}"))
                }
                None => None,
            }
        };
        if let Some(message) = toast {
            self.toast(ToastKind::Success, message);
        }
    }

    fn ui_table_tab(&mut self, ui: &mut Ui, ctx: &Context, idx: usize) {
        let palette = self.palette;
        let tab_id = self.tabs[idx].id;
        let profile_id = self.tabs[idx].profile_id.clone();
        let Some(table) = self.tabs[idx].table.clone() else {
            return;
        };
        let read_only = table.read_only;
        let mut action: Option<TableUiAction> = None;
        let mut toast: Option<String> = None;
        let mut request_more = false;

        let running = self.tabs[idx].running;
        let show_definition = self.tabs[idx].show_definition;
        let has_pending = !self.tabs[idx].table_edits.is_empty()
            || self.tabs[idx].table_edit.editing.is_some();
        let save_error = self.tabs[idx].save_error.clone();
        let on_accent = Self::on_accent(&palette);
        let selected_row = self.tabs[idx].result.as_ref().and_then(|result| {
            if result.error.is_some() || result.columns.is_empty() {
                return None;
            }
            let (row, _, _, _) = result.selected.bounds()?;
            (row < result.rows.len()).then_some(row)
        });
        let has_columns = self
            .tabs
            .get(idx)
            .and_then(|tab| tab.result.as_ref())
            .is_some_and(|result| result.error.is_none() && !result.columns.is_empty());

        egui::Panel::top(Id::unique(("table_tab_toolbar", tab_id)))
            .resizable(false)
            .frame(Frame::new().fill(palette.bg).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let badge_kind = if read_only {
                        ObjectKind::View
                    } else {
                        ObjectKind::Table
                    };
                    let kind_color = palette.object_color(badge_kind);
                    Frame::new()
                        .fill(kind_color.gamma_multiply(if palette.dark { 0.20 } else { 0.14 }))
                        .corner_radius(3)
                        .inner_margin(Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(if read_only { "VISTA" } else { "TABLA" })
                                        .font(FontId::new(9.5, FontFamily::Monospace))
                                        .color(kind_color),
                                )
                                .selectable(false),
                            );
                        });
                    ui.add(
                        Label::new(
                            RichText::new(table.display_name())
                                .font(bold_font(13.5))
                                .color(palette.text),
                        )
                        .selectable(false),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if running {
                            ui.spinner();
                            ui.add(
                                Label::new(
                                    RichText::new(if has_pending {
                                        "Guardando…"
                                    } else {
                                        "Cargando…"
                                    })
                                    .small()
                                    .color(palette.muted),
                                )
                                .selectable(false),
                            );
                        } else if has_pending {
                            let count = self.tabs[idx].table_edits.len();
                            let summary = if count == 0 {
                                "Editando celda…".to_string()
                            } else {
                                format!(
                                    "{} cambio{} sin guardar",
                                    count,
                                    if count == 1 { "" } else { "s" }
                                )
                            };
                            ui.add(
                                Label::new(RichText::new(summary).small().color(palette.accent))
                                    .selectable(false),
                            );
                        } else if let Some(result) = self.tabs[idx].result.as_ref()
                            && result.error.is_none()
                            && !result.columns.is_empty()
                        {
                            let mut summary = format!(
                                "{} fila{}",
                                result.rows.len(),
                                if result.rows.len() == 1 { "" } else { "s" }
                            );
                            if result.truncated {
                                summary.push_str(&format!(
                                    " · truncado a {MAX_RESULT_ROWS} filas"
                                ));
                            }
                            ui.add(
                                Label::new(RichText::new(summary).small().color(palette.muted))
                                    .selectable(false),
                            );
                        }
                    });
                });
                ui.add_space(3.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if read_only {
                        if table_toolbar_button(
                            ui,
                            !running,
                            Icon::Refresh,
                            "Refrescar",
                            "Recargar los datos de la vista (F5)",
                        ) {
                            action = Some(TableUiAction::Refresh);
                        }
                        if table_text_button(
                            ui,
                            true,
                            if show_definition {
                                "Ocultar definición"
                            } else {
                                "Mostrar definición"
                            },
                            "Mostrar u ocultar la definición SQL de la vista",
                        ) {
                            action = Some(TableUiAction::ToggleDefinition);
                        }
                        ui.separator();
                        ui.add(
                            Label::new(
                                RichText::new("Vista de solo lectura")
                                    .small()
                                    .color(palette.muted),
                            )
                            .selectable(false),
                        );
                    } else {
                    let save_enabled = !running && has_pending;
                    let save_response = ui
                        .add_enabled(
                            save_enabled,
                            Button::new(RichText::new("Guardar (Ctrl+S)").small().color(on_accent))
                                .fill(if save_enabled { palette.accent } else { palette.surface })
                                .stroke(Stroke::new(
                                    1.0,
                                    if save_enabled { palette.accent } else { palette.border },
                                ))
                                .corner_radius(3),
                        )
                        .on_hover_text("Guardar los cambios de celda pendientes (Ctrl+S)");
                    let save_response = if save_enabled {
                        save_response.on_hover_cursor(egui::CursorIcon::PointingHand)
                    } else {
                        save_response
                    };
                    if save_response.clicked() {
                        action = Some(TableUiAction::Save);
                    }
                    if table_text_button(
                        ui,
                        !running && has_pending,
                        "Descartar",
                        "Descartar los cambios pendientes",
                    ) {
                        action = Some(TableUiAction::Discard);
                    }
                    ui.separator();
                    if table_toolbar_button(
                        ui,
                        !running && !has_pending,
                        Icon::Refresh,
                        "Refrescar",
                        "Recargar los datos de la tabla (F5)",
                    ) {
                        action = Some(TableUiAction::Refresh);
                    }
                    ui.separator();
                    if table_text_button(
                        ui,
                        !running && !has_pending && has_columns,
                        "＋ Nueva fila",
                        "Crear una fila nueva en esta tabla",
                    ) {
                        action = Some(TableUiAction::NewRow);
                    }
                    if table_text_button(
                        ui,
                        !running && !has_pending && selected_row.is_some(),
                        "Editar fila",
                        "Editar la fila seleccionada en el grid",
                    ) && let Some(row) = selected_row
                    {
                        action = Some(TableUiAction::EditRow(row));
                    }
                    if table_text_button(
                        ui,
                        !running && !has_pending && selected_row.is_some(),
                        "Eliminar fila",
                        "Eliminar la fila seleccionada en el grid",
                    ) && let Some(row) = selected_row
                    {
                        action = Some(TableUiAction::DeleteRow(row));
                    }
                    ui.separator();
                    if table_text_button(
                        ui,
                        !running && !has_pending,
                        "＋ Nueva columna",
                        "Añadir una columna a la tabla",
                    ) {
                        action = Some(TableUiAction::NewColumn);
                    }
                    if table_text_button(
                        ui,
                        !running && !has_pending,
                        "Editar tabla",
                        "Cambiar columnas y tipos de la tabla",
                    ) {
                        action = Some(TableUiAction::AlterTable);
                    }
                    ui.separator();
                    if table_text_button(
                        ui,
                        true,
                        if show_definition {
                            "Ocultar definición"
                        } else {
                            "Mostrar definición"
                        },
                        "Mostrar u ocultar la definición SQL de la tabla",
                    ) {
                        action = Some(TableUiAction::ToggleDefinition);
                    }
                    }
                });
                if let Some(error) = &save_error {
                    ui.add_space(2.0);
                    ui.add(
                        Label::new(
                            RichText::new(format!("Error al guardar: {error}"))
                                .small()
                                .color(palette.danger),
                        )
                        .wrap(),
                    );
                }
                ui.add_space(2.0);
            });

        let definition_toast = if show_definition {
            let QueryTab { definition, .. } = &mut self.tabs[idx];
            if let Some(definition) = definition.as_mut() {
                let mut copy_toast = None;
                egui::Panel::bottom(Id::unique(("table_definition_panel", tab_id)))
                    .resizable(true)
                    .default_size(170.0)
                    .min_size(44.0)
                    .max_size(340.0)
                    .frame(Frame::new().fill(palette.bg).inner_margin(Margin::symmetric(0, 4)))
                    .show(ui, |ui| {
                        copy_toast = definition_ui(
                            ui,
                            &palette,
                            definition,
                            &format!("table_def_{tab_id}"),
                        );
                    });
                copy_toast
            } else {
                None
            }
        } else {
            None
        };
        if let Some(message) = definition_toast {
            self.toast(ToastKind::Success, message);
        }
        let body_height = ui.available_height().max(120.0);
        let has_pending_rows = self.tabs[idx].has_pending_rows();
        let QueryTab {
            result,
            table_edit,
            table_edits,
            rx,
            want_rows,
            ..
        } = &mut self.tabs[idx];
        Frame::new()
            .fill(palette.surface)
            .stroke(Stroke::new(1.0, palette.border))
            .corner_radius(4)
            .inner_margin(Margin::same(0))
            .show(ui, |ui| {
                ui.set_min_size(egui::vec2(ui.available_width(), body_height));
                match result {
                    None => {
                        if running {
                            ui.centered_and_justified(|ui| {
                                ui.spinner();
                            });
                        } else {
                            ui.centered_and_justified(|ui| {
                                ui.label(
                                    RichText::new("Cargando datos de la tabla…")
                                        .color(palette.muted),
                                );
                            });
                        }
                    }
                    Some(result) => {
                        if let Some(error) = &result.error {
                            ScrollArea::vertical()
                                .id_salt(("table_error_scroll", tab_id))
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    Frame::new()
                                        .fill(palette.danger.gamma_multiply(0.10))
                                        .corner_radius(3)
                                        .inner_margin(Margin::same(10))
                                        .show(ui, |ui| {
                                            ui.add(
                                                Label::new(
                                                    RichText::new("Error al acceder a la tabla")
                                                        .font(bold_font(12.5))
                                                        .color(palette.danger),
                                                )
                                                .selectable(false),
                                            );
                                            ui.add_space(2.0);
                                            ui.add(
                                                Label::new(
                                                    RichText::new(error)
                                                        .font(FontId::new(
                                                            12.5,
                                                            FontFamily::Monospace,
                                                        ))
                                                        .color(palette.danger),
                                                )
                                                .wrap(),
                                            );
                                        });
                                });
                        } else if !result.columns.is_empty() {
                            let out = grid::show_editable(
                                ui,
                                &format!("table_grid_{}", tab_id),
                                &result.columns,
                                &result.rows,
                                &palette,
                                &mut result.selected,
                                has_pending_rows,
                                grid::GridEditContext {
                                    state: table_edit,
                                    edits: table_edits,
                                    enabled: !running && !read_only,
                                },
                            );
                            if let Some(message) = out.toast {
                                toast = Some(message);
                            }
                            if out.needs_more {
                                request_more = true;
                            }
                        } else if running {
                            ui.centered_and_justified(|ui| {
                                ui.spinner();
                            });
                        } else {
                            ui.centered_and_justified(|ui| {
                                ui.label(
                                    RichText::new("La tabla no devolvió datos")
                                        .color(palette.muted),
                                );
                            });
                        }
                    }
                }
            });
        if request_more
            && rx.is_some()
            && !result.as_ref().is_some_and(|r| r.truncated)
        {
            *want_rows = (*want_rows + PREFETCH_STEP).min(MAX_RESULT_ROWS);
            ctx.request_repaint();
        }

        if let Some(message) = toast {
            self.toast(ToastKind::Success, message);
        }
        match action {
            Some(TableUiAction::Refresh) => {
                self.refresh_tab_results(tab_id, ctx);
                self.reload_definition(tab_id, ctx);
            }
            Some(TableUiAction::NewRow) => {
                let data = self.tabs.iter().find(|tab| tab.id == tab_id).and_then(|tab| {
                    let table = tab.table.clone()?;
                    let columns = tab.result.as_ref()?.columns.clone();
                    (!columns.is_empty()).then_some((table, columns))
                });
                if let Some((table, columns)) = data {
                    self.row_editor = Some(RowEditor::insert(tab_id, table, columns));
                }
            }
            Some(TableUiAction::EditRow(row_idx)) => {
                let data = self.tabs.iter().find(|tab| tab.id == tab_id).and_then(|tab| {
                    let table = tab.table.clone()?;
                    let result = tab.result.as_ref()?;
                    let row = result.rows.get(row_idx)?.clone();
                    Some((table, result.columns.clone(), row))
                });
                if let Some((table, columns, row)) = data {
                    match RowEditor::update(tab_id, table, columns, &row) {
                        Ok(editor) => self.row_editor = Some(editor),
                        Err(message) => self.toast(ToastKind::Error, message),
                    }
                }
            }
            Some(TableUiAction::DeleteRow(row_idx)) => {
                let data = self.tabs.iter().find(|tab| tab.id == tab_id).and_then(|tab| {
                    let table = tab.table.clone()?;
                    let result = tab.result.as_ref()?;
                    let row = result.rows.get(row_idx)?.clone();
                    Some((table, result.columns.clone(), row))
                });
                if let Some((table, columns, row)) = data {
                    match table::delete_sql(&table, &columns, &row) {
                        Ok(sql) => {
                            self.pending_row_delete = Some(PendingRowDelete {
                                tab_id,
                                table_label: table.display_name(),
                                sql,
                            });
                        }
                        Err(message) => self.toast(ToastKind::Error, message),
                    }
                }
            }
            Some(TableUiAction::NewColumn) => {
                self.open_alter_table_for(
                    profile_id,
                    table.table_name.clone(),
                    table.path.clone(),
                    true,
                    ctx,
                );
            }
            Some(TableUiAction::AlterTable) => {
                self.open_alter_table_for(
                    profile_id,
                    table.table_name.clone(),
                    table.path.clone(),
                    false,
                    ctx,
                );
            }
            Some(TableUiAction::Save) => self.save_table_edits(tab_id, ctx),
            Some(TableUiAction::Discard) => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    tab.table_edits.clear();
                    tab.table_edit = grid::GridEditState::default();
                    tab.save_error = None;
                }
                self.toast(ToastKind::Info, "Cambios descartados");
            }
            Some(TableUiAction::ToggleDefinition) => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    tab.show_definition = !tab.show_definition;
                }
            }
            None => {}
        }
    }

    fn ui_row_editor(&mut self, ctx: &Context) {
        let Some(mut editor) = self.row_editor.take() else {
            return;
        };
        let palette = self.palette;
        match editor.show(ctx, &palette) {
            RowEditorAction::None => self.row_editor = Some(editor),
            RowEditorAction::Cancel => {}
            RowEditorAction::Execute { sql } => {
                let tab_id = editor.tab_id;
                let profile_id = self
                    .tabs
                    .iter()
                    .find(|tab| tab.id == tab_id)
                    .map(|tab| tab.profile_id.clone());
                let connected = self
                    .tabs
                    .iter()
                    .find(|tab| tab.id == tab_id)
                    .is_some_and(|tab| !tab.running)
                    && profile_id
                        .as_ref()
                        .and_then(|profile_id| self.sessions.get(profile_id))
                        .is_some_and(|session| session.conn.is_some());
                if !connected {
                    editor.error = Some(
                        "La conexión no está activa o la pestaña está ocupada".to_string(),
                    );
                    self.row_editor = Some(editor);
                } else {
                    self.run_tab_sql(tab_id, sql, ctx);
                }
            }
        }
    }

    fn ui_confirm_row_delete(&mut self, ctx: &Context) {
        let Some(pending) = self.pending_row_delete.as_ref() else {
            return;
        };
        let palette = self.palette;
        let table_label = pending.table_label.clone();
        let sql = pending.sql.clone();
        let mut confirm = false;
        let mut cancel = false;
        Window::new("Eliminar fila")
            .id(Id::unique("confirm_row_delete"))
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.add_space(2.0);
                ui.add(
                    Label::new(
                        RichText::new(format!(
                            "¿Eliminar la fila seleccionada de «{table_label}»?"
                        ))
                        .color(palette.text),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                Frame::new()
                    .fill(palette.editor_bg)
                    .stroke(Stroke::new(1.0, palette.border))
                    .corner_radius(3)
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.add(
                            Label::new(
                                RichText::new(&sql)
                                    .font(FontId::new(11.5, FontFamily::Monospace))
                                    .color(palette.muted),
                            )
                            .wrap(),
                        );
                    });
                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            Button::new(RichText::new("Eliminar").small().color(palette.danger))
                                .stroke(Stroke::new(1.0, palette.danger))
                                .corner_radius(3),
                        )
                        .clicked()
                    {
                        confirm = true;
                    }
                    if ui
                        .add(Button::new(RichText::new("Cancelar").small()).corner_radius(3))
                        .clicked()
                    {
                        cancel = true;
                    }
                });
            });
        if confirm {
            let Some(pending) = self.pending_row_delete.take() else {
                return;
            };
            let connected = self
                .tabs
                .iter()
                .find(|tab| tab.id == pending.tab_id)
                .is_some_and(|tab| !tab.running)
                && self
                    .tabs
                    .iter()
                    .find(|tab| tab.id == pending.tab_id)
                    .and_then(|tab| self.sessions.get(&tab.profile_id))
                    .is_some_and(|session| session.conn.is_some());
            if connected {
                self.run_tab_sql(pending.tab_id, pending.sql, ctx);
            } else {
                self.toast(
                    ToastKind::Error,
                    "La conexión no está activa o la pestaña está ocupada",
                );
            }
        } else if cancel {
            self.pending_row_delete = None;
        }
    }

    fn sync_global_result(&mut self, tab_id: u64) {
        let entry = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .and_then(terminal_entry_from_tab);
        if let Some(entry) = entry {
            if let Some(pos) = self
                .terminal
                .iter()
                .position(|existing| existing.tab_id == entry.tab_id)
            {
                self.terminal.remove(pos);
            }
            self.selected_result = Some(self.terminal.last().map(|entry| entry.tab_id).unwrap_or(tab_id));
            if self.terminal.len() > 500 {
                let excess = self.terminal.len() - 500;
                self.terminal.drain(..excess);
            }
        }
    }

    fn ui_terminal(&mut self, ui: &mut Ui, ctx: &Context) {
        if !self.show_terminal {
            return;
        }
        let palette = self.palette;
        let mut close = false;
        let mut clear = false;
        let mut jump: Option<u64> = None;
        let mut select_result: Option<u64> = None;
        let mut delete_result: Option<u64> = None;
        let mut copy_result = false;
        let mut export_csv = false;
        let mut export_json = false;
        let mut toast: Option<String> = None;
        let selected_id = self
            .selected_result
            .filter(|id| self.terminal.iter().any(|entry| entry.tab_id == *id))
            .or_else(|| {
                self.active_tab
                    .filter(|id| self.terminal.iter().any(|entry| entry.tab_id == *id))
            })
            .or_else(|| self.terminal.last().map(|entry| entry.tab_id));
        // Si el resultado se cargó después de finalizar el evento, sincronízalo.
        if let Some(id) = selected_id {
            let needs_sync = self.terminal.iter().any(|entry| {
                entry.tab_id == id
                    && entry.result.is_none()
                    && entry.error.is_none()
                    && self.tabs.iter().any(|tab| {
                        tab.id == id
                            && tab
                                .result
                                .as_ref()
                                .is_some_and(|result| {
                                    result.error.is_none() && !result.columns.is_empty()
                                })
                    })
            });
            if needs_sync {
                self.sync_global_result(id);
            }
        }

        let screen_height = ui.ctx().content_rect().height();
        let default_height = (screen_height * 0.36).clamp(220.0, 380.0);
        let max_height = (screen_height * 0.62).clamp(280.0, 760.0);
        egui::Panel::bottom("global_results")
            .resizable(true)
            .default_size(default_height)
            .min_size(200.0)
            .max_size(max_height)
            .frame(Frame::new().fill(palette.bg).inner_margin(Margin::symmetric(10, 4)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        Label::new(
                            RichText::new("Resultados globales")
                                .font(bold_font(11.5))
                                .color(palette.text),
                        )
                        .selectable(false),
                    );
                    ui.add(
                        Label::new(
                            RichText::new(format!(
                                "{} resultado{} · cronológico",
                                self.terminal.len(),
                                if self.terminal.len() == 1 { "" } else { "s" }
                            ))
                            .small()
                            .color(palette.muted),
                        )
                        .selectable(false),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                Button::new(
                                    RichText::new("Ocultar").small().color(palette.muted),
                                )
                                .frame(false),
                            )
                            .on_hover_text(
                                "Ocultar los resultados globales (Ctrl+J los vuelve a mostrar)",
                            )
                            .clicked()
                        {
                            close = true;
                        }
                        if !self.terminal.is_empty()
                            && ui
                                .add(
                                    Button::new(
                                        RichText::new("Limpiar").small().color(palette.muted),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text("Vaciar los resultados globales")
                                .clicked()
                        {
                            clear = true;
                        }
                    });
                });
                ui.add_space(2.0);
                if self.terminal.is_empty() {
                    ui.add(
                        Label::new(
                            RichText::new(
                                "Aún no hay resultados globales. Ejecuta una consulta para verla aquí.",
                            )
                            .small()
                            .color(palette.muted),
                        )
                        .selectable(false),
                    );
                    return;
                }

                // Pestañas: un resultado por consulta, como en DBeaver.
                ScrollArea::horizontal()
                    .id_salt("global_results_tabs")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for entry in &self.terminal {
                                let selected = selected_id == Some(entry.tab_id);
                                let fill = if selected {
                                    palette.surface
                                } else {
                                    Color32::TRANSPARENT
                                };
                                let stroke = if selected {
                                    Stroke::new(1.0, palette.border)
                                } else {
                                    Stroke::NONE
                                };
                                let tab_frame = Frame::new()
                                    .fill(fill)
                                    .stroke(stroke)
                                    .corner_radius(CornerRadius {
                                        nw: 4,
                                        ne: 4,
                                        sw: 0,
                                        se: 0,
                                    })
                                    .inner_margin(Margin::symmetric(9, 4))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            let (dot_rect, _) = ui.allocate_exact_size(
                                                egui::vec2(8.0, 8.0),
                                                Sense::hover(),
                                            );
                                            ui.painter().circle_filled(
                                                dot_rect.center(),
                                                3.0,
                                                if entry.ok {
                                                    palette.success
                                                } else {
                                                    palette.danger
                                                },
                                            );
                                            let label = ui
                                                .add(
                                                    Label::new(
                                                        RichText::new(&entry.tab_title).small().color(
                                                            if selected {
                                                                palette.text
                                                            } else {
                                                                palette.muted
                                                            },
                                                        ),
                                                    )
                                                    .sense(Sense::click()),
                                                )
                                                .on_hover_cursor(
                                                    egui::CursorIcon::PointingHand,
                                                );
                                            if label.clicked() {
                                                select_result = Some(entry.tab_id);
                                            }
                                            ui.add(
                                                Label::new(
                                                    RichText::new(&entry.time)
                                                        .small()
                                                        .color(palette.muted),
                                                )
                                                .selectable(false),
                                            );
                                            if ui
                                                .add(
                                                    Button::new(
                                                        RichText::new("×")
                                                            .small()
                                                            .color(palette.muted),
                                                    )
                                                    .frame(false),
                                                )
                                                .on_hover_text("Eliminar este resultado")
                                                .clicked()
                                            {
                                                delete_result = Some(entry.tab_id);
                                            }
                                        });
                                    });
                                if selected {
                                    let rect = tab_frame.response.rect;
                                    ui.painter().line_segment(
                                        [
                                            egui::pos2(rect.left() + 6.0, rect.bottom() - 1.0),
                                            egui::pos2(rect.right() - 6.0, rect.bottom() - 1.0),
                                        ],
                                        Stroke::new(2.0, palette.accent),
                                    );
                                }
                            }
                        });
                    });
                let Some(selected_id) = selected_id.or(select_result) else {
                    return;
                };
                let Some(entry_idx) = self
                    .terminal
                    .iter()
                    .position(|entry| entry.tab_id == selected_id)
                else {
                    return;
                };
                let exists = self.tabs.iter().any(|tab| tab.id == selected_id);
                let mut inner_toast = None;
                {
                    let TerminalEntry {
                        time,
                        tab_id,
                        tab_title,
                        database,
                        sql,
                        ok,
                        elapsed_ms,
                        rows,
                        messages,
                        error,
                        result,
                        selection,
                    } = &mut self.terminal[entry_idx];
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            Label::new(
                                RichText::new(time.as_str())
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .color(palette.muted),
                            )
                            .selectable(false),
                        );
                        let link = ui
                            .add_enabled(
                                exists,
                                Button::new(RichText::new(tab_title.as_str()).small().color(
                                    if exists {
                                        palette.accent
                                    } else {
                                        palette.muted
                                    },
                                ))
                                .frame(false)
                                .corner_radius(2),
                            )
                            .on_hover_text(if exists {
                                "Ir a la consulta"
                            } else {
                                "La pestaña ya no existe"
                            });
                        if link.clicked() {
                            jump = Some(*tab_id);
                        }
                        if let Some(database) =
                            database.as_deref().filter(|database| !database.is_empty())
                        {
                            ui.add(
                                Label::new(
                                    RichText::new(format!("BD: {database}"))
                                        .small()
                                        .color(palette.muted),
                                )
                                .selectable(false),
                            );
                        }
                        ui.add(
                            Label::new(
                                RichText::new(if *ok { "OK" } else { "ERROR" })
                                    .small()
                                    .color(if *ok {
                                        palette.success
                                    } else {
                                        palette.danger
                                    }),
                            )
                            .selectable(false),
                        );
                        ui.add(
                            Label::new(
                                RichText::new(format!(
                                    "{} · {} fila{}",
                                    format_elapsed(*elapsed_ms),
                                    rows,
                                    if *rows == 1 { "" } else { "s" }
                                ))
                                .small()
                                .color(palette.muted),
                            )
                            .selectable(false),
                        );
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let has_result = result.is_some();
                        if ui
                            .add_enabled(
                                has_result,
                                Button::new(RichText::new("Copiar resultado").small())
                                    .frame(false),
                            )
                            .on_hover_text("Copiar la tabla de resultados al portapapeles")
                            .clicked()
                        {
                            copy_result = true;
                        }
                        if ui
                            .add_enabled(
                                has_result,
                                Button::new(RichText::new("CSV").small()).frame(false),
                            )
                            .on_hover_text("Exportar este resultado a CSV")
                            .clicked()
                        {
                            export_csv = true;
                        }
                        if ui
                            .add_enabled(
                                has_result,
                                Button::new(RichText::new("JSON").small()).frame(false),
                            )
                            .on_hover_text("Exportar este resultado a JSON")
                            .clicked()
                        {
                            export_json = true;
                        }
                        ui.separator();
                        if ui
                            .add(
                                Button::new(
                                    RichText::new("Eliminar resultado")
                                        .small()
                                        .color(palette.danger),
                                )
                                .frame(false),
                            )
                            .on_hover_text("Quitar este resultado de la lista global")
                            .clicked()
                        {
                            delete_result = Some(*tab_id);
                        }
                    });
                    let has_details = !sql.trim().is_empty()
                        || !messages.is_empty()
                        || error.is_some();
                    if has_details {
                        let details_height = (ui.available_height() - 105.0).clamp(24.0, 110.0);
                        ScrollArea::vertical()
                            .id_salt(("global_result_details", *tab_id))
                            .max_height(details_height)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                if !sql.trim().is_empty() {
                                    ui.add(
                                        Label::new(
                                            RichText::new(sql.trim())
                                                .font(FontId::new(11.5, FontFamily::Monospace))
                                                .color(palette.text),
                                        )
                                        .selectable(true)
                                        .wrap(),
                                    );
                                }
                                let expected_error = error
                                    .as_ref()
                                    .map(|error| format!("Error: {error}"));
                                let mut error_shown = false;
                                for line in messages.iter() {
                                    if expected_error.as_deref() == Some(line.as_str()) {
                                        error_shown = true;
                                    }
                                    let color = if line.starts_with("Error:") {
                                        palette.danger
                                    } else if line.starts_with("Aviso:") {
                                        palette.accent
                                    } else {
                                        palette.muted
                                    };
                                    ui.add(
                                        Label::new(
                                            RichText::new(line)
                                                .font(FontId::new(11.5, FontFamily::Monospace))
                                                .color(color),
                                        )
                                        .selectable(true)
                                        .wrap(),
                                    );
                                }
                                if let Some(error) = error
                                    && !error_shown
                                {
                                    ui.add(
                                        Label::new(
                                            RichText::new(format!("Error: {error}"))
                                                .font(FontId::new(11.5, FontFamily::Monospace))
                                                .color(palette.danger),
                                        )
                                        .selectable(true)
                                        .wrap(),
                                    );
                                }
                            });
                    }
                    if let Some(result) = result {
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(format!(
                                        "Resultado · {} fila{}",
                                        result.total_rows,
                                        if result.total_rows == 1 { "" } else { "s" }
                                    ))
                                    .small()
                                    .color(palette.muted),
                                )
                                .selectable(false),
                            );
                            if result.truncated {
                                ui.add(
                                    Label::new(
                                        RichText::new(format!(
                                            "· vista previa de {}",
                                            result.rows.len()
                                        ))
                                        .small()
                                        .color(palette.muted),
                                    )
                                    .selectable(false),
                                );
                            }
                        });
                        ui.add_space(2.0);
                        let width = ui.available_width();
                        let grid_height = (ui.available_height() - 2.0).max(70.0);
                        Frame::new()
                            .fill(palette.surface)
                            .stroke(Stroke::new(1.0, palette.border))
                            .corner_radius(4)
                            .inner_margin(Margin::same(0))
                            .show(ui, |ui| {
                                ui.set_min_size(egui::vec2(width, grid_height));
                                ui.set_max_size(egui::vec2(width, grid_height));
                                let out = grid::show(
                                    ui,
                                    &format!("global_result_grid_{tab_id}"),
                                    &result.columns,
                                    &result.rows,
                                    &palette,
                                    selection,
                                    false,
                                );
                                if let Some(message) = out.toast {
                                    inner_toast = Some(message);
                                }
                            });
                    } else if *ok {
                        ui.add_space(6.0);
                        ui.add(
                            Label::new(
                                RichText::new("La sentencia no devolvió filas")
                                    .small()
                                    .color(palette.muted),
                            )
                            .selectable(false),
                        );
                    }
                }
                if let Some(message) = inner_toast {
                    toast = Some(message);
                }
            });
        if let Some(id) = select_result {
            self.selected_result = Some(id);
            self.active_tab = Some(id);
        }
        if let Some(entry_id) = selected_id
            && (copy_result || export_csv || export_json)
            && let Some(entry) = self.terminal.iter().find(|entry| entry.tab_id == entry_id)
            && let Some(result) = &entry.result
        {
            if copy_result {
                let text = grid::all_text(&result.columns, &result.rows, true);
                clipboard::copy_text(ctx, text);
                toast = Some("Resultado copiado al portapapeles".to_string());
            }
            if export_csv || export_json {
                let (contents, filter_name, extensions, default_name) = if export_json {
                    (
                        export::to_json(&result.columns, &result.rows),
                        "JSON",
                        &["json"][..],
                        "resultado.json",
                    )
                } else {
                    (
                        export::to_csv(&result.columns, &result.rows),
                        "CSV",
                        &["csv"][..],
                        "resultado.csv",
                    )
                };
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter(filter_name, extensions)
                    .set_file_name(default_name)
                    .save_file()
                {
                    match std::fs::write(&path, contents) {
                        Ok(()) => {
                            toast = Some(format!("Exportado a {}", path.display()));
                        }
                        Err(err) => {
                            self.toast(
                                ToastKind::Error,
                                format!("No se pudo exportar: {err}"),
                            );
                        }
                    }
                }
            }
        }
        if let Some(result_id) = delete_result {
            self.terminal.retain(|entry| entry.tab_id != result_id);
            if self.selected_result == Some(result_id) {
                self.selected_result = self.terminal.last().map(|entry| entry.tab_id);
            }
            self.toast(ToastKind::Info, "Resultado eliminado");
        } else if clear {
            self.terminal.clear();
            self.selected_result = None;
        }
        if close {
            self.show_terminal = false;
        }
        if let Some(tab_id) = jump {
            self.active_tab = Some(tab_id);
        }
        if let Some(message) = toast {
            self.toast(ToastKind::Success, message);
        }
    }

    fn ui_dialog(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let palette = self.palette;
        let screen = ctx.content_rect();
        egui::Area::new(Id::unique("dialog_dim"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    0.0,
                    Color32::from_black_alpha(if palette.dark { 150 } else { 90 }),
                );
            });

        let mut action = DialogAction::None;
        let mut close = false;
        let dialog_width = (screen.width() - 32.0).clamp(320.0, 520.0);
        Window::new(if dialog.editing_id.is_some() {
            "Editar conexión"
        } else {
            "Nueva conexión"
        })
        .id(Id::unique("connection_dialog"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .min_width(dialog_width)
        .max_width(dialog_width)
        .show(ctx, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                logos::show(ui, dialog.kind, 42.0, &palette);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.add(
                        Label::new(
                            RichText::new(dialog.kind.label())
                                .font(bold_font(16.0))
                                .color(palette.text),
                        )
                        .selectable(false),
                    );
                    let subtitle = match dialog.kind {
                        DriverKind::Postgres => "SQL relacional · puerto 5432",
                        DriverKind::MySql => "MySQL / MariaDB · puerto 3306",
                        DriverKind::Sqlite => "Base de datos local en un archivo",
                        DriverKind::SqlServer => "SQL Server · puerto 1433",
                        DriverKind::Mongo => "Documentos BSON · puerto 27017",
                        DriverKind::Redis => "Clave-valor en memoria · puerto 6379",
                    };
                    ui.add(
                        Label::new(RichText::new(subtitle).small().color(palette.muted))
                            .selectable(false),
                    );
                });
            });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            Grid::new("conn_form")
                .num_columns(2)
                .spacing([14.0, 10.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Nombre").color(palette.muted));
                    ui.add(
                        TextEdit::singleline(&mut dialog.name)
                            .hint_text("Mi base de datos")
                            .desired_width(f32::INFINITY),
                    );
                    ui.end_row();

                    ui.label(RichText::new("Motor").color(palette.muted));
                    let current_kind = dialog.kind;
                    ComboBox::from_id_salt("conn_kind")
                        .selected_text(current_kind.label())
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            for kind in DriverKind::ALL {
                                if ui
                                    .selectable_label(current_kind == *kind, kind.label())
                                    .clicked()
                                    && current_kind != *kind
                                {
                                    dialog.set_kind(*kind);
                                }
                            }
                        });
                    ui.end_row();

                    if dialog.kind.is_file_based() {
                        ui.label(RichText::new("Archivo").color(palette.muted));
                        ui.horizontal(|ui| {
                            ui.add(
                                TextEdit::singleline(&mut dialog.database)
                                    .hint_text("/ruta/a/base.db")
                                    .desired_width(240.0),
                            );
                            if ui.button("Examinar…").clicked()
                                && let Some(path) = rfd::FileDialog::new()
                                    .add_filter("SQLite", &["db", "sqlite", "sqlite3", "db3"])
                                    .pick_file()
                            {
                                dialog.database = path.to_string_lossy().into_owned();
                            }
                            if ui
                                .button("Nuevo…")
                                .on_hover_text("Crear un archivo SQLite nuevo")
                                .clicked()
                                && let Some(path) = rfd::FileDialog::new()
                                    .add_filter("SQLite", &["db", "sqlite", "sqlite3", "db3"])
                                    .set_file_name("nueva.db")
                                    .save_file()
                            {
                                dialog.database = path.to_string_lossy().into_owned();
                            }
                        });
                        ui.end_row();
                    } else {
                        ui.label(RichText::new("Host").color(palette.muted));
                        ui.add(
                            TextEdit::singleline(&mut dialog.host)
                                .hint_text("localhost")
                                .desired_width(f32::INFINITY),
                        );
                        ui.end_row();

                        ui.label(RichText::new("Puerto").color(palette.muted));
                        ui.add(TextEdit::singleline(&mut dialog.port).desired_width(100.0));
                        ui.end_row();

                        ui.label(RichText::new("Usuario").color(palette.muted));
                        ui.add(TextEdit::singleline(&mut dialog.user).desired_width(f32::INFINITY));
                        ui.end_row();

                        ui.label(RichText::new("Contraseña").color(palette.muted));
                        ui.add(
                            TextEdit::singleline(&mut dialog.password)
                                .password(true)
                                .desired_width(f32::INFINITY),
                        );
                        ui.end_row();

                        ui.label(RichText::new("Base de datos").color(palette.muted));
                        let hint = match dialog.kind {
                            DriverKind::Mongo => "opcional (base de autenticación)",
                            DriverKind::Redis => "índice (0-15)",
                            _ => "nombre de la base de datos",
                        };
                        ui.add(
                            TextEdit::singleline(&mut dialog.database)
                                .hint_text(hint)
                                .desired_width(f32::INFINITY),
                        );
                        ui.end_row();
                    }
                });
            ui.add_space(4.0);
            if dialog.kind == DriverKind::Postgres {
                ui.checkbox(
                    &mut dialog.show_all_databases,
                    RichText::new("Ver todas las bases de datos")
                        .small()
                        .color(palette.muted),
                )
                .on_hover_text(
                    "Muestra todas las bases de datos del servidor en el árbol;                      al expandirlas se conectan por separado para explorar sus esquemas.",
                );
            }
            ui.checkbox(
                &mut dialog.save_password,
                RichText::new("Guardar contraseña (ofuscada en disco)")
                    .small()
                    .color(palette.muted),
            );
            if let Some(hint) = match dialog.kind {
                DriverKind::Postgres | DriverKind::MySql | DriverKind::Mongo => {
                    Some("TLS con rustls y certificados raíz del sistema.")
                }
                DriverKind::SqlServer => {
                    Some("SQL Server acepta certificados autofirmados (trust_cert).")
                }
                DriverKind::Redis => Some("Redis se conecta con redis:// (sin TLS)."),
                _ => None,
            } {
                ui.add(Label::new(RichText::new(hint).small().color(palette.muted)).wrap());
            }
            if let Some(err) = &dialog.error {
                ui.add_space(4.0);
                Frame::new()
                    .fill(palette.danger.gamma_multiply(0.12))
                    .corner_radius(3)
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.add(Label::new(RichText::new(err).small().color(palette.danger)).wrap());
                    });
            }
            if let Some(result) = &dialog.test_result {
                ui.add_space(4.0);
                match result {
                    Ok(info) => {
                        Frame::new()
                            .fill(palette.success.gamma_multiply(0.12))
                            .corner_radius(3)
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.add(
                                    Label::new(
                                        RichText::new(format!(
                                            "Conexión correcta · {}",
                                            short_info(info)
                                        ))
                                        .small()
                                        .color(palette.success),
                                    )
                                    .wrap(),
                                );
                            });
                    }
                    Err(message) => {
                        Frame::new()
                            .fill(palette.danger.gamma_multiply(0.12))
                            .corner_radius(3)
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.add(
                                    Label::new(
                                        RichText::new(message).small().color(palette.danger),
                                    )
                                    .wrap(),
                                );
                            });
                    }
                }
            }
            ui.add_space(6.0);
            ui.separator();
            ui.horizontal(|ui| {
                if dialog.testing {
                    ui.spinner();
                    ui.add(Label::new(
                        RichText::new("Probando…").small().color(palette.muted),
                    ));
                } else if ui
                    .add(Button::new(RichText::new("Probar conexión")).corner_radius(3))
                    .clicked()
                {
                    action = DialogAction::Test;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            Button::new(
                                RichText::new("Guardar y conectar")
                                    .color(Self::on_accent(&palette)),
                            )
                            .fill(palette.accent)
                            .stroke(Stroke::NONE)
                            .corner_radius(3),
                        )
                        .clicked()
                    {
                        action = DialogAction::Save { connect: true };
                    }
                    if ui
                        .add(Button::new(RichText::new("Guardar")).corner_radius(3))
                        .clicked()
                    {
                        action = DialogAction::Save { connect: false };
                    }
                    if ui
                        .add(Button::new(RichText::new("Cancelar")).corner_radius(3))
                        .clicked()
                    {
                        action = DialogAction::Close;
                    }
                });
            });
        });

        match action {
            DialogAction::Close => close = true,
            DialogAction::None => {}
            DialogAction::Test => {
                dialog.testing = true;
                dialog.test_result = None;
                dialog.error = None;
                match dialog.to_config() {
                    Ok(config) => {
                        let tx = self.events_tx.clone();
                        let ctx2 = ctx.clone();
                        self.rt.spawn(async move {
                            let result = match ferro_drivers::connect(&config).await {
                                Ok(conn) => Ok(conn.server_info()),
                                Err(err) => Err(err.message),
                            };
                            let _ = tx.send(AppEvent::DialogTest { result });
                            ctx2.request_repaint();
                        });
                    }
                    Err(message) => {
                        dialog.testing = false;
                        dialog.error = Some(message);
                    }
                }
            }
            DialogAction::Save { connect } => {
                if self.save_dialog(&mut dialog, connect, ctx) {
                    close = true;
                }
            }
        }
        if close {
            self.dialog = None;
        } else {
            self.dialog = Some(dialog);
        }
    }

    fn ui_picker(&mut self, ctx: &Context) {
        if !self.picker {
            return;
        }
        let palette = self.palette;
        let screen = ctx.content_rect();
        egui::Area::new(Id::unique("picker_dim"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    0.0,
                    Color32::from_black_alpha(if palette.dark { 150 } else { 90 }),
                );
            });
        let mut chosen: Option<DriverKind> = None;
        let mut closed = false;
        let picker_width = (screen.width() - 32.0).clamp(320.0, 560.0);
        Window::new("Nueva conexión")
            .id(Id::unique("connection_picker"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .min_width(picker_width)
            .max_width(picker_width)
            .show(ctx, |ui| {
                ui.add(
                    Label::new(
                        RichText::new("Elige el motor de base de datos")
                            .font(bold_font(14.0))
                            .color(palette.text),
                    )
                    .selectable(false),
                );
                ui.add(
                    Label::new(
                        RichText::new(
                            "Cada motor abre su propio formulario de conexión con valores por defecto.",
                        )
                        .small()
                        .color(palette.muted),
                    )
                    .wrap(),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut self.picker_filter)
                            .hint_text("Buscar motor…")
                            .desired_width(f32::INFINITY),
                    );
                    if !self.picker_filter.is_empty()
                        && ui
                            .add(
                                Button::new(RichText::new("×").color(palette.muted))
                                    .frame(false),
                            )
                            .on_hover_text("Limpiar búsqueda")
                            .clicked()
                    {
                        self.picker_filter.clear();
                    }
                });
                ui.add_space(8.0);
                let needle = self.picker_filter.trim().to_lowercase();
                let kinds: Vec<DriverKind> = DriverKind::ALL
                    .iter()
                    .copied()
                    .filter(|kind| {
                        needle.is_empty()
                            || kind.label().to_lowercase().contains(&needle)
                            || kind.short_label().to_lowercase().contains(&needle)
                            || kind.code().to_lowercase().contains(&needle)
                    })
                    .collect();
                if kinds.is_empty() {
                    ui.add_space(10.0);
                    ui.add(
                        Label::new(
                            RichText::new("Ningún motor coincide con la búsqueda")
                                .small()
                                .color(palette.muted),
                        ),
                    );
                    ui.add_space(10.0);
                } else {
                    ScrollArea::vertical()
                        .id_salt("picker_scroll")
                        .max_height(390.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 6.0;
                            for kind in kinds {
                                let subtitle = match kind {
                                    DriverKind::Postgres => "SQL relacional · PostgreSQL",
                                    DriverKind::MySql => "SQL relacional · MySQL / MariaDB",
                                    DriverKind::Sqlite => "SQL local · archivo en disco",
                                    DriverKind::SqlServer => "SQL relacional · SQL Server",
                                    DriverKind::Mongo => "Documentos BSON · MongoDB",
                                    DriverKind::Redis => "Clave-valor en memoria · Redis",
                                };
                                let badge = if kind.is_file_based() {
                                    "archivo local".to_string()
                                } else {
                                    format!("puerto {}", kind.default_port())
                                };
                                let color = palette.driver_color(kind);
                                let (rect, response) = ui.allocate_exact_size(
                                    egui::vec2(ui.available_width(), 58.0),
                                    Sense::click(),
                                );
                                let hovered = response.hovered();
                                let fill = if hovered {
                                    palette.surface_hover
                                } else {
                                    palette.surface
                                };
                                let painter = ui.painter();
                                painter.rect_filled(rect, 10.0, fill);
                                painter.rect_stroke(
                                    rect,
                                    10.0,
                                    Stroke::new(
                                        if hovered { 1.5 } else { 1.0 },
                                        if hovered { color } else { palette.border },
                                    ),
                                    egui::StrokeKind::Inside,
                                );
                                let logo_rect = egui::Rect::from_min_size(
                                    egui::pos2(rect.left() + 12.0, rect.center().y - 19.0),
                                    egui::vec2(38.0, 38.0),
                                );
                                logos::paint(painter, logo_rect, kind);
                                painter.text(
                                    egui::pos2(rect.left() + 64.0, rect.center().y - 9.0),
                                    Align2::LEFT_CENTER,
                                    kind.label(),
                                    bold_font(14.0),
                                    palette.text,
                                );
                                painter.text(
                                    egui::pos2(rect.left() + 64.0, rect.center().y + 11.0),
                                    Align2::LEFT_CENTER,
                                    subtitle,
                                    FontId::proportional(11.5),
                                    palette.muted,
                                );
                                painter.text(
                                    egui::pos2(rect.right() - 14.0, rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    badge,
                                    FontId::monospace(11.0),
                                    if hovered { color } else { palette.muted },
                                );
                                if response.clicked() {
                                    chosen = Some(kind);
                                }
                            }
                        });
                }
                ui.add_space(10.0);
                ui.separator();
                ui.horizontal(|ui| {
                    let existing = self.store.profiles().len();
                    if existing > 0 {
                        ui.add(
                            Label::new(
                                RichText::new(format!(
                                    "{existing} conexión{} guardada{}",
                                    if existing == 1 { "" } else { "es" },
                                    if existing == 1 { "" } else { "s" }
                                ))
                                .small()
                                .color(palette.muted),
                            )
                            .selectable(false),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(RichText::new("Cancelar")).clicked() {
                            closed = true;
                        }
                    });
                });
            });
        if closed {
            self.picker = false;
        } else if let Some(kind) = chosen {
            self.picker = false;
            self.picker_filter.clear();
            self.dialog = Some(ConnectionDialog::from_kind(kind));
        }
    }

    fn ui_designer(&mut self, ctx: &Context) {
        let Some(mut designer) = self.designer.take() else {
            return;
        };
        let palette = self.palette;
        let action = designer.show(ctx, &palette);
        match action {
            DesignerAction::None => self.designer = Some(designer),
            DesignerAction::Close => {}
            DesignerAction::Execute { title, sql } => {
                let profile_id = designer.profile_id.clone();
                let database = designer.database.clone();
                self.create_tab_with_database(profile_id, title, sql, true, database, ctx);
            }
        }
    }

    fn ui_toasts(&mut self, ctx: &Context) {
        let palette = self.palette;
        let now = Instant::now();
        self.toasts.retain(|toast| {
            let max_age = Duration::from_secs(match toast.kind {
                ToastKind::Error => 8,
                _ => 4,
            });
            now.duration_since(toast.created) < max_age
        });
        if !self.toasts.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(400));
        }
        let toasts = &self.toasts;
        let screen = ctx.content_rect();
        let toast_width = (screen.width() * 0.45).clamp(280.0, 560.0);
        egui::Area::new(Id::unique("toasts"))
            .anchor(Align2::RIGHT_BOTTOM, [-16.0, -44.0])
            .order(Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                ui.set_max_width(toast_width);
                ui.vertical(|ui| {
                    for toast in toasts.iter().rev() {
                        let color = match toast.kind {
                            ToastKind::Info => palette.accent,
                            ToastKind::Success => palette.success,
                            ToastKind::Error => palette.danger,
                        };
                        Frame::new()
                            .fill(palette.surface)
                            .stroke(Stroke::new(1.0, color))
                            .corner_radius(4)
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.set_max_width(toast_width - 24.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let (dot_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(10.0, 14.0),
                                        Sense::hover(),
                                    );
                                    ui.painter().circle_filled(dot_rect.center(), 3.0, color);
                                    ui.add(
                                        Label::new(RichText::new(&toast.text).color(palette.text))
                                            .wrap(),
                                    );
                                });
                            });
                    }
                });
            });
    }

    fn ui_shortcuts(&mut self, ctx: &Context) {
        if !self.show_shortcuts {
            return;
        }
        let palette = self.palette;
        let mut open = true;
        let shortcut_width = (ctx.content_rect().width() - 32.0).clamp(320.0, 560.0);
        let shortcut_height = (ctx.content_rect().height() - 120.0).max(220.0);
        Window::new("Atajos de teclado")
            .id(Id::unique("shortcuts_window"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .min_width(shortcut_width)
            .max_width(shortcut_width)
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .id_salt("shortcuts_scroll")
                    .max_height(shortcut_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                ui.add(
                    Label::new(
                        RichText::new("Productividad con el teclado")
                            .font(bold_font(14.0))
                            .color(palette.text),
                    )
                    .selectable(false),
                );
                ui.add_space(6.0);
                let rows: &[(&str, &str)] = &[
                    ("Ctrl+Enter", "Ejecutar la consulta completa"),
                    ("Ctrl+Shift+Enter", "Ejecutar solo el texto seleccionado"),
                    ("F5 / Ctrl+R", "Refrescar los resultados de la pestaña"),
                    ("Ctrl+Shift+R / Ctrl+F5", "Refrescar el explorador de objetos"),
                    ("Ctrl+T", "Nueva pestaña de consulta"),
                    ("Ctrl+N", "Nueva conexión"),
                    ("Ctrl+W", "Cerrar la pestaña activa"),
                    ("Ctrl+Tab / Ctrl+Shift+Tab", "Siguiente / anterior pestaña"),
                    ("Ctrl+C", "Copiar selección del editor o celdas del grid"),
                    ("Ctrl+S", "Guardar la consulta SQL o los cambios pendientes de una tabla"),
                    ("Ctrl+Shift+S", "Guardar la consulta SQL como…"),
                    ("Ctrl+O", "Abrir archivo .sql o base SQLite"),
                    ("Ctrl+J", "Mostrar u ocultar los resultados globales"),
                    ("Ctrl+Shift+C", "Copiar resultados incluyendo cabeceras"),
                    ("Ctrl+X / Ctrl+V", "Cortar / pegar en el editor"),
                    ("Ctrl+A", "Seleccionar todo (editor o grid)"),
                    ("Ctrl+Z / Ctrl+Y", "Deshacer / rehacer en el editor"),
                    ("Esc", "Cerrar este cuadro o una ventana"),
                ];
                Grid::new("shortcuts_grid")
                    .num_columns(2)
                    .spacing([18.0, 7.0])
                    .striped(true)
                    .show(ui, |ui| {
                        for (key, desc) in rows {
                            ui.add(
                                Label::new(
                                    RichText::new(*key)
                                        .font(FontId::monospace(11.5))
                                        .color(palette.accent),
                                )
                                .selectable(false),
                            );
                            ui.add(
                                Label::new(
                                    RichText::new(*desc)
                                        .small()
                                        .color(palette.text),
                                )
                                .selectable(false),
                            );
                            ui.end_row();
                        }
                    });
                    });
            });
        if !open {
            self.show_shortcuts = false;
        }
    }

    fn handle_shortcuts(&mut self, ctx: &Context) {
        if self.show_shortcuts {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                self.show_shortcuts = false;
            }
            return;
        }
        if self.dialog.is_some()
            || self.picker
            || self.designer.is_some()
            || self.row_editor.is_some()
            || self.pending_row_delete.is_some()
        {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                if self.pending_row_delete.is_some() {
                    self.pending_row_delete = None;
                } else if self.row_editor.is_some() {
                    self.row_editor = None;
                } else if self.designer.is_some() {
                    self.designer = None;
                } else if self.picker {
                    self.picker = false;
                    self.picker_filter.clear();
                } else if self.dialog.is_some() {
                    self.dialog = None;
                }
            }
            return;
        }
        if self.handle_completion_keys(ctx) {
            return;
        }

        // Atajos globales (no dependen del editor).
        let refresh_results = ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::F5)
                || i.consume_key(egui::Modifiers::COMMAND, egui::Key::R)
        });
        let refresh_explorer = ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::R,
            ) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::F5)
        });
        let open_file = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O));
        let save_query_as = ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::S,
            )
        });
        let save_table = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
        let toggle_terminal =
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::J));
        let prev_tab = ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::Tab,
            )
        });
        let next_tab = ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::COMMAND, egui::Key::Tab)
        });
        let close_tab = ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::COMMAND, egui::Key::W)
        });
        let new_tab = ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::COMMAND, egui::Key::T)
        });
        let new_connection = ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::COMMAND, egui::Key::N)
        });
        if open_file {
            self.open_file_dialog(ctx);
            return;
        }
        if save_query_as {
            if let Some(tab_id) = self.active_tab {
                self.save_query_tab(tab_id, ctx, true);
            }
            return;
        }
        if save_table {
            if let Some(tab_id) = self.active_tab {
                let kind_of_tab = self.tabs.iter().find(|tab| tab.id == tab_id).map(|tab| {
                    if tab.table.is_some() {
                        1
                    } else if tab.definition.is_none() {
                        2
                    } else {
                        0
                    }
                });
                match kind_of_tab {
                    Some(1) => self.save_table_edits(tab_id, ctx),
                    Some(2) => self.save_query_tab(tab_id, ctx, false),
                    _ => {}
                }
            }
            return;
        }
        if toggle_terminal {
            self.show_terminal = !self.show_terminal;
            if self.show_terminal
                && let Some(tab_id) = self.active_tab
            {
                self.sync_global_result(tab_id);
                self.selected_result = Some(tab_id);
            }
            return;
        }
        if refresh_explorer {
            if let Some(profile_id) = self.active_profile_id() {
                self.refresh_explorer(profile_id, ctx);
            }
            return;
        }
        if refresh_results {
            if let Some(tab_id) = self.active_tab {
                self.refresh_tab_results(tab_id, ctx);
            } else if let Some(profile_id) = self.active_profile_id() {
                self.refresh_explorer(profile_id, ctx);
            }
            return;
        }
        if close_tab {
            if let Some(tab_id) = self.active_tab {
                self.close_tab(tab_id);
            }
            return;
        }
        if new_tab {
            self.new_query_tab(ctx);
            return;
        }
        if new_connection {
            self.picker = true;
            return;
        }
        if prev_tab {
            self.cycle_tab(false);
            return;
        }
        if next_tab {
            self.cycle_tab(true);
            return;
        }

        let focused_tab = self
            .tabs
            .iter()
            .find(|tab| ctx.memory(|m| m.has_focus(editor_id(tab.id))))
            .map(|tab| tab.id);
        let editor_has_focus = focused_tab.is_some();

        if let Some(tab_id) = focused_tab {
            let redo_shift_z = ctx.input_mut(|i| {
                i.consume_key(
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                    egui::Key::Z,
                )
            });
            let redo_y = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y));
            let undo = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z));
            let select_all =
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A));
            if redo_shift_z || redo_y {
                self.editor_undo_redo(ctx, tab_id, true);
                return;
            }
            if undo {
                self.editor_undo_redo(ctx, tab_id, false);
                return;
            }
            if select_all {
                self.editor_select_all(ctx, tab_id);
                return;
            }
        }

        let run_selection = ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::Enter,
            )
        });
        let run_full = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        if let Some(tab_id) = focused_tab.or(self.active_tab) {
            if run_selection {
                self.execute_tab(tab_id, true, ctx);
            } else if run_full {
                self.execute_tab(tab_id, false, ctx);
            }
        }

        let tree_filter_focused = ctx.memory(|m| m.has_focus(tree_filter_id()));
        if !editor_has_focus && !tree_filter_focused {
            let copy_with_headers = ctx.input_mut(|i| {
                i.consume_key(
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                    egui::Key::C,
                )
            });
            let copy = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::C));
            let paste = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::V));
            let select_all =
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A));

            if copy || copy_with_headers {
                let headers = copy_with_headers;
                let copied = self
                    .active_tab
                    .and_then(|id| self.tabs.iter().find(|t| t.id == id))
                    .and_then(|tab| tab.result.as_ref())
                    .and_then(|result| {
                        grid::selection_text(
                            &result.columns,
                            &result.rows,
                            result.selected,
                            headers,
                        )
                    });
                if let Some(text) = copied {
                    clipboard::copy_text(ctx, text);
                    self.toast(
                        ToastKind::Success,
                        if headers {
                            "Copiado con cabeceras"
                        } else {
                            "Copiado al portapapeles"
                        },
                    );
                } else {
                    self.toast(
                        ToastKind::Info,
                        "Selecciona una celda en los resultados",
                    );
                }
                return;
            }
            if select_all {
                if let Some(tab) = self
                    .active_tab
                    .and_then(|id| self.tabs.iter_mut().find(|t| t.id == id))
                    && let Some(result) = tab.result.as_mut()
                {
                    result.selected =
                        GridSelection::select_all_cells(result.rows.len(), result.columns.len());
                }
                return;
            }
            if paste
                && let Some(tab_id) = self.active_tab
            {
                self.editor_paste(ctx, tab_id);
            }
        }
    }
}

impl eframe::App for FerroApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_tab_queries();
        self.poll_events(&ctx);
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        for path in dropped {
            self.open_file_path(path, &ctx);
        }
        if let Some(path) = self.pending_open.take() {
            self.open_file_path(path, &ctx);
        }
        self.handle_shortcuts(&ctx);

        self.ui_topbar(ui, &ctx);
        self.ui_sidebar(ui, &ctx);
        self.ui_status(ui, &ctx);
        self.ui_terminal(ui, &ctx);
        self.ui_central(ui, &ctx);
        self.ui_dialog(&ctx);
        self.ui_picker(&ctx);
        self.ui_designer(&ctx);
        self.ui_row_editor(&ctx);
        self.ui_confirm_row_delete(&ctx);
        self.ui_shortcuts(&ctx);
        self.ui_toasts(&ctx);
    }
}

fn definition_ui(
    ui: &mut Ui,
    palette: &Palette,
    definition: &DefinitionPane,
    id_salt: &str,
) -> Option<String> {
    let mut toast = None;
    ui.horizontal(|ui| {
        let kind = definition.node.kind;
        let color = palette.object_color(kind);
        Frame::new()
            .fill(color.gamma_multiply(if palette.dark { 0.20 } else { 0.14 }))
            .corner_radius(3)
            .inner_margin(Margin::symmetric(6, 2))
            .show(ui, |ui| {
                ui.add(
                    Label::new(
                        RichText::new("DEFINICIÓN")
                            .font(FontId::new(9.5, FontFamily::Monospace))
                            .color(color),
                    )
                    .selectable(false),
                );
            });
        ui.add(
            Label::new(
                RichText::new(format!("{} · {}", kind.label(), definition.node.name))
                    .font(bold_font(12.5))
                    .color(palette.text),
            )
            .selectable(false),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(text) = &definition.text
                && ui
                    .add(Button::new(RichText::new("Copiar").small()).frame(false))
                    .on_hover_text("Copiar definición al portapapeles")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
            {
                clipboard::copy_text(ui.ctx(), text.clone());
                toast = Some("Definición copiada al portapapeles".to_string());
            }
            if definition.loading {
                ui.spinner();
            }
        });
    });
    ui.add_space(3.0);
    let available = ui.available_size();
    Frame::new()
        .fill(palette.editor_bg)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(4)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_size(available);
            ui.set_max_size(available);
            ScrollArea::both()
                .id_salt(("definition_scroll", id_salt))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if let Some(error) = &definition.error {
                        ui.add(
                            Label::new(RichText::new(error).small().color(palette.danger))
                                .wrap(),
                        );
                    } else if let Some(text) = &definition.text {
                        ui.add(
                            Label::new(
                                RichText::new(text)
                                    .font(FontId::new(12.0, FontFamily::Monospace))
                                    .color(palette.text),
                            )
                            .selectable(true),
                        );
                    } else if definition.loading {
                        ui.vertical_centered(|ui| {
                            ui.add_space(24.0);
                            ui.spinner();
                            ui.add_space(4.0);
                            ui.add(
                                Label::new(
                                    RichText::new("Cargando definición…")
                                        .small()
                                        .color(palette.muted),
                                )
                                .selectable(false),
                            );
                        });
                    } else {
                        ui.add(
                            Label::new(
                                RichText::new("Sin definición disponible")
                                    .small()
                                    .color(palette.muted),
                            )
                            .selectable(false),
                        );
                    }
                });
        });
    toast
}

fn icon_atom(icon: Icon) -> egui::Atom<'static> {
    egui::Atom::paint(egui::vec2(15.0, 15.0), move |ui, args| {
        icons::paint(ui, args.rect, icon, args.fallback_text_color);
    })
}

fn menu_button_icon<R>(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> (
    egui::Response,
    Option<egui::InnerResponse<R>>,
) {
    egui::containers::menu::MenuButton::from_button(
        Button::new((icon_atom(icon), RichText::new(label).small())).frame(false),
    )
    .ui(ui, add_contents)
}

fn toolbar_button(
    ui: &mut Ui,
    enabled: bool,
    icon: Icon,
    text: &str,
    tooltip: &str,
) -> bool {
    ui.add_enabled(
        enabled,
        Button::new((icon_atom(icon), RichText::new(text).small())).frame(false),
    )
    .on_hover_text(tooltip)
    .clicked()
}

fn table_toolbar_button(
    ui: &mut Ui,
    enabled: bool,
    icon: Icon,
    text: &str,
    tooltip: &str,
) -> bool {
    let response = ui
        .add_enabled(
            enabled,
            Button::new((icon_atom(icon), RichText::new(text).small())).corner_radius(3),
        )
        .on_hover_text(tooltip);
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    response.clicked()
}

fn table_text_button(ui: &mut Ui, enabled: bool, text: &str, tooltip: &str) -> bool {
    let response = ui
        .add_enabled(
            enabled,
            Button::new(RichText::new(text).small()).corner_radius(3),
        )
        .on_hover_text(tooltip);
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    response.clicked()
}

fn icon_button(ui: &mut Ui, enabled: bool, icon: Icon, tooltip: &str) -> bool {
    ui.add_enabled(enabled, Button::new(icon_atom(icon)).frame(false))
        .on_hover_text(tooltip)
        .clicked()
}

fn set_textedit_cursor(ctx: &Context, id: Id, char_index: usize) {
    if let Some(mut state) = TextEditState::load(ctx, id) {
        state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(char_index))));
        state.store(ctx, id);
    }
    ctx.memory_mut(|m| m.request_focus(id));
}

fn set_textedit_range(ctx: &Context, id: Id, start: usize, end: usize) {
    if let Some(mut state) = TextEditState::load(ctx, id) {
        state
            .cursor
            .set_char_range(Some(CCursorRange::two(CCursor::new(end), CCursor::new(start))));
        state.store(ctx, id);
    }
    ctx.memory_mut(|m| m.request_focus(id));
}

/// Dibuja el popup de autocompletado; devuelve el índice aceptado por clic.
fn completion_popup(
    ctx: &Context,
    anchor: egui::Pos2,
    comp: &mut Completion,
    palette: &Palette,
) -> Option<usize> {
    let mut accept: Option<usize> = None;
    egui::Area::new(Id::unique("completion_popup"))
        .order(Order::Foreground)
        .fixed_pos(anchor)
        .pivot(Align2::LEFT_TOP)
        .show(ctx, |ui| {
            Frame::new()
                .fill(palette.surface)
                .stroke(Stroke::new(1.0, palette.border_strong))
                .corner_radius(4)
                .inner_margin(Margin::symmetric(6, 5))
                .show(ui, |ui| {
                    ui.set_max_width(380.0);
                    ScrollArea::vertical()
                        .id_salt("completion_scroll")
                        .max_height(260.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for (idx, item) in comp.items.iter().enumerate() {
                                let (rect, resp) =
                                    ui.allocate_exact_size(egui::vec2(360.0, 22.0), Sense::click());
                                if resp.hovered() {
                                    comp.selected = idx;
                                }
                                let highlighted = resp.hovered() || idx == comp.selected;
                                if highlighted {
                                    ui.painter().rect_filled(rect, 5.0, palette.accent_soft);
                                }
                                let (kind_color, glyph) = match item.kind {
                                    complete::CompletionKind::Keyword => (palette.keyword, "K"),
                                    complete::CompletionKind::Table => {
                                        (palette.object_color(ObjectKind::Table), "T")
                                    }
                                    complete::CompletionKind::Column => {
                                        (palette.object_color(ObjectKind::Column), "C")
                                    }
                                    complete::CompletionKind::Function => (palette.function, "ƒ"),
                                    complete::CompletionKind::Field => {
                                        (palette.object_color(ObjectKind::Column), "·")
                                    }
                                    complete::CompletionKind::Type => (palette.accent, "D"),
                                };
                                ui.painter().text(
                                    rect.left_center() + egui::vec2(8.0, 0.0),
                                    Align2::LEFT_CENTER,
                                    glyph,
                                    FontId::new(9.0, FontFamily::Monospace),
                                    kind_color,
                                );
                                ui.painter().text(
                                    rect.left_center() + egui::vec2(22.0, 0.0),
                                    Align2::LEFT_CENTER,
                                    &item.label,
                                    FontId::new(12.5, FontFamily::Proportional),
                                    palette.text,
                                );
                                if !item.detail.is_empty() {
                                    ui.painter().text(
                                        rect.right_center() - egui::vec2(8.0, 0.0),
                                        Align2::RIGHT_CENTER,
                                        &item.detail,
                                        FontId::new(10.0, FontFamily::Proportional),
                                        palette.muted,
                                    );
                                }
                                if resp.clicked() {
                                    accept = Some(idx);
                                }
                            }
                        });
                });
        });
    accept
}

#[allow(clippy::too_many_arguments)]
fn draw_tree(
    ui: &mut Ui,
    nodes: &[TreeNode],
    depth: usize,
    palette: &Palette,
    profile_id: &str,
    driver_kind: DriverKind,
    actions: &mut Vec<TreeAction>,
    budget: &mut usize,
) {
    for tree_node in nodes {
        if *budget == 0 {
            ui.horizontal(|ui| {
                ui.add_space(depth as f32 * 14.0 + 16.0);
                ui.add(Label::new(RichText::new("…").color(palette.muted)));
            });
            return;
        }
        *budget -= 1;

        ui.horizontal(|ui| {
            ui.add_space(depth as f32 * 14.0);
            let sense = if tree_node.node.expandable {
                Sense::click()
            } else {
                Sense::hover()
            };
            let (arrow_rect, arrow_response) =
                ui.allocate_exact_size(egui::vec2(14.0, 16.0), sense);
            if tree_node.node.expandable {
                let color = if arrow_response.hovered() {
                    palette.accent
                } else {
                    palette.muted
                };
                let center = arrow_rect.center();
                let points = if tree_node.expanded {
                    vec![
                        center + egui::vec2(-3.5, -1.8),
                        center + egui::vec2(3.5, -1.8),
                        center + egui::vec2(0.0, 2.8),
                    ]
                } else {
                    vec![
                        center + egui::vec2(-1.8, -3.5),
                        center + egui::vec2(2.8, 0.0),
                        center + egui::vec2(-1.8, 3.5),
                    ]
                };
                ui.painter()
                    .add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
                if arrow_response.clicked() {
                    actions.push(TreeAction::ToggleNode {
                        profile_id: profile_id.to_string(),
                        node: tree_node.node.clone(),
                    });
                }
            } else {
                ui.painter()
                    .circle_filled(arrow_rect.center(), 1.5, palette.border_strong);
            }

            let kind_color = palette.object_color(tree_node.node.kind);
            Frame::new()
                .fill(kind_color.gamma_multiply(if palette.dark { 0.20 } else { 0.14 }))
                .corner_radius(3)
                .inner_margin(Margin::symmetric(4, 0))
                .show(ui, |ui| {
                    ui.add(
                        Label::new(
                            RichText::new(tree_node.node.kind.badge())
                                .font(FontId::new(9.5, FontFamily::Monospace))
                                .color(kind_color),
                        )
                        .selectable(false),
                    );
                });

            let name_response = ui
                .add(
                    Label::new(RichText::new(&tree_node.node.name).color(palette.text))
                        .truncate()
                        .sense(Sense::click()),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if name_response.hovered() {
                ui.painter().rect_filled(
                    name_response.rect.expand2(egui::vec2(5.0, 1.5)),
                    3.0,
                    palette.accent_soft,
                );
            }
            if name_response.clicked() {
                actions.push(TreeAction::SelectSession(profile_id.to_string()));
            }
            if name_response.double_clicked() {
                if driver_kind.is_sql()
                    && matches!(tree_node.node.kind, ObjectKind::Table | ObjectKind::View)
                {
                    actions.push(TreeAction::OpenTable {
                        profile_id: profile_id.to_string(),
                        node: tree_node.node.clone(),
                    });
                } else if driver_kind.is_sql()
                    && matches!(
                        tree_node.node.kind,
                        ObjectKind::Function
                            | ObjectKind::Trigger
                            | ObjectKind::Index
                            | ObjectKind::Sequence
                            | ObjectKind::Type
                    )
                {
                    actions.push(TreeAction::OpenDefinition {
                        profile_id: profile_id.to_string(),
                        node: tree_node.node.clone(),
                    });
                } else if let Some(preview) = &tree_node.node.preview {
                    actions.push(TreeAction::OpenPreview {
                        profile_id: profile_id.to_string(),
                        title: tree_node.node.name.clone(),
                        sql: preview.clone(),
                        database: database_from_node_path(driver_kind, &tree_node.node.path),
                    });
                } else if tree_node.node.expandable {
                    actions.push(TreeAction::ToggleNode {
                        profile_id: profile_id.to_string(),
                        node: tree_node.node.clone(),
                    });
                }
            }
            name_response.context_menu(|ui| {
                if matches!(
                    tree_node.node.kind,
                    ObjectKind::Database | ObjectKind::Schema
                ) {
                    let database = if tree_node.node.kind == ObjectKind::Database {
                        Some(tree_node.node.name.clone())
                    } else {
                        database_from_node_path(driver_kind, &tree_node.node.path)
                    };
                    let schema = if tree_node.node.kind == ObjectKind::Schema {
                        schema_from_node_path(driver_kind, &tree_node.node.path)
                            .or_else(|| Some(tree_node.node.name.clone()))
                    } else {
                        None
                    };
                    if ui.button("Vincular a la consulta activa").clicked() {
                        actions.push(TreeAction::BindQueryContext {
                            profile_id: profile_id.to_string(),
                            database: database.clone(),
                            schema: schema.clone(),
                        });
                        ui.close();
                    }
                    if ui.button("Nueva consulta aquí").clicked() {
                        actions.push(TreeAction::NewQueryInContext {
                            profile_id: profile_id.to_string(),
                            database,
                            schema,
                        });
                        ui.close();
                    }
                    ui.separator();
                }
                if matches!(
                    tree_node.node.kind,
                    ObjectKind::Table | ObjectKind::View | ObjectKind::Collection
                ) && ui.button("Ver datos").clicked()
                {
                    if driver_kind.is_sql()
                        && matches!(tree_node.node.kind, ObjectKind::Table | ObjectKind::View)
                    {
                        actions.push(TreeAction::OpenTable {
                            profile_id: profile_id.to_string(),
                            node: tree_node.node.clone(),
                        });
                    } else if let Some(preview) = &tree_node.node.preview {
                        actions.push(TreeAction::OpenPreview {
                            profile_id: profile_id.to_string(),
                            title: tree_node.node.name.clone(),
                            sql: preview.clone(),
                            database: database_from_node_path(driver_kind, &tree_node.node.path),
                        });
                    }
                    ui.close();
                }
                if driver_kind.is_sql()
                    && matches!(
                        tree_node.node.kind,
                        ObjectKind::Function
                            | ObjectKind::Trigger
                            | ObjectKind::Index
                            | ObjectKind::Sequence
                            | ObjectKind::Type
                    )
                    && ui.button("Ver definición").clicked()
                {
                    actions.push(TreeAction::OpenDefinition {
                        profile_id: profile_id.to_string(),
                        node: tree_node.node.clone(),
                    });
                    ui.close();
                }
                if driver_kind.is_sql()
                    && tree_node.node.kind == ObjectKind::Table
                    && ui.button("Modificar tabla…").clicked()
                {
                    actions.push(TreeAction::AlterTable {
                        profile_id: profile_id.to_string(),
                        node: tree_node.node.clone(),
                    });
                    ui.close();
                }
                if driver_kind.is_sql()
                    && matches!(
                        tree_node.node.kind,
                        ObjectKind::Database | ObjectKind::Schema | ObjectKind::Folder
                    )
                    && ui.button("Nueva tabla…").clicked()
                {
                    actions.push(TreeAction::NewTable {
                        profile_id: profile_id.to_string(),
                        qualifier: qualifier_from_node_path(driver_kind, &tree_node.node.path),
                        database: database_from_node_path(driver_kind, &tree_node.node.path),
                    });
                    ui.close();
                }
                if matches!(tree_node.node.kind, ObjectKind::Column) {
                    if ui.button("Copiar nombre").clicked() {
                        clipboard::copy_text(ui.ctx(), tree_node.node.name.clone());
                        ui.close();
                    }
                    if let Some(detail) = &tree_node.node.detail
                        && ui.button("Copiar nombre y tipo").clicked()
                    {
                        clipboard::copy_text(
                            ui.ctx(),
                            format!("{} {}", tree_node.node.name, detail),
                        );
                        ui.close();
                    }
                }
                if ui.button("Refrescar explorador").clicked() {
                    actions.push(TreeAction::RefreshTree(profile_id.to_string()));
                    ui.close();
                }
            });
            name_response.on_hover_text(format!(
                "{}: {}",
                tree_node.node.kind.label(),
                tree_node.node.name
            ));
            if let Some(detail) = &tree_node.node.detail {
                ui.add(
                    Label::new(
                        RichText::new(format!("· {detail}"))
                            .font(FontId::new(10.5, FontFamily::Proportional))
                            .color(palette.muted),
                    )
                    .truncate(),
                );
            }
            if tree_node.loading {
                ui.spinner();
            }
        });

        if tree_node.expanded {
            if let Some(children) = &tree_node.children {
                if children.is_empty() && !tree_node.loading {
                    ui.horizontal(|ui| {
                        ui.add_space((depth + 1) as f32 * 14.0 + 20.0);
                        ui.add(Label::new(
                            RichText::new("(vacío)").small().color(palette.muted),
                        ));
                    });
                } else {
                    draw_tree(
                        ui,
                        children,
                        depth + 1,
                        palette,
                        profile_id,
                        driver_kind,
                        actions,
                        budget,
                    );
                }
            } else if tree_node.loading {
                ui.horizontal(|ui| {
                    ui.add_space((depth + 1) as f32 * 14.0 + 20.0);
                    ui.spinner();
                });
            }
        }
    }
}

fn welcome_ui(
    ui: &mut Ui,
    palette: &Palette,
    icon: &egui::TextureHandle,
    actions: &mut CentralActions,
) {
    let available = ui.available_size();
    ui.allocate_ui_with_layout(
        available,
        Layout::top_down(Align::Center),
        |ui| {
            ui.add_space((available.y * 0.16).max(36.0));
            Frame::new()
                .fill(palette.surface)
                .stroke(Stroke::new(1.0, palette.border))
                .corner_radius(4)
                .inner_margin(Margin::symmetric(24, 20))
                .show(ui, |ui| {
                    ui.set_max_width(520.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Image::from_texture((icon.id(), egui::vec2(36.0, 36.0)))
                                .fit_to_exact_size(egui::vec2(36.0, 36.0)),
                        );
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.add(
                                Label::new(
                                    RichText::new("DbRuster")
                                        .font(bold_font(20.0))
                                        .color(palette.text),
                                )
                                .selectable(false),
                            );
                            ui.add(
                                Label::new(
                                    RichText::new("Gestor de bases de datos multi-motor")
                                        .small()
                                        .color(palette.muted),
                                )
                                .selectable(false),
                            );
                        });
                    });
                    ui.add_space(14.0);
                    ui.add(
                        Label::new(
                            RichText::new("Abre una conexión o crea una consulta SQL para empezar.")
                                .color(palette.muted),
                        )
                        .selectable(false),
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                Button::new(
                                    RichText::new("＋ Nueva conexión")
                                        .color(FerroApp::on_accent(palette)),
                                )
                                .fill(palette.accent)
                                .stroke(Stroke::NONE)
                                .corner_radius(3),
                            )
                            .clicked()
                        {
                            actions.new_connection = true;
                        }
                        if ui
                            .add(Button::new(RichText::new("Nueva consulta")).corner_radius(3))
                            .clicked()
                        {
                            actions.new_tab = true;
                        }
                    });
                    ui.add_space(16.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.add(
                        Label::new(
                            RichText::new("Primeros pasos")
                                .font(bold_font(12.0))
                                .color(palette.text),
                        )
                        .selectable(false),
                    );
                    ui.add_space(4.0);
                    for line in [
                        "1. Crea una conexión o edita un perfil existente.",
                        "2. Haz doble clic en una tabla del navegador para ver sus datos.",
                        "3. Escribe SQL y pulsa Ctrl+Enter; Ctrl+Shift+Enter ejecuta la selección.",
                        "4. Exporta los resultados a CSV o JSON desde la cabecera de resultados.",
                    ] {
                        ui.add(
                            Label::new(RichText::new(line).small().color(palette.muted)).wrap(),
                        );
                        ui.add_space(2.0);
                    }
                });
        },
    );
}
