//! Motor de autocompletado del editor: palabras clave, tablas, columnas,
//! colecciones y comandos según el contexto del cursor.

use ferro_core::DriverKind;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CompletionKind {
    Keyword,
    Table,
    Column,
    Function,
    Field,
    Type,
}

#[derive(Clone, Debug)]
pub struct CompletionItem {
    pub label: String,
    pub insert: String,
    pub kind: CompletionKind,
    pub detail: String,
}

#[derive(Clone, Debug, Default)]
pub struct SchemaIndex {
    pub tables: Vec<String>,
    pub columns: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct Completion {
    /// Índice de carácter donde empieza el texto a reemplazar.
    pub start: usize,
    /// Índice de carácter donde termina (posición del cursor al calcular).
    pub end: usize,
    pub items: Vec<CompletionItem>,
    pub selected: usize,
}

const SQL_KEYWORDS: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "INSERT",
    "INTO",
    "VALUES",
    "UPDATE",
    "SET",
    "DELETE",
    "CREATE",
    "TABLE",
    "ALTER",
    "DROP",
    "INDEX",
    "VIEW",
    "JOIN",
    "LEFT",
    "RIGHT",
    "INNER",
    "OUTER",
    "FULL",
    "CROSS",
    "ON",
    "AND",
    "OR",
    "NOT",
    "NULL",
    "IS",
    "IN",
    "LIKE",
    "ILIKE",
    "BETWEEN",
    "EXISTS",
    "ORDER",
    "BY",
    "GROUP",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "TOP",
    "DISTINCT",
    "UNION",
    "ALL",
    "AS",
    "ASC",
    "DESC",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "TRANSACTION",
    "PRIMARY",
    "KEY",
    "FOREIGN",
    "REFERENCES",
    "CONSTRAINT",
    "UNIQUE",
    "DEFAULT",
    "CHECK",
    "WITH",
    "RETURNING",
    "EXPLAIN",
    "ANALYZE",
    "TRUNCATE",
    "SHOW",
    "USE",
    "DATABASE",
    "DATABASES",
    "GRANT",
    "REVOKE",
    "CASCADE",
    "IF",
    "PRAGMA",
    "VACUUM",
];

const SQL_FUNCTIONS: &[&str] = &[
    "COUNT",
    "SUM",
    "AVG",
    "MIN",
    "MAX",
    "COALESCE",
    "NULLIF",
    "LOWER",
    "UPPER",
    "LENGTH",
    "SUBSTRING",
    "ROUND",
    "ABS",
    "TRIM",
    "CONCAT",
    "NOW",
    "CURRENT_TIMESTAMP",
    "CURRENT_DATE",
];

const SQL_TYPES: &[&str] = &[
    "INT",
    "INTEGER",
    "BIGINT",
    "SMALLINT",
    "SERIAL",
    "BIGSERIAL",
    "DECIMAL",
    "NUMERIC",
    "REAL",
    "DOUBLE",
    "DOUBLE PRECISION",
    "FLOAT",
    "BOOLEAN",
    "BOOL",
    "CHAR",
    "VARCHAR",
    "TEXT",
    "CHARACTER VARYING",
    "DATE",
    "TIME",
    "TIMESTAMP",
    "TIMESTAMPTZ",
    "INTERVAL",
    "UUID",
    "JSON",
    "JSONB",
    "BYTEA",
    "BLOB",
    "ENUM",
    "BIT",
    "MONEY",
    "TINYINT",
    "MEDIUMINT",
    "DATETIME",
    "UNIQUEIDENTIFIER",
    "NVARCHAR",
    "NTEXT",
];

const REDIS_COMMANDS: &[&str] = &[
    "GET",
    "SET",
    "DEL",
    "EXISTS",
    "KEYS",
    "SCAN",
    "TYPE",
    "TTL",
    "EXPIRE",
    "INCR",
    "DECR",
    "MGET",
    "MSET",
    "APPEND",
    "STRLEN",
    "LPUSH",
    "LPOP",
    "RPUSH",
    "LRANGE",
    "LLEN",
    "SADD",
    "SMEMBERS",
    "SISMEMBER",
    "SREM",
    "HSET",
    "HGET",
    "HGETALL",
    "HDEL",
    "HLEN",
    "ZADD",
    "ZRANGE",
    "ZRANGEBYSCORE",
    "ZREM",
    "XADD",
    "XRANGE",
    "XLEN",
    "PING",
    "INFO",
    "DBSIZE",
    "FLUSHDB",
    "FLUSHALL",
    "SELECT",
];

const MONGO_FIELDS: &[&str] = &[
    "collection",
    "filter",
    "sort",
    "limit",
    "skip",
    "projection",
    "maxTimeMS",
];

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Extrae el token que se está escribiendo y, si va calificado (`tabla.col`),
/// el nombre de la tabla que lo precede.
fn extract_token(before: &[char]) -> (Option<String>, String) {
    let mut end = before.len();
    while end > 0 && is_ident_char(before[end - 1]) {
        end -= 1;
    }
    let token: String = before[end..].iter().collect();

    // ¿Hay un '.' justo antes del token (o justo antes del cursor)?
    if end > 0 && before[end - 1] == '.' {
        let mut table_start = end - 1;
        while table_start > 0 && is_ident_char(before[table_start - 1]) {
            table_start -= 1;
        }
        if table_start < end - 1 {
            let table: String = before[table_start..end - 1].iter().collect();
            return (Some(table), token);
        }
    }
    (None, token)
}

fn matches(label: &str, token: &str) -> bool {
    token.is_empty() || label.to_lowercase().starts_with(&token.to_lowercase())
}

fn exact_match(label: &str, token: &str) -> bool {
    !token.is_empty() && label.eq_ignore_ascii_case(token)
}

fn push_item(
    items: &mut Vec<CompletionItem>,
    label: String,
    insert: String,
    kind: CompletionKind,
    detail: String,
    token: &str,
) {
    if exact_match(&label, token) {
        return;
    }
    if matches(&label, token) {
        items.push(CompletionItem {
            label,
            insert,
            kind,
            detail,
        });
    }
}

/// Devuelve las sugerencias para la posición del cursor, o `None` si no hay nada.
pub fn compute(
    code: &str,
    cursor_char: usize,
    schema: &SchemaIndex,
    kind: DriverKind,
) -> Option<Completion> {
    let chars: Vec<char> = code.chars().collect();
    let pos = cursor_char.min(chars.len());
    let before: Vec<char> = chars[..pos].to_vec();
    let (table_ctx, token) = extract_token(&before);

    // Si el cursor no está escribiendo nada ni tras un '.', no mostrar popup.
    let after_dot = before.last().copied() == Some('.');
    if token.is_empty() && table_ctx.is_none() && !after_dot {
        return None;
    }

    let mut items: Vec<CompletionItem> = Vec::new();

    if let Some(table) = table_ctx {
        let lower_table = table.to_lowercase();
        for (t, col) in &schema.columns {
            if t.to_lowercase() == lower_table && matches(col, &token) && !exact_match(col, &token)
            {
                items.push(CompletionItem {
                    label: col.clone(),
                    insert: col.clone(),
                    kind: CompletionKind::Column,
                    detail: format!("columna · {t}"),
                });
            }
        }
    } else {
        if kind.is_sql() {
            for kw in SQL_KEYWORDS {
                push_item(
                    &mut items,
                    (*kw).to_string(),
                    format!("{kw} "),
                    CompletionKind::Keyword,
                    "palabra clave".to_string(),
                    &token,
                );
            }
            for func in SQL_FUNCTIONS {
                push_item(
                    &mut items,
                    (*func).to_string(),
                    format!("{func}("),
                    CompletionKind::Function,
                    "función".to_string(),
                    &token,
                );
            }
            for data_type in SQL_TYPES {
                push_item(
                    &mut items,
                    (*data_type).to_string(),
                    format!("{data_type} "),
                    CompletionKind::Type,
                    "tipo de dato".to_string(),
                    &token,
                );
            }
        } else if kind == DriverKind::Redis {
            for cmd in REDIS_COMMANDS {
                push_item(
                    &mut items,
                    (*cmd).to_string(),
                    format!("{cmd} "),
                    CompletionKind::Keyword,
                    "comando".to_string(),
                    &token,
                );
            }
        } else if kind == DriverKind::Mongo {
            for field in MONGO_FIELDS {
                push_item(
                    &mut items,
                    (*field).to_string(),
                    (*field).to_string(),
                    CompletionKind::Field,
                    "campo".to_string(),
                    &token,
                );
            }
        }

        for table in &schema.tables {
            push_item(
                &mut items,
                table.clone(),
                table.clone(),
                CompletionKind::Table,
                "tabla / colección".to_string(),
                &token,
            );
        }
        if kind.is_sql() {
            let mut seen = std::collections::HashSet::new();
            for (table, col) in &schema.columns {
                if seen.insert(col.to_lowercase()) {
                    push_item(
                        &mut items,
                        col.clone(),
                        col.clone(),
                        CompletionKind::Column,
                        format!("columna · {table}"),
                        &token,
                    );
                }
            }
        }
    }

    if items.is_empty() {
        return None;
    }

    // Deduplicar por texto de inserción y limitar.
    let mut seen = std::collections::HashSet::new();
    items.retain(|item| seen.insert(item.insert.clone()));
    items.truncate(40);

    Some(Completion {
        start: pos - token.chars().count(),
        end: pos,
        items,
        selected: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> SchemaIndex {
        SchemaIndex {
            tables: vec!["users".to_string(), "orders".to_string()],
            columns: vec![
                ("users".to_string(), "id".to_string()),
                ("users".to_string(), "email".to_string()),
                ("orders".to_string(), "total".to_string()),
            ],
        }
    }

    #[test]
    fn suggests_keywords_on_prefix() {
        let c = compute(
            "SELECT * FROM t WHERE in",
            24,
            &schema(),
            DriverKind::Postgres,
        )
        .unwrap();
        assert!(
            c.items
                .iter()
                .any(|i| i.insert == "INSERT " || i.insert == "INTO ")
        );
    }

    #[test]
    fn suggests_columns_after_dot() {
        let c = compute("SELECT users.", 13, &schema(), DriverKind::Postgres).unwrap();
        assert!(c.items.iter().any(|i| i.label == "id"));
        assert!(c.items.iter().any(|i| i.label == "email"));
    }

    #[test]
    fn no_popup_when_not_typing() {
        assert!(compute("SELECT 1", 8, &schema(), DriverKind::Postgres).is_none());
    }

    #[test]
    fn redis_commands() {
        let c = compute("G", 1, &schema(), DriverKind::Redis).unwrap();
        assert!(c.items.iter().any(|i| i.insert == "GET "));
    }
}
