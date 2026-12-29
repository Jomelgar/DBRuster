use ferro_core::DriverKind;
use sqlparser::dialect::{
    Dialect, MsSqlDialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect,
};
use sqlparser::parser::ParserError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub message: String,
    /// Línea 1-based.
    pub line: usize,
    /// Columna 1-based (en caracteres).
    pub column: usize,
    /// Índice de carácter inicial (inclusive).
    pub start: usize,
    /// Índice de carácter final (exclusivo).
    pub end: usize,
}

impl Diagnostic {
    pub fn error(message: impl Into<String>, line: usize, column: usize, start: usize, end: usize) -> Self {
        Self {
            severity: Severity::Error,
            message: message.into(),
            line: line.max(1),
            column: column.max(1),
            start,
            end: end.max(start),
        }
    }
}

/// Valida la sintaxis del texto según el motor y devuelve diagnósticos con
/// posiciones en índices de carácter (no bytes).
pub fn validate(kind: DriverKind, text: &str) -> Vec<Diagnostic> {
    match kind {
        DriverKind::Mongo => validate_mongo(text),
        DriverKind::Redis => validate_redis(text),
        DriverKind::Postgres => validate_sql(text, &PostgreSqlDialect {}),
        DriverKind::MySql => validate_sql(text, &MySqlDialect {}),
        DriverKind::Sqlite => validate_sql(text, &SQLiteDialect {}),
        DriverKind::SqlServer => validate_sql(text, &MsSqlDialect {}),
    }
}

fn validate_sql(text: &str, dialect: &dyn Dialect) -> Vec<Diagnostic> {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return Vec::new();
    }
    // Comandos de consola (psql `\dt`, meta comandos de sqlite/mysql) no son SQL.
    if trimmed.starts_with('\\') || (trimmed.starts_with('.') && !trimmed.starts_with("..")) {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    match sqlparser::parser::Parser::parse_sql(dialect, text) {
        Ok(_) => Vec::new(),
        Err(err) => {
            let raw = match &err {
                ParserError::TokenizerError(msg) | ParserError::ParserError(msg) => msg.as_str(),
                ParserError::RecursionLimitExceeded => {
                    return vec![Diagnostic::error(
                        "La consulta está demasiado anidada.",
                        1,
                        1,
                        0,
                        chars.len(),
                    )];
                }
            };
            let (message, location) = split_location(raw);
            let translated = humanize_sql(&message);
            let (line, column) = location.unwrap_or_else(|| {
                let (l, c) = offset_to_line_col(&chars, chars.len());
                (l, c)
            });
            let offset = line_col_to_offset(&chars, line, column);
            let (start, end) = expand_token(&chars, offset);
            let (line, column) = offset_to_line_col(&chars, start);
            vec![Diagnostic::error(translated, line, column, start, end)]
        }
    }
}

fn split_location(message: &str) -> (String, Option<(usize, usize)>) {
    let Some(pos) = message.rfind(" at Line: ") else {
        return (message.trim().to_string(), None);
    };
    let head = message[..pos].trim().to_string();
    let suffix = &message[pos + " at Line: ".len()..];
    let mut parts = suffix.split(", Column: ");
    let line = parts.next().and_then(|v| v.trim().parse::<usize>().ok());
    let column = parts.next().and_then(|v| v.trim().parse::<usize>().ok());
    match (line, column) {
        (Some(line), Some(column)) => (head, Some((line, column))),
        _ => (message.trim().to_string(), None),
    }
}

fn humanize_sql(raw: &str) -> String {
    let msg = raw.trim().trim_end_matches('.').trim();
    if let Some(rest) = msg.strip_prefix("Expected: ") {
        if let Some((expected, found)) = rest.split_once(", found: ") {
            let expected = clean_expected(expected);
            let found = found.trim();
            if found.is_empty() {
                return format!("Se esperaba {expected}, pero la consulta terminó antes.");
            }
            if found == "EOF" {
                return format!("Se esperaba {expected} y se llegó al final de la consulta.");
            }
            return format!("Se esperaba {expected} y se encontró «{found}».");
        }
        return format!("Se esperaba {}.", rest.trim());
    }
    if let Some(rest) = msg.strip_prefix("Expected ") {
        return format!("Se esperaba {}.", rest.trim());
    }
    let lower = msg.to_ascii_lowercase();
    if lower.contains("unterminated string literal") {
        return "Literal de cadena sin cerrar: falta una comilla.".to_string();
    }
    if lower.contains("unterminated quoted identifier") {
        return "Identificador entre comillas sin cerrar.".to_string();
    }
    if let Some(rest) = msg.strip_prefix("Expected close delimiter") {
        return format!("Falta el delimitador de cierre {}.", rest.trim());
    }
    if let Some(rest) = msg.strip_prefix("Unexpected character ") {
        return format!("Carácter inesperado {}.", rest.trim());
    }
    if lower.starts_with("unterminated") {
        return format!("Elemento sin cerrar: {}.", msg);
    }
    if lower.contains("recursion limit") {
        return "La consulta está demasiado anidada.".to_string();
    }
    if msg.is_empty() {
        "Error de sintaxis SQL.".to_string()
    } else {
        format!("Error de sintaxis: {msg}.")
    }
}

fn clean_expected(expected: &str) -> String {
    let e = expected.trim();
    let e = e.strip_prefix("one of ").unwrap_or(e);
    let e = e.trim_matches(|c| c == '[' || c == ']');
    if e.is_empty() {
        "otro elemento".to_string()
    } else {
        format!("«{e}»")
    }
}

fn validate_mongo(text: &str) -> Vec<Diagnostic> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(value) => {
            let mut out = Vec::new();
            match value.as_object() {
                Some(obj) => {
                    if !obj.contains_key("collection") {
                        let (line, column, start, end) =
                            find_word(&chars, "collection").unwrap_or((1, 1, 0, 0));
                        out.push(Diagnostic::error(
                            "Falta el campo \"collection\" en la consulta MongoDB.",
                            line,
                            column,
                            start,
                            end,
                        ));
                    }
                }
                None => {
                    out.push(Diagnostic::error(
                        "La consulta MongoDB debe ser un objeto JSON, por ejemplo {\"collection\": \"db.coleccion\"}.",
                        1,
                        1,
                        0,
                        chars.len(),
                    ));
                }
            }
            out
        }
        Err(err) => {
            let line = err.line().max(1);
            let column = err.column().max(1);
            let message = humanize_json(&err);
            let offset = line_col_to_offset(&chars, line, column);
            let (start, end) = expand_token(&chars, offset);
            let (line, column) = offset_to_line_col(&chars, start);
            vec![Diagnostic::error(message, line, column, start, end)]
        }
    }
}

fn humanize_json(err: &serde_json::Error) -> String {
    let raw = err.to_string();
    let lower = raw.to_ascii_lowercase();
    if lower.contains("key must be a string") {
        return "La clave debe ser una cadena de texto entre comillas.".to_string();
    }
    if lower.contains("expected value") {
        return "Se esperaba un valor JSON válido.".to_string();
    }
    if lower.contains("trailing comma") {
        return "Coma final no permitida en JSON.".to_string();
    }
    if lower.contains("eof while parsing") {
        return "El JSON terminó de forma inesperada; revisa llaves y comillas.".to_string();
    }
    if lower.contains("expected `:`") || lower.contains("expected ':'") {
        return "Se esperaba ':' después de la clave.".to_string();
    }
    if lower.contains("expected `,`") || lower.contains("expected ','") {
        return "Se esperaba ',' entre elementos.".to_string();
    }
    let clean = raw
        .split(" at line ")
        .next()
        .unwrap_or(raw.as_str())
        .trim();
    if clean.is_empty() {
        "JSON inválido.".to_string()
    } else {
        format!("JSON inválido: {clean}.")
    }
}

fn validate_redis(text: &str) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut quote: Option<char> = None;
    let mut quote_start = 0usize;
    let mut escaped = false;
    for (idx, &ch) in chars.iter().enumerate() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && q == '"' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
            quote_start = idx;
        }
    }
    if let Some(q) = quote {
        let (line, column) = offset_to_line_col(&chars, quote_start);
        let message = if q == '"' {
            "Comilla doble sin cerrar en el comando Redis."
        } else {
            "Comilla simple sin cerrar en el comando Redis."
        };
        out.push(Diagnostic::error(
            message,
            line,
            column,
            quote_start,
            quote_start + 1,
        ));
    }
    out
}

fn find_word(chars: &[char], word: &str) -> Option<(usize, usize, usize, usize)> {
    let needle: Vec<char> = word.chars().collect();
    if needle.is_empty() || chars.len() < needle.len() {
        return None;
    }
    let start = chars.windows(needle.len()).position(|w| w == needle)?;
    let (line, column) = offset_to_line_col(chars, start);
    Some((line, column, start, start + needle.len()))
}

fn offset_to_line_col(chars: &[char], offset: usize) -> (usize, usize) {
    let mut line = 1usize;
    let mut column = 1usize;
    for &ch in chars.iter().take(offset.min(chars.len())) {
        if ch == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    (line, column)
}

fn line_col_to_offset(chars: &[char], line: usize, column: usize) -> usize {
    let mut current_line = 1usize;
    let mut idx = 0usize;
    while idx < chars.len() && current_line < line {
        if chars[idx] == '\n' {
            current_line += 1;
        }
        idx += 1;
    }
    if current_line != line {
        return chars.len();
    }
    let start_of_line = idx;
    let target = start_of_line + column.saturating_sub(1);
    let mut end_of_line = start_of_line;
    while end_of_line < chars.len() && chars[end_of_line] != '\n' {
        end_of_line += 1;
    }
    target.min(end_of_line)
}

/// Expande la posición al token (palabra, identificador o signo) que empieza ahí.
fn expand_token(chars: &[char], offset: usize) -> (usize, usize) {
    if chars.is_empty() {
        return (0, 0);
    }
    if offset >= chars.len() {
        return (chars.len(), chars.len());
    }
    let mut idx = offset;
    if chars[idx].is_whitespace() {
        while idx < chars.len() && chars[idx].is_whitespace() {
            idx += 1;
        }
        if idx >= chars.len() {
            return (chars.len(), chars.len());
        }
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    if chars[idx] == '"' || chars[idx] == '\'' || chars[idx] == '`' {
        let q = chars[idx];
        let mut end = idx + 1;
        while end < chars.len() && chars[end] != q && chars[end] != '\n' {
            end += 1;
        }
        if end < chars.len() && chars[end] == q {
            end += 1;
        }
        return (idx, end);
    }
    if is_word(chars[idx]) {
        let mut start = idx;
        while start > 0 && (is_word(chars[start - 1]) || chars[start - 1] == '.') {
            start -= 1;
        }
        let mut end = idx + 1;
        while end < chars.len() && (is_word(chars[end]) || chars[end] == '.') {
            end += 1;
        }
        return (start, end);
    }
    (idx, idx + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valida_sql_valido() {
        assert!(validate(DriverKind::Postgres, "SELECT id, name FROM users;").is_empty());
    }

    #[test]
    fn ubica_palabra_erronea() {
        let diags = validate(DriverKind::Postgres, "SELEC id FROM users;");
        assert_eq!(diags.len(), 1);
        let d = &diags[0];
        assert_eq!(d.line, 1);
        assert_eq!(d.column, 1);
        let chars: Vec<char> = "SELEC id FROM users;".chars().collect();
        assert_eq!(chars[d.start..d.end].iter().collect::<String>(), "SELEC");
        assert!(d.message.contains("SELEC"));
    }

    #[test]
    fn ubica_error_en_segunda_linea() {
        let sql = "SELECT id\nFROM users\nWHERE id = ;";
        let diags = validate(DriverKind::Sqlite, sql);
        assert_eq!(diags.len(), 1);
        let d = &diags[0];
        assert_eq!(d.line, 3);
        let chars: Vec<char> = sql.chars().collect();
        assert_eq!(chars[d.start..d.end].iter().collect::<String>(), ";");
    }

    #[test]
    fn valida_json_mongo() {
        assert!(validate(DriverKind::Mongo, "{\"collection\": \"db.c\"}").is_empty());
        let diags = validate(DriverKind::Mongo, "{\"collection\": \"db.c\",}");
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].line, 1);
    }

    #[test]
    fn ubica_error_al_final() {
        let sql = "SELECT * FROM users WHERE";
        let diags = validate(DriverKind::Postgres, sql);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].start, sql.chars().count());
        assert!(diags[0].message.to_lowercase().contains("final")
            || diags[0].message.to_lowercase().contains("esperaba"));
    }

    #[test]
    fn valida_comillas_redis() {
        assert!(validate(DriverKind::Redis, "SET k \"v\"").is_empty());
        let diags = validate(DriverKind::Redis, "SET k \"v");
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].start, 6);
    }
}
