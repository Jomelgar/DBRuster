use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{Color32, FontId, Stroke};
use ferro_core::DriverKind;

use crate::theme::Palette;

const KEYWORDS: &[&str] = &[
    "ADD",
    "ALL",
    "ALTER",
    "ANALYZE",
    "AND",
    "AS",
    "ASC",
    "ATTACH",
    "AUTO_INCREMENT",
    "BEGIN",
    "BETWEEN",
    "BIGINT",
    "BOOLEAN",
    "BOTH",
    "BY",
    "CASCADE",
    "CASE",
    "CAST",
    "CHAR",
    "CHECK",
    "COALESCE",
    "COLLATE",
    "COLUMN",
    "COMMIT",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "DATABASE",
    "DATABASES",
    "DATE",
    "DECIMAL",
    "DECLARE",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DETACH",
    "DISTINCT",
    "DOUBLE",
    "DROP",
    "ELSE",
    "END",
    "ESCAPE",
    "EXCEPT",
    "EXEC",
    "EXECUTE",
    "EXISTS",
    "EXPLAIN",
    "FALSE",
    "FETCH",
    "FLOAT",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "FUNCTION",
    "GO",
    "GRANT",
    "GROUP",
    "HAVING",
    "IF",
    "ILIKE",
    "IN",
    "INDEX",
    "INNER",
    "INSERT",
    "INT",
    "INTEGER",
    "INTERSECT",
    "INTERVAL",
    "INTO",
    "IS",
    "JOIN",
    "KEY",
    "LEFT",
    "LIKE",
    "LIMIT",
    "MERGE",
    "NATURAL",
    "NOT",
    "NULL",
    "NULLS",
    "NUMERIC",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "OVER",
    "PARTITION",
    "PRAGMA",
    "PRECISION",
    "PRIMARY",
    "PROCEDURE",
    "RANGE",
    "REAL",
    "REFERENCES",
    "RENAME",
    "REPLACE",
    "RETURNING",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROW",
    "ROWS",
    "SCHEMA",
    "SELECT",
    "SERIAL",
    "SET",
    "SHOW",
    "SMALLINT",
    "TABLE",
    "TEMP",
    "TEMPORARY",
    "TEXT",
    "THEN",
    "TIME",
    "TIMESTAMP",
    "TO",
    "TOP",
    "TRANSACTION",
    "TRIGGER",
    "TRUE",
    "TRUNCATE",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USE",
    "USING",
    "VACUUM",
    "VALUES",
    "VARCHAR",
    "VIEW",
    "WHEN",
    "WHERE",
    "WITH",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Normal,
    Keyword,
    Function,
    String,
    Number,
    Comment,
    Operator,
}

fn color_for(style: Style, p: &Palette) -> Color32 {
    match style {
        Style::Normal => p.text,
        Style::Keyword => p.keyword,
        Style::Function => p.function,
        Style::String => p.string,
        Style::Number => p.number,
        Style::Comment => p.comment,
        Style::Operator => p.operator,
    }
}

fn format(style: Style, p: &Palette, font_id: &FontId) -> TextFormat {
    TextFormat {
        font_id: font_id.clone(),
        color: color_for(style, p),
        italics: style == Style::Comment,
        underline: Stroke::NONE,
        ..Default::default()
    }
}

pub fn highlight(code: &str, kind: DriverKind, p: &Palette, font_id: FontId) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;

    if !kind.is_sql() && kind != DriverKind::Mongo {
        job.append(code, 0.0, format(Style::Normal, p, &font_id));
        return job;
    }

    let sql = kind.is_sql();
    let chars: Vec<char> = code.chars().collect();
    let len = chars.len();
    let mut i = 0usize;
    let mut buffer = String::new();
    let mut buffer_style: Option<Style> = None;

    let flush = |job: &mut LayoutJob, buffer: &mut String, style: &mut Option<Style>| {
        if let Some(s) = style.take()
            && !buffer.is_empty()
        {
            let text = std::mem::take(buffer);
            job.append(&text, 0.0, format(s, p, &font_id));
        }
    };

    let push = |job: &mut LayoutJob,
                buffer: &mut String,
                buffer_style: &mut Option<Style>,
                text: &str,
                style: Style| {
        if *buffer_style != Some(style) {
            flush(job, buffer, buffer_style);
        }
        *buffer_style = Some(style);
        buffer.push_str(text);
    };

    while i < len {
        let ch = chars[i];
        let next = chars.get(i + 1).copied();

        // Comentario de línea
        if ch == '-' && next == Some('-') {
            let mut end = i + 2;
            while end < len && chars[end] != '\n' {
                end += 1;
            }
            let text: String = chars[i..end].iter().collect();
            push(
                &mut job,
                &mut buffer,
                &mut buffer_style,
                &text,
                Style::Comment,
            );
            i = end;
            continue;
        }
        // Comentario de bloque
        if ch == '/' && next == Some('*') {
            let mut end = i + 2;
            while end + 1 < len && !(chars[end] == '*' && chars[end + 1] == '/') {
                end += 1;
            }
            let end = (end + 2).min(len);
            let text: String = chars[i..end].iter().collect();
            push(
                &mut job,
                &mut buffer,
                &mut buffer_style,
                &text,
                Style::Comment,
            );
            i = end;
            continue;
        }
        // Cadenas entre comillas simples o dobles, o identificadores entre backticks/corchetes
        if ch == '\'' || ch == '"' || ch == '`' || (kind == DriverKind::SqlServer && ch == '[') {
            let closing = match ch {
                '[' => ']',
                other => other,
            };
            let start = i;
            i += 1;
            while i < len {
                let c = chars[i];
                if c == '\\' && closing != '\'' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if c == closing {
                    if closing == '\'' && chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            let text: String = chars[start..i.min(len)].iter().collect();
            push(
                &mut job,
                &mut buffer,
                &mut buffer_style,
                &text,
                Style::String,
            );
            continue;
        }
        // Números
        if ch.is_ascii_digit() || (ch == '.' && next.is_some_and(|c| c.is_ascii_digit())) {
            let start = i;
            i += 1;
            while i < len {
                let c = chars[i];
                if c.is_ascii_alphanumeric() || c == '.' {
                    if (c == 'e' || c == 'E')
                        && i + 1 < len
                        && (chars[i + 1] == '+' || chars[i + 1] == '-')
                    {
                        i += 2;
                        continue;
                    }
                    i += 1;
                } else {
                    break;
                }
            }
            let text: String = chars[start..i].iter().collect();
            push(
                &mut job,
                &mut buffer,
                &mut buffer_style,
                &text,
                Style::Number,
            );
            continue;
        }
        // Palabras
        if ch.is_alphabetic() || ch == '_' {
            let start = i;
            i += 1;
            while i < len && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let upper = word.to_ascii_uppercase();
            let mut look = i;
            while look < len && chars[look].is_whitespace() {
                look += 1;
            }
            let followed_by_paren = chars.get(look) == Some(&'(');
            let is_keyword = (sql && KEYWORDS.binary_search(&upper.as_str()).is_ok())
                || (!sql && matches!(upper.as_str(), "TRUE" | "FALSE" | "NULL"));
            let style = if is_keyword {
                Style::Keyword
            } else if followed_by_paren {
                Style::Function
            } else {
                Style::Normal
            };
            push(&mut job, &mut buffer, &mut buffer_style, &word, style);
            continue;
        }
        // Operadores y signos
        let style = if ch == '(' || ch == ')' || ch == ',' || ch == ';' || ch == '.' {
            Style::Normal
        } else {
            Style::Operator
        };
        let mut tmp = [0u8; 4];
        let s = ch.encode_utf8(&mut tmp);
        push(&mut job, &mut buffer, &mut buffer_style, s, style);
        i += 1;
    }
    flush(&mut job, &mut buffer, &mut buffer_style);
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette() -> Palette {
        Palette::dark()
    }

    #[test]
    fn keywords_sorted_for_binary_search() {
        for pair in KEYWORDS.windows(2) {
            assert!(
                pair[0] < pair[1],
                "KEYWORDS desordenado: {} >= {}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn highlights_without_losing_text() {
        let code = "SELECT id, 'hola -- mundo' AS x FROM users WHERE n > 3 -- fin\n";
        let job = highlight(code, DriverKind::Postgres, &palette(), FontId::default());
        assert_eq!(job.text, code);
        assert!(job.sections.len() > 2);
    }

    #[test]
    fn handles_unterminated_strings() {
        let code = "SELECT 'sin cerrar";
        let job = highlight(code, DriverKind::Sqlite, &palette(), FontId::default());
        assert_eq!(job.text, code);
    }

    #[test]
    fn non_sql_passthrough() {
        let code = "GET clave";
        let job = highlight(code, DriverKind::Redis, &palette(), FontId::default());
        assert_eq!(job.text, code);
        assert_eq!(job.sections.len(), 1);
    }
}
