//! Finds the statement at the caret, for "run statement at cursor".
//!
//! The splitter is taken from Kestrel
//! (<https://github.com/sequester0/kestrel>, MIT/Apache-2.0). Semicolons,
//! T-SQL `GO` batches and blank-line-separated statements are split, while
//! strings, quoted identifiers and comments are respected. It does not know
//! procedural blocks such as `BEGIN … END` outside quotes.

use crate::sql_snippets::SqlDialect;

#[derive(Debug, Clone, Copy)]
struct Statement {
    /// Trimmed raw segment including its trailing `;` when present.
    raw_start: usize,
    raw_end: usize,
    /// SQL content with surrounding whitespace, leading comments and a single
    /// trailing `;` removed.
    sql_start: usize,
    sql_end: usize,
}

/// Keywords that begin a new top-level statement after a blank line when the
/// preceding statement was not terminated by `;`.
const STATEMENT_KEYWORDS: &[&str] = &[
    "SELECT", "WITH", "INSERT", "UPDATE", "DELETE", "MERGE", "CREATE", "ALTER", "DROP", "TRUNCATE",
    "EXEC", "EXECUTE", "EXPLAIN", "SHOW", "VALUES", "TABLE", "DECLARE", "SET",
];

fn clamp_down(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn trim_ws_bounds(text: &str, start: usize, end: usize) -> (usize, usize) {
    let slice = &text[start..end];
    let trimmed_start = slice.trim_start();
    let leading = slice.len() - trimmed_start.len();
    let trimmed = trimmed_start.trim_end();
    (start + leading, start + leading + trimmed.len())
}

fn trim_ws_end(text: &str, start: usize, end: usize) -> usize {
    let slice = &text[start..end];
    start + slice.trim_end().len()
}

fn starts_with_keyword(text: &str, position: usize, end: usize, keywords: &[&str]) -> bool {
    if position >= end || !text.is_char_boundary(position) || !text.is_char_boundary(end) {
        return false;
    }
    let slice = &text[position..end];
    let bytes = slice.as_bytes();
    keywords.iter().any(|keyword| {
        let keyword = keyword.as_bytes();
        if bytes.len() < keyword.len() || !bytes[..keyword.len()].eq_ignore_ascii_case(keyword) {
            return false;
        }
        match bytes.get(keyword.len()) {
            Some(next) => !(next.is_ascii_alphanumeric() || *next == b'_'),
            None => true,
        }
    })
}

fn skip_line_comment(bytes: &[u8], start: usize, end: usize) -> usize {
    let mut index = start + 2;
    while index < end && bytes[index] != b'\n' {
        index += 1;
    }
    index
}

fn skip_block_comment(bytes: &[u8], start: usize, end: usize) -> usize {
    let mut index = start + 2;
    let mut depth = 1usize;
    while index < end {
        if index + 1 < end && bytes[index] == b'/' && bytes[index + 1] == b'*' {
            depth += 1;
            index += 2;
        } else if index + 1 < end && bytes[index] == b'*' && bytes[index + 1] == b'/' {
            depth -= 1;
            index += 2;
            if depth == 0 {
                return index;
            }
        } else {
            index += 1;
        }
    }
    end
}

fn skip_quoted(bytes: &[u8], start: usize, end: usize, quote: u8) -> usize {
    let mut index = start + 1;
    while index < end {
        if bytes[index] == quote {
            if index + 1 < end && bytes[index + 1] == quote {
                index += 2;
                continue;
            }
            return index + 1;
        }
        index += 1;
    }
    end
}

fn skip_bracket_identifier(bytes: &[u8], start: usize, end: usize) -> usize {
    let mut index = start + 1;
    while index < end {
        if bytes[index] == b']' {
            if index + 1 < end && bytes[index + 1] == b']' {
                index += 2;
                continue;
            }
            return index + 1;
        }
        index += 1;
    }
    end
}

fn skip_dollar_quoted(bytes: &[u8], start: usize, end: usize) -> Option<usize> {
    if start >= end || bytes[start] != b'$' {
        return None;
    }
    // A `$` straight after a name belongs to it (`a$$`), and opens no quote.
    let in_name = start.checked_sub(1).is_some_and(|before| {
        let byte = bytes[before];
        byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' || !byte.is_ascii()
    });
    if in_name {
        return None;
    }
    let mut tag_end = start + 1;
    if tag_end < end && bytes[tag_end] == b'$' {
        // `$$` empty tag.
    } else {
        if tag_end >= end {
            return None;
        }
        if !(bytes[tag_end].is_ascii_alphabetic() || bytes[tag_end] == b'_') {
            return None;
        }
        tag_end += 1;
        while tag_end < end && (bytes[tag_end].is_ascii_alphanumeric() || bytes[tag_end] == b'_') {
            tag_end += 1;
        }
        if tag_end >= end || bytes[tag_end] != b'$' {
            return None;
        }
    }
    let delimiter_end = tag_end + 1;
    let delimiter = &bytes[start..delimiter_end];
    let mut index = delimiter_end;
    while index + delimiter.len() <= end {
        if &bytes[index..index + delimiter.len()] == delimiter {
            return Some(index + delimiter.len());
        }
        index += 1;
    }
    Some(end)
}

/// Returns the index after a string literal/comment starting at `index`, or
/// `None` when the byte begins ordinary SQL code.
fn skip_non_code(bytes: &[u8], index: usize, end: usize, dialect: SqlDialect) -> Option<usize> {
    if index >= end {
        return None;
    }
    match bytes[index] {
        b'\'' => Some(skip_quoted(bytes, index, end, b'\'')),
        b'"' => Some(skip_quoted(bytes, index, end, b'"')),
        b'[' if dialect == SqlDialect::TSql => Some(skip_bracket_identifier(bytes, index, end)),
        b'$' if dialect == SqlDialect::Postgres => skip_dollar_quoted(bytes, index, end),
        b'-' if index + 1 < end && bytes[index + 1] == b'-' => {
            Some(skip_line_comment(bytes, index, end))
        }
        b'/' if index + 1 < end && bytes[index + 1] == b'*' => {
            Some(skip_block_comment(bytes, index, end))
        }
        _ => None,
    }
}

/// Skips whitespace and leading comments, returning the first code byte offset.
fn skip_ws_and_comments(bytes: &[u8], start: usize, end: usize) -> usize {
    let mut index = start;
    while index < end {
        if bytes[index].is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if index + 1 < end && bytes[index] == b'-' && bytes[index + 1] == b'-' {
            index = skip_line_comment(bytes, index, end);
            continue;
        }
        if index + 1 < end && bytes[index] == b'/' && bytes[index + 1] == b'*' {
            index = skip_block_comment(bytes, index, end);
            continue;
        }
        break;
    }
    index
}

fn push_statement(
    full_sql: &str,
    chunk_start: usize,
    chunk_end: usize,
    statements: &mut Vec<Statement>,
) {
    if chunk_start >= chunk_end {
        return;
    }
    let (raw_start, raw_end) = trim_ws_bounds(full_sql, chunk_start, chunk_end);
    if raw_start >= raw_end {
        return;
    }
    let bytes = full_sql.as_bytes();
    let mut sql_end = raw_end;
    if bytes[raw_end - 1] == b';' {
        sql_end = trim_ws_end(full_sql, raw_start, raw_end - 1);
    }
    if sql_end <= raw_start {
        return;
    }
    let sql_start = skip_ws_and_comments(bytes, raw_start, sql_end);
    if sql_start >= sql_end {
        // Comment-only segment.
        return;
    }
    statements.push(Statement {
        raw_start,
        raw_end,
        sql_start,
        sql_end,
    });
}

fn split_statements(full_sql: &str, dialect: SqlDialect, blank_lines: bool) -> Vec<Statement> {
    let bytes = full_sql.as_bytes();
    let len = bytes.len();
    let mut statements = Vec::new();
    let mut chunk_start = 0usize;
    let mut index = 0usize;
    let mut paren_depth = 0usize;

    while index < len {
        if dialect == SqlDialect::TSql
            && paren_depth == 0
            && (index == 0 || bytes[index - 1] == b'\n')
        {
            let line_end = bytes[index..]
                .iter()
                .position(|&byte| byte == b'\n')
                .map_or(len, |offset| index + offset);
            if full_sql[index..line_end].trim().eq_ignore_ascii_case("GO") {
                push_statement(full_sql, chunk_start, index, &mut statements);
                let next = if line_end < len { line_end + 1 } else { len };
                chunk_start = next;
                index = next;
                continue;
            }
        }

        if let Some(next) = skip_non_code(bytes, index, len, dialect) {
            index = next;
            continue;
        }

        match bytes[index] {
            b'(' => {
                paren_depth += 1;
                index += 1;
            }
            b')' => {
                paren_depth = paren_depth.saturating_sub(1);
                index += 1;
            }
            b';' if paren_depth == 0 => {
                push_statement(full_sql, chunk_start, index + 1, &mut statements);
                chunk_start = index + 1;
                index += 1;
            }
            b'\n' if blank_lines && paren_depth == 0 => {
                let mut lookahead = index + 1;
                let mut newlines = 1usize;
                while lookahead < len && matches!(bytes[lookahead], b' ' | b'\t' | b'\r' | b'\n') {
                    if bytes[lookahead] == b'\n' {
                        newlines += 1;
                    }
                    lookahead += 1;
                }
                if newlines >= 2
                    && lookahead < len
                    && starts_with_keyword(full_sql, lookahead, len, STATEMENT_KEYWORDS)
                {
                    push_statement(full_sql, chunk_start, index, &mut statements);
                    chunk_start = lookahead;
                    index = lookahead;
                } else {
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }

    if chunk_start < len {
        push_statement(full_sql, chunk_start, len, &mut statements);
    }
    statements
}

fn pick_statement(statements: &[Statement], caret: usize) -> Option<Statement> {
    if let Some(statement) = statements
        .iter()
        .find(|statement| statement.raw_start <= caret && caret <= statement.raw_end)
    {
        return Some(*statement);
    }
    if let Some(statement) = statements
        .iter()
        .rev()
        .find(|statement| statement.raw_end <= caret)
    {
        return Some(*statement);
    }
    statements.first().copied()
}

/// The statement the caret is in, or the one just before it, without its
/// trailing `;`. `None` when there is no statement at all.
pub(crate) fn statement_at(sql: &str, caret: usize, dialect: SqlDialect) -> Option<&str> {
    let statements = split_statements(sql, dialect, true);
    let statement = pick_statement(&statements, clamp_down(sql, caret))?;
    Some(&sql[statement.sql_start..statement.sql_end])
}

/// Words that open a block whose own semicolons must not split it. A column
/// by one of these names only means the script runs as one piece.
const BLOCK_KEYWORDS: &[&str] = &[
    "BEGIN",
    "DECLARE",
    "PROCEDURE",
    "PROC",
    "FUNCTION",
    "TRIGGER",
];

fn has_block(sql: &str, dialect: SqlDialect) -> bool {
    let bytes = sql.as_bytes();
    let mut index = 0;
    let mut word = String::new();
    while index < bytes.len() {
        let next = skip_non_code(bytes, index, bytes.len(), dialect);
        let byte = bytes[index];
        if next.is_none() && (byte.is_ascii_alphanumeric() || byte == b'_') {
            word.push(byte.to_ascii_uppercase() as char);
        } else {
            if BLOCK_KEYWORDS.contains(&word.as_str()) {
                return true;
            }
            word.clear();
        }
        index = next.unwrap_or(index + 1);
    }
    BLOCK_KEYWORDS.contains(&word.as_str())
}

/// The statements to run one after another, for one result each. Unlike
/// [`statement_at`] this splits only on `;` and `GO`: cutting a script at a
/// blank line could run half of a statement. A script with a procedural block
/// is left whole.
pub(crate) fn script_statements(sql: &str, dialect: SqlDialect) -> Vec<String> {
    let statements: Vec<String> = if has_block(sql, dialect) {
        Vec::new()
    } else {
        split_statements(sql, dialect, false)
            .into_iter()
            .map(|statement| sql[statement.sql_start..statement.sql_end].to_string())
            .collect()
    };
    if statements.len() > 1 {
        statements
    } else {
        vec![sql.to_string()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(sql: &str, marker: &str) -> Option<String> {
        let caret = sql.find(marker).expect("marker");
        statement_at(sql, caret, SqlDialect::Postgres).map(str::to_string)
    }

    #[test]
    fn picks_the_statement_under_the_caret() {
        let sql = "select 1;\nselect 2;\nselect 3;";
        assert_eq!(at(sql, "2").as_deref(), Some("select 2"));
        assert_eq!(at(sql, "3").as_deref(), Some("select 3"));
    }

    #[test]
    fn semicolons_in_strings_and_comments_do_not_split() {
        let sql = "select 'a;b' -- c;d\n, 2;\nselect 3;";
        assert_eq!(at(sql, "a;").as_deref(), Some("select 'a;b' -- c;d\n, 2"));
    }

    #[test]
    fn a_dollar_inside_a_name_does_not_join_statements() {
        let sql = "select 1 as a$$; delete from t; select 1 as b$$";
        assert_eq!(script_statements(sql, SqlDialect::Postgres).len(), 3);
    }

    #[test]
    fn a_script_runs_statement_by_statement() {
        let script = |sql| script_statements(sql, SqlDialect::Postgres);
        assert_eq!(
            script("select 1; -- one\nselect ';';\n-- the end"),
            ["select 1", "select ';'"]
        );
        assert_eq!(
            script("insert into t\n\nselect 1"),
            ["insert into t\n\nselect 1"]
        );
        let block = "begin; update t set a = 1; commit;";
        assert_eq!(script(block), [block]);
        assert_eq!(script("select 'begin'; select 2").len(), 2);
    }

    #[test]
    fn nothing_to_run_in_an_empty_editor() {
        assert_eq!(statement_at("  \n", 0, SqlDialect::Postgres), None);
    }
}
