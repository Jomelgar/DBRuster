use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use ferro_core::{
    Capabilities, ColumnMeta, Connection, ConnectionConfig, DbError, DbResult, DriverKind,
    ObjectKind, ObjectNode, QueryEvent, QuerySummary, Value,
};
use futures_util::TryStreamExt;
use mongodb::Client;
use mongodb::bson::{Bson, Document, doc};
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::util::{encode_uri_component, send_event, text_column};

const BATCH_SIZE: usize = 500;
const DEFAULT_LIMIT: i64 = 100;
const MAX_LIMIT: i64 = 10_000;

pub struct MongoConnection {
    client: Client,
    default_db: String,
    info: String,
}

#[derive(Debug, Deserialize)]
struct MongoQuery {
    collection: String,
    #[serde(default)]
    filter: Option<serde_json::Value>,
    #[serde(default)]
    sort: Option<serde_json::Value>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    skip: Option<u64>,
}

pub async fn connect(cfg: &ConnectionConfig) -> DbResult<Arc<dyn Connection>> {
    let host = if cfg.host.is_empty() {
        "localhost"
    } else {
        cfg.host.as_str()
    };
    let port = if cfg.port == 0 { 27017 } else { cfg.port };
    let auth = if cfg.user.is_empty() {
        String::new()
    } else if cfg.password.is_empty() {
        format!("{}@", encode_uri_component(&cfg.user))
    } else {
        format!(
            "{}:{}@",
            encode_uri_component(&cfg.user),
            encode_uri_component(&cfg.password)
        )
    };
    let database = if cfg.database.is_empty() {
        String::new()
    } else {
        encode_uri_component(&cfg.database)
    };
    let uri = format!("mongodb://{auth}{host}:{port}/{database}?appName=DbRuster");
    let client = Client::with_uri_str(&uri)
        .await
        .map_err(|e| DbError::new(format!("MongoDB: {e}")))?;

    client
        .database("admin")
        .run_command(doc! { "ping": 1 })
        .await
        .map_err(|e| DbError::new(format!("MongoDB: {e}")))?;

    let mut info = "MongoDB".to_string();
    if let Ok(build_info) = client
        .database("admin")
        .run_command(doc! { "buildInfo": 1 })
        .await
        && let Some(version) = build_info.get("version").and_then(Bson::as_str)
    {
        info = format!("MongoDB {version}");
    }

    Ok(Arc::new(MongoConnection {
        client,
        default_db: cfg.database.clone(),
        info,
    }))
}

fn kind_from_path(path: &str) -> (&str, Vec<&str>) {
    let mut parts = path.split('\u{1f}');
    let head = parts.next().unwrap_or("");
    (head, parts.collect())
}

fn preview_json(db: &str, collection: &str) -> String {
    format!(
        "{{\n  \"collection\": \"{db}.{collection}\",\n  \"filter\": {{}},\n  \"limit\": 100\n}}"
    )
}

fn bson_type_name(value: &Bson) -> &'static str {
    match value {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Document(_) => "document",
        Bson::Array(_) => "array",
        Bson::Binary(_) => "binary",
        Bson::Undefined => "undefined",
        Bson::ObjectId(_) => "objectId",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::DbPointer(_) => "dbPointer",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::Symbol(_) => "symbol",
        Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
        Bson::Int32(_) => "int",
        Bson::Timestamp(_) => "timestamp",
        Bson::Int64(_) => "long",
        Bson::Decimal128(_) => "decimal",
        Bson::MinKey => "minKey",
        Bson::MaxKey => "maxKey",
    }
}

fn bson_to_value(value: Bson) -> Value {
    match value {
        Bson::Null | Bson::Undefined => Value::Null,
        Bson::Boolean(b) => Value::Bool(b),
        Bson::Int32(i) => Value::Int(i64::from(i)),
        Bson::Int64(i) => Value::Int(i),
        Bson::Double(f) => Value::Float(f),
        Bson::String(s) => Value::Text(s),
        Bson::ObjectId(id) => Value::Text(id.to_hex()),
        Bson::DateTime(dt) => {
            let millis = dt.timestamp_millis();
            match chrono::DateTime::from_timestamp_millis(millis) {
                Some(parsed) => {
                    Value::Timestamp(parsed.format("%Y-%m-%d %H:%M:%S%.3f UTC").to_string())
                }
                None => Value::Text(millis.to_string()),
            }
        }
        Bson::Binary(bin) => Value::Bytes(bin.bytes),
        Bson::Decimal128(d) => Value::Decimal(d.to_string()),
        Bson::Array(items) => Value::Array(items.into_iter().map(bson_to_value).collect()),
        Bson::Document(document) => {
            let json: serde_json::Value = Bson::Document(document).into_relaxed_extjson();
            Value::Json(json)
        }
        other => Value::Json(other.into_relaxed_extjson()),
    }
}

fn json_to_document(value: &serde_json::Value) -> DbResult<Document> {
    match value {
        serde_json::Value::Object(_) => mongodb::bson::to_document(value)
            .map_err(|e| DbError::new(format!("Filtro JSON inválido: {e}"))),
        _ => Err(DbError::new("El filtro debe ser un objeto JSON")),
    }
}

#[async_trait]
impl Connection for MongoConnection {
    fn kind(&self) -> DriverKind {
        DriverKind::Mongo
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::non_sql()
    }

    fn server_info(&self) -> String {
        self.info.clone()
    }

    async fn ping(&self) -> Result<(), DbError> {
        self.client
            .database("admin")
            .run_command(doc! { "ping": 1 })
            .await
            .map(|_| ())
            .map_err(|e| DbError::new(e.to_string()))
    }

    async fn children(&self, parent: Option<&ObjectNode>) -> Result<Vec<ObjectNode>, DbError> {
        let Some(parent) = parent else {
            let names = self
                .client
                .list_database_names()
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            let mut nodes: Vec<ObjectNode> = names
                .into_iter()
                .map(|name| ObjectNode {
                    path: format!("db\u{1f}{name}"),
                    name,
                    kind: ObjectKind::Database,
                    expandable: true,
                    detail: Some("base de datos".to_string()),
                    preview: None,
                })
                .collect();
            nodes.sort_by(|a, b| a.name.cmp(&b.name));
            return Ok(nodes);
        };

        let (head, rest) = kind_from_path(&parent.path);
        match head {
            "db" => {
                let db = rest.first().copied().unwrap_or("");
                let mut names = self
                    .client
                    .database(db)
                    .list_collection_names()
                    .await
                    .map_err(|e| DbError::new(e.to_string()))?;
                names.sort();
                Ok(names
                    .into_iter()
                    .map(|name| ObjectNode {
                        path: format!("coll\u{1f}{db}\u{1f}{name}"),
                        preview: Some(preview_json(db, &name)),
                        detail: Some("colección".to_string()),
                        name,
                        kind: ObjectKind::Collection,
                        expandable: true,
                    })
                    .collect())
            }
            "coll" => {
                let db = rest.first().copied().unwrap_or("");
                let coll = rest.get(1).copied().unwrap_or("");
                let sample = self
                    .client
                    .database(db)
                    .collection::<Document>(coll)
                    .find_one(doc! {})
                    .await
                    .map_err(|e| DbError::new(e.to_string()))?;
                let Some(document) = sample else {
                    return Ok(Vec::new());
                };
                Ok(document
                    .iter()
                    .map(|(key, value)| ObjectNode {
                        path: format!("field\u{1f}{db}\u{1f}{coll}\u{1f}{key}"),
                        name: key.clone(),
                        kind: ObjectKind::Column,
                        expandable: false,
                        detail: Some(bson_type_name(value).to_string()),
                        preview: None,
                    })
                    .collect())
            }
            _ => Ok(Vec::new()),
        }
    }

    async fn query(
        &self,
        sql: &str,
        tx: mpsc::Sender<Result<QueryEvent, DbError>>,
    ) -> Result<QuerySummary, DbError> {
        let spec: MongoQuery = serde_json::from_str(sql).map_err(|e| {
            DbError::new(format!(
                "Consulta MongoDB inválida: {e}\nUsa: {{\"collection\": \"base.coleccion\", \"filter\": {{}}, \"limit\": 100}}"
            ))
        })?;

        let (db, coll) = match spec.collection.split_once('.') {
            Some((db, coll)) => (db.to_string(), coll.to_string()),
            None if !self.default_db.is_empty() => {
                (self.default_db.clone(), spec.collection.clone())
            }
            None => {
                return Err(DbError::new(
                    "Escribe la colección como base.coleccion (p. ej. \"shop.orders\")",
                ));
            }
        };
        if db.is_empty() || coll.is_empty() {
            return Err(DbError::new("Base o colección vacía"));
        }

        let filter = match &spec.filter {
            Some(value) if !value.is_null() => json_to_document(value)?,
            _ => Document::new(),
        };
        let limit = spec.limit.unwrap_or(DEFAULT_LIMIT).clamp(0, MAX_LIMIT);

        let collection = self.client.database(&db).collection::<Document>(&coll);
        let mut find = collection.find(filter);
        if let Some(sort) = &spec.sort
            && !sort.is_null()
        {
            find = find.sort(json_to_document(sort)?);
        }
        if let Some(skip) = spec.skip {
            find = find.skip(skip);
        }
        find = find.limit(limit);
        let mut cursor = find.await.map_err(|e| DbError::new(e.to_string()))?;

        let mut documents: Vec<Document> = Vec::new();
        while let Some(document) = cursor
            .try_next()
            .await
            .map_err(|e| DbError::new(e.to_string()))?
        {
            documents.push(document);
            if documents.len() as i64 >= limit {
                break;
            }
        }

        if documents.is_empty() {
            let _ = send_event(&tx, QueryEvent::Affected(0)).await;
            return Ok(QuerySummary {
                rows_affected: Some(0),
                message: Some("0 documentos".to_string()),
            });
        }

        let mut keys: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for document in &documents {
            for key in document.keys() {
                if seen.insert(key.clone()) {
                    keys.push(key.clone());
                }
            }
        }
        let columns: Vec<ColumnMeta> = keys.iter().map(|k| text_column(k)).collect();
        if !send_event(&tx, QueryEvent::Columns(columns)).await {
            return Ok(QuerySummary::default());
        }

        let mut batch: Vec<Vec<Value>> = Vec::with_capacity(BATCH_SIZE);
        let mut total = 0usize;
        for document in documents {
            let row: Vec<Value> = keys
                .iter()
                .map(|key| {
                    document
                        .get(key)
                        .cloned()
                        .map(bson_to_value)
                        .unwrap_or(Value::Null)
                })
                .collect();
            batch.push(row);
            total += 1;
            if batch.len() >= BATCH_SIZE {
                let chunk = std::mem::take(&mut batch);
                if !send_event(&tx, QueryEvent::Rows(chunk)).await {
                    return Ok(QuerySummary {
                        rows_affected: None,
                        message: Some(format!("Cancelado tras {total} documentos")),
                    });
                }
            }
        }
        if !batch.is_empty() {
            let _ = send_event(&tx, QueryEvent::Rows(batch)).await;
        }
        Ok(QuerySummary {
            rows_affected: None,
            message: None,
        })
    }
}
