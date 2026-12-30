//! Tipos y contratos compartidos por todos los motores de Ferro.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

pub mod export;
mod value;

pub use value::Value;

/// Motor de base de datos soportado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriverKind {
    Postgres,
    MySql,
    Sqlite,
    SqlServer,
    Mongo,
    Redis,
}

impl DriverKind {
    pub const ALL: &'static [DriverKind] = &[
        DriverKind::Postgres,
        DriverKind::MySql,
        DriverKind::Sqlite,
        DriverKind::SqlServer,
        DriverKind::Mongo,
        DriverKind::Redis,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DriverKind::Postgres => "PostgreSQL",
            DriverKind::MySql => "MySQL / MariaDB",
            DriverKind::Sqlite => "SQLite",
            DriverKind::SqlServer => "SQL Server",
            DriverKind::Mongo => "MongoDB",
            DriverKind::Redis => "Redis",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            DriverKind::Postgres => "PostgreSQL",
            DriverKind::MySql => "MySQL",
            DriverKind::Sqlite => "SQLite",
            DriverKind::SqlServer => "SQL Server",
            DriverKind::Mongo => "MongoDB",
            DriverKind::Redis => "Redis",
        }
    }

    /// Código corto para los logos de motor.
    pub fn code(self) -> &'static str {
        match self {
            DriverKind::Postgres => "PG",
            DriverKind::MySql => "MY",
            DriverKind::Sqlite => "SQ",
            DriverKind::SqlServer => "MS",
            DriverKind::Mongo => "MO",
            DriverKind::Redis => "RE",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            DriverKind::Postgres => 5432,
            DriverKind::MySql => 3306,
            DriverKind::Sqlite => 0,
            DriverKind::SqlServer => 1433,
            DriverKind::Mongo => 27017,
            DriverKind::Redis => 6379,
        }
    }

    pub fn default_user(self) -> &'static str {
        match self {
            DriverKind::Postgres => "postgres",
            DriverKind::MySql => "root",
            DriverKind::Sqlite => "",
            DriverKind::SqlServer => "sa",
            DriverKind::Mongo => "",
            DriverKind::Redis => "",
        }
    }

    pub fn is_file_based(self) -> bool {
        matches!(self, DriverKind::Sqlite)
    }

    pub fn is_sql(self) -> bool {
        matches!(
            self,
            DriverKind::Postgres | DriverKind::MySql | DriverKind::Sqlite | DriverKind::SqlServer
        )
    }

    /// URL de ejemplo para el placeholder del editor.
    pub fn editor_hint(self) -> &'static str {
        match self {
            DriverKind::Postgres | DriverKind::MySql | DriverKind::Sqlite => {
                "SELECT * FROM tabla LIMIT 100;"
            }
            DriverKind::SqlServer => "SELECT TOP 100 * FROM tabla;",
            DriverKind::Mongo => {
                "{\"collection\": \"db.coleccion\", \"filter\": {}, \"limit\": 100}"
            }
            DriverKind::Redis => "SCAN 0 MATCH * COUNT 100",
        }
    }
}

impl fmt::Display for DriverKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Datos de una conexión. La contraseña nunca se serializa en los perfiles:
/// el crate `ferro-store` la guarda aparte.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionConfig {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub kind: DriverKind,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub user: String,
    #[serde(skip)]
    pub password: String,
    /// Base de datos para motores cliente-servidor; ruta del archivo para SQLite.
    #[serde(default)]
    pub database: String,
    /// PostgreSQL: mostrar todas las bases de datos del servidor en el árbol.
    #[serde(default)]
    pub show_all_databases: bool,
}

impl ConnectionConfig {
    pub fn new(name: impl Into<String>, kind: DriverKind) -> Self {
        Self {
            id: new_id(),
            name: name.into(),
            kind,
            host: if kind.is_file_based() {
                String::new()
            } else {
                "localhost".to_string()
            },
            port: kind.default_port(),
            user: kind.default_user().to_string(),
            password: String::new(),
            database: String::new(),
            show_all_databases: false,
        }
    }
}

/// Genera un identificador único sin dependencias externas.
pub fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}{n:x}")
}

/// Qué puede hacer un motor. La UI oculta lo que no aplica.
#[derive(Debug, Clone, Copy)]
pub struct Capabilities {
    /// Acepta sentencias SQL en el editor.
    pub sql: bool,
    /// El árbol permite escribir y recorrer bases de datos/esquemas.
    pub hierarchical_schema: bool,
}

impl Capabilities {
    pub fn sql() -> Self {
        Self {
            sql: true,
            hierarchical_schema: true,
        }
    }

    pub fn non_sql() -> Self {
        Self {
            sql: false,
            hierarchical_schema: false,
        }
    }
}

/// Error unificado de cualquier driver.
#[derive(Debug, Clone)]
pub struct DbError {
    pub message: String,
}

impl DbError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DbError {}

impl From<std::io::Error> for DbError {
    fn from(value: std::io::Error) -> Self {
        DbError::new(value.to_string())
    }
}

/// Nodo del explorador de objetos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectNode {
    /// Ruta única dentro de la conexión (la interpreta cada driver).
    pub path: String,
    pub name: String,
    pub kind: ObjectKind,
    pub expandable: bool,
    /// Texto secundario (tipo de columna, tipo de vista...).
    pub detail: Option<String>,
    /// Consulta que se abre en el editor al hacer doble clic.
    pub preview: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
    Database,
    Schema,
    Table,
    View,
    Collection,
    Column,
    Key,
    Folder,
    Function,
    Trigger,
    Sequence,
    Index,
    Type,
}

impl ObjectKind {
    /// Letra para el chip de color del explorador.
    pub fn badge(self) -> &'static str {
        match self {
            ObjectKind::Database => "D",
            ObjectKind::Schema => "S",
            ObjectKind::Table => "T",
            ObjectKind::View => "V",
            ObjectKind::Collection => "C",
            ObjectKind::Column => "·",
            ObjectKind::Key => "K",
            ObjectKind::Folder => "▸",
            ObjectKind::Function => "ƒ",
            ObjectKind::Trigger => "⚡",
            ObjectKind::Sequence => "#",
            ObjectKind::Index => "I",
            ObjectKind::Type => "τ",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ObjectKind::Database => "Base de datos",
            ObjectKind::Schema => "Esquema",
            ObjectKind::Table => "Tabla",
            ObjectKind::View => "Vista",
            ObjectKind::Collection => "Colección",
            ObjectKind::Column => "Columna",
            ObjectKind::Key => "Clave",
            ObjectKind::Folder => "Carpeta",
            ObjectKind::Function => "Función",
            ObjectKind::Trigger => "Trigger",
            ObjectKind::Sequence => "Secuencia",
            ObjectKind::Index => "Índice",
            ObjectKind::Type => "Tipo",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnMeta {
    pub name: String,
    pub type_name: String,
}

/// Eventos que un driver envía mientras ejecuta una consulta.
#[derive(Debug)]
pub enum QueryEvent {
    /// Metadatos de las columnas (se envía una sola vez, antes de las filas).
    Columns(Vec<ColumnMeta>),
    /// Lote de filas.
    Rows(Vec<Vec<Value>>),
    /// Sentencia sin filas (DDL/DML); el número es la cantidad de filas afectadas.
    Affected(u64),
    /// Mensaje informativo del motor.
    Notice(String),
}

/// Resumen devuelto cuando termina la consulta.
#[derive(Debug, Clone, Default)]
pub struct QuerySummary {
    pub rows_affected: Option<u64>,
    pub message: Option<String>,
}

/// Permite cancelar la consulta en curso de una conexión.
#[async_trait]
pub trait CancelHandle: Send + Sync {
    async fn cancel(&self);
}

/// Conexión viva contra un motor.
#[async_trait]
pub trait Connection: Send + Sync {
    fn kind(&self) -> DriverKind;
    fn capabilities(&self) -> Capabilities;
    /// Versión/descripción del servidor para la barra de estado.
    fn server_info(&self) -> String;
    async fn ping(&self) -> Result<(), DbError>;
    /// Hijos de un nodo del explorador (`None` = raíz).
    async fn children(&self, parent: Option<&ObjectNode>) -> Result<Vec<ObjectNode>, DbError>;
    /// Ejecuta una consulta y emite los resultados por el canal.
    /// El canal es acotado: si la UI deja de consumir, el driver se frena.
    async fn query(
        &self,
        sql: &str,
        tx: mpsc::Sender<Result<QueryEvent, DbError>>,
    ) -> Result<QuerySummary, DbError>;
    /// Ejecuta una consulta en otra base de datos del mismo servidor si el motor lo permite.
    async fn query_in(
        &self,
        database: Option<&str>,
        sql: &str,
        tx: mpsc::Sender<Result<QueryEvent, DbError>>,
    ) -> Result<QuerySummary, DbError> {
        let _ = database;
        self.query(sql, tx).await
    }
    /// Ejecuta una consulta en otra base de datos y con un esquema activo.
    async fn query_in_schema(
        &self,
        database: Option<&str>,
        schema: Option<&str>,
        sql: &str,
        tx: mpsc::Sender<Result<QueryEvent, DbError>>,
    ) -> Result<QuerySummary, DbError> {
        let _ = schema;
        self.query_in(database, sql, tx).await
    }
    /// Lista las bases de datos disponibles para enlazar una consulta a otra base.
    async fn databases(&self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }
    /// Lista los esquemas de una base de datos (o de la base actual si es None).
    async fn schemas(&self, database: Option<&str>) -> Result<Vec<String>, DbError> {
        let _ = database;
        Ok(Vec::new())
    }
    /// Devuelve la definición DDL del objeto (tabla, vista, función, trigger…).
    async fn definition(&self, node: &ObjectNode) -> Result<String, DbError> {
        let _ = node;
        Err(DbError::new(
            "La definición no está disponible para este motor",
        ))
    }
    fn cancel_handle(&self) -> Option<std::sync::Arc<dyn CancelHandle>> {
        None
    }
}

/// Error de parseo/cliente para el diálogo de conexión.
pub type DbResult<T> = Result<T, DbError>;

/// Registro de historial de consultas.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Segundos Unix.
    pub ts: i64,
    pub connection: String,
    pub sql: String,
    pub ok: bool,
    pub rows: usize,
    pub elapsed_ms: u64,
}

/// Formatea milisegundos de forma legible.
pub fn format_elapsed(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.2} s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{} min {} s", secs / 60, secs % 60)
    }
}
