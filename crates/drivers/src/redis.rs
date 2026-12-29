use std::sync::Arc;

use async_trait::async_trait;
use ferro_core::{
    Capabilities, ColumnMeta, Connection, ConnectionConfig, DbError, DbResult, DriverKind,
    ObjectKind, ObjectNode, QueryEvent, QuerySummary, Value,
};
use redis::aio::ConnectionManager;
use tokio::sync::{Mutex, mpsc};

use crate::util::{encode_uri_component, send_event, text_column};

const SCAN_LIMIT: usize = 200;

pub struct RedisConnection {
    conn: Mutex<ConnectionManager>,
    info: String,
}

fn build_url(cfg: &ConnectionConfig) -> String {
    let host = if cfg.host.is_empty() {
        "localhost"
    } else {
        cfg.host.as_str()
    };
    let port = if cfg.port == 0 { 6379 } else { cfg.port };
    let db: i64 = cfg.database.trim().parse().unwrap_or(0);
    let auth = if !cfg.user.is_empty() {
        if cfg.password.is_empty() {
            format!("{}@", encode_uri_component(&cfg.user))
        } else {
            format!(
                "{}:{}@",
                encode_uri_component(&cfg.user),
                encode_uri_component(&cfg.password)
            )
        }
    } else if !cfg.password.is_empty() {
        format!(":{}@", encode_uri_component(&cfg.password))
    } else {
        String::new()
    };
    format!("redis://{auth}{host}:{port}/{db}")
}

pub async fn connect(cfg: &ConnectionConfig) -> DbResult<Arc<dyn Connection>> {
    let url = build_url(cfg);
    let client =
        redis::Client::open(url.as_str()).map_err(|e| DbError::new(format!("Redis: {e}")))?;
    let mut conn = client
        .get_connection_manager()
        .await
        .map_err(|e| DbError::new(format!("Redis: {e}")))?;

    let mut info = "Redis".to_string();
    if let Ok(raw) = redis::cmd("INFO")
        .arg("server")
        .query_async::<String>(&mut conn)
        .await
        && let Some(version) = raw
            .lines()
            .find_map(|line| line.strip_prefix("redis_version:"))
    {
        info = format!("Redis {version}");
    }

    Ok(Arc::new(RedisConnection {
        conn: Mutex::new(conn),
        info,
    }))
}

fn quote_redis_arg(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| !c.is_whitespace() && c != '"' && c != '\'' && c != '\\')
    {
        arg.to_string()
    } else {
        format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

fn split_command(line: &str) -> DbResult<Vec<String>> {
    let mut args: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                } else if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch.is_whitespace() {
                    if has_token {
                        args.push(std::mem::take(&mut current));
                        has_token = false;
                    }
                } else if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    has_token = true;
                } else {
                    current.push(ch);
                    has_token = true;
                }
            }
        }
    }
    if let Some(q) = quote {
        return Err(DbError::new(format!("Falta cerrar la comilla {q}")));
    }
    if has_token {
        args.push(current);
    }
    Ok(args)
}

fn redis_to_value(value: &redis::Value) -> Value {
    match value {
        redis::Value::Nil => Value::Null,
        redis::Value::Int(i) => Value::Int(*i),
        redis::Value::BulkString(bytes) => Value::Text(String::from_utf8_lossy(bytes).into_owned()),
        redis::Value::SimpleString(s) => Value::Text(s.clone()),
        redis::Value::Okay => Value::Text("OK".to_string()),
        redis::Value::Double(f) => Value::Float(*f),
        redis::Value::Boolean(b) => Value::Bool(*b),
        redis::Value::VerbatimString { text, .. } => Value::Text(text.clone()),
        redis::Value::BigNumber(bytes) => Value::Text(String::from_utf8_lossy(bytes).into_owned()),
        redis::Value::Array(items) | redis::Value::Set(items) => {
            Value::Array(items.iter().map(redis_to_value).collect())
        }
        redis::Value::Map(pairs) => {
            let mut map = serde_json::Map::new();
            for (key, val) in pairs {
                let key_text = match redis_to_value(key) {
                    Value::Text(t) => t,
                    other => other.display(),
                };
                map.insert(key_text, redis_to_value(val).to_json());
            }
            Value::Json(serde_json::Value::Object(map))
        }
        redis::Value::Attribute { data, .. } => redis_to_value(data),
        other => Value::Text(format!("{other:?}")),
    }
}

fn preview_for_type(key: &str, key_type: &str) -> String {
    let k = quote_redis_arg(key);
    match key_type {
        "list" => format!("LRANGE {k} 0 -1"),
        "set" => format!("SMEMBERS {k}"),
        "zset" => format!("ZRANGE {k} 0 -1 WITHSCORES"),
        "hash" => format!("HGETALL {k}"),
        "stream" => format!("XRANGE {k} - + COUNT 100"),
        "string" => format!("GET {k}"),
        _ => format!("EXISTS {k}"),
    }
}

#[async_trait]
impl Connection for RedisConnection {
    fn kind(&self) -> DriverKind {
        DriverKind::Redis
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::non_sql()
    }

    fn server_info(&self) -> String {
        self.info.clone()
    }

    async fn ping(&self) -> Result<(), DbError> {
        let mut conn = self.conn.lock().await;
        redis::cmd("PING")
            .query_async::<String>(&mut *conn)
            .await
            .map(|_| ())
            .map_err(|e| DbError::new(e.to_string()))
    }

    async fn children(&self, parent: Option<&ObjectNode>) -> Result<Vec<ObjectNode>, DbError> {
        if parent.is_some() {
            return Ok(Vec::new());
        }
        let mut conn = self.conn.lock().await;
        let reply: redis::Value = redis::cmd("SCAN")
            .arg(0)
            .arg("COUNT")
            .arg(SCAN_LIMIT)
            .query_async(&mut *conn)
            .await
            .map_err(|e| DbError::new(e.to_string()))?;

        let keys: Vec<String> = match &reply {
            redis::Value::Array(parts) if parts.len() >= 2 => match &parts[1] {
                redis::Value::Array(items) => items
                    .iter()
                    .map(|item| match redis_to_value(item) {
                        Value::Text(t) => t,
                        other => other.display(),
                    })
                    .collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };

        let mut types: Vec<String> = Vec::new();
        if !keys.is_empty() {
            let mut pipe = redis::pipe();
            for key in &keys {
                pipe.cmd("TYPE").arg(key);
            }
            if let Ok(values) = pipe.query_async::<Vec<redis::Value>>(&mut *conn).await {
                for value in values {
                    types.push(match redis_to_value(&value) {
                        Value::Text(t) => t,
                        other => other.display(),
                    });
                }
            }
        }

        let mut nodes: Vec<ObjectNode> = Vec::with_capacity(keys.len());
        for (idx, key) in keys.into_iter().enumerate() {
            let key_type = types
                .get(idx)
                .cloned()
                .unwrap_or_else(|| "unknown".to_string());
            if key_type == "none" {
                continue;
            }
            nodes.push(ObjectNode {
                path: format!("key\u{1f}{key}"),
                name: key.clone(),
                kind: ObjectKind::Key,
                expandable: false,
                detail: Some(key_type.clone()),
                preview: Some(preview_for_type(&key, &key_type)),
            });
        }
        Ok(nodes)
    }

    async fn query(
        &self,
        sql: &str,
        tx: mpsc::Sender<Result<QueryEvent, DbError>>,
    ) -> Result<QuerySummary, DbError> {
        let args = split_command(sql.trim())?;
        let Some((command, rest)) = args.split_first() else {
            return Err(DbError::new(
                "Escribe un comando Redis (p. ej. GET mi_clave o SCAN 0 COUNT 100)",
            ));
        };
        let mut cmd = redis::cmd(command);
        for arg in rest {
            cmd.arg(arg);
        }
        let mut conn = self.conn.lock().await;
        let reply: redis::Value = cmd
            .query_async(&mut *conn)
            .await
            .map_err(|e| DbError::new(e.to_string()))?;
        drop(conn);

        let (columns, rows): (Vec<ColumnMeta>, Vec<Vec<Value>>) = match &reply {
            redis::Value::Array(items) if !items.is_empty() => (
                vec![text_column("result")],
                items
                    .iter()
                    .map(|item| vec![redis_to_value(item)])
                    .collect(),
            ),
            redis::Value::Array(_) => (vec![text_column("result")], Vec::new()),
            redis::Value::Set(items) => (
                vec![text_column("result")],
                items
                    .iter()
                    .map(|item| vec![redis_to_value(item)])
                    .collect(),
            ),
            redis::Value::Map(pairs) => {
                let mut rows: Vec<Vec<Value>> = Vec::with_capacity(pairs.len());
                for (key, value) in pairs {
                    rows.push(vec![redis_to_value(key), redis_to_value(value)]);
                }
                (vec![text_column("key"), text_column("value")], rows)
            }
            other => (
                vec![text_column("result")],
                vec![vec![redis_to_value(other)]],
            ),
        };

        if !send_event(&tx, QueryEvent::Columns(columns)).await {
            return Ok(QuerySummary::default());
        }
        if !rows.is_empty() {
            let _ = send_event(&tx, QueryEvent::Rows(rows)).await;
        }
        Ok(QuerySummary {
            rows_affected: None,
            message: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_commands_with_quotes() {
        let args = split_command("SET \"mi clave\" 'hola mundo'").unwrap();
        assert_eq!(args, vec!["SET", "mi clave", "hola mundo"]);
        let args = split_command("GET clave").unwrap();
        assert_eq!(args, vec!["GET", "clave"]);
        assert!(split_command("SET \"sin cerrar").is_err());
    }

    #[test]
    fn quotes_arguments_when_needed() {
        assert_eq!(quote_redis_arg("simple"), "simple");
        assert_eq!(quote_redis_arg("con espacio"), "\"con espacio\"");
        assert_eq!(quote_redis_arg("a\"b"), "\"a\\\"b\"");
    }

    #[test]
    fn builds_uris_with_and_without_auth() {
        let mut cfg = ConnectionConfig::new("r", DriverKind::Redis);
        assert_eq!(build_url(&cfg), "redis://localhost:6379/0");
        cfg.password = "se creto".into();
        cfg.database = "2".into();
        assert_eq!(build_url(&cfg), "redis://:se%20creto@localhost:6379/2");
    }
}
