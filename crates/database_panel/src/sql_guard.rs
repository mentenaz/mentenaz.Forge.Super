//! Tells whether SQL only reads, for read-only and production connections.
//!
//! Taken from Kestrel (<https://github.com/sequester0/kestrel>,
//! MIT/Apache-2.0). It is a check on the text, not a parser, and errs on the
//! side of "this may write". It cannot see that a function called from a
//! `SELECT` writes, so the server's own read-only mode backs it up where there
//! is one.

/// Whose quoting and statement rules to apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    /// PostgreSQL, and the fallback for SQLite.
    Postgres,
    /// Oracle: PostgreSQL's keyword rules with Oracle's quoting and comments.
    Oracle,
    MySql,
    TSql,
}

struct NotReadOnly;

/// Whether every statement in `sql` only reads. Empty input does.
pub(crate) fn is_read_only(sql: &str, dialect: Dialect) -> bool {
    check(sql, dialect).is_ok()
}

fn check(sql: &str, dialect: Dialect) -> Result<(), NotReadOnly> {
    let cleaned = strip_literals_and_comments(sql, dialect, true)?;
    match dialect {
        Dialect::Postgres | Dialect::MySql | Dialect::Oracle => check_script(&cleaned, dialect),
        Dialect::TSql => split_batches(&cleaned)
            .into_iter()
            .try_for_each(|batch| check_script(batch, dialect)),
    }
}

/// Keywords that may start a read-only PostgreSQL statement.
///
/// `SET` is intentionally absent: `SET default_transaction_read_only = off`, `SET ROLE` and
/// `SET SESSION AUTHORIZATION` all change session state and can weaken the read-only guarantee.
const POSTGRES_ALLOWED_PREFIXES: &[&str] = &[
    "SELECT", "WITH", "SHOW", "EXPLAIN", "VALUES", "TABLE", "DESCRIBE", "DESC",
];

/// Keywords that may start a read-only T-SQL statement.
///
/// `SET` is accepted only for the session options listed in [`TSQL_SAFE_SET_OPTIONS`].
const TSQL_ALLOWED_PREFIXES: &[&str] = &["SELECT", "WITH", "DECLARE", "SET", "PRINT"];

/// Keywords that must never appear as standalone tokens in a read-only PostgreSQL statement.
const POSTGRES_FORBIDDEN_KEYWORDS: &[&str] = &[
    "INSERT",
    "UPDATE",
    "DELETE",
    "MERGE",
    "DROP",
    "ALTER",
    "CREATE",
    "TRUNCATE",
    "GRANT",
    "REVOKE",
    "EXEC",
    "EXECUTE",
    "CALL",
    "COPY",
    "INTO",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "SAVEPOINT",
    "VACUUM",
    "REINDEX",
    "LOCK",
    "UPSERT",
    "ATTACH",
    "DETACH",
    "PRAGMA",
];

/// Keywords that must never appear as standalone tokens in a read-only T-SQL statement.
///
/// `INTO` rejects `SELECT ... INTO`, which materializes a new table. The procedural entries block
/// access paths that leave the current database (`EXEC`, `OPENQUERY`, `OPENROWSET`,
/// `OPENDATASOURCE`), server administration (`DBCC`, `BACKUP`, `RESTORE`) and explicit
/// transaction control. `sp_*`/`xp_*` procedures are rejected separately by prefix.
const TSQL_FORBIDDEN_KEYWORDS: &[&str] = &[
    "INTO",
    "EXEC",
    "EXECUTE",
    "MERGE",
    "OPENQUERY",
    "OPENROWSET",
    "OPENDATASOURCE",
    "BULK",
    "DBCC",
    "BACKUP",
    "RESTORE",
    "USE",
    "INSERT",
    "UPDATE",
    "DELETE",
    "CREATE",
    "ALTER",
    "DROP",
    "TRUNCATE",
    "GRANT",
    "REVOKE",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "SAVEPOINT",
    "CALL",
    "COPY",
    "UPSERT",
    "ATTACH",
    "DETACH",
    "PRAGMA",
    "VACUUM",
    "REINDEX",
    "LOCK",
    "KILL",
    "SHUTDOWN",
    "RECONFIGURE",
    "WAITFOR",
    "DENY",
    "WRITETEXT",
    "UPDATETEXT",
    "ENABLE",
    "DISABLE",
    "SETUSER",
    "REVERT",
    "CHECKPOINT",
    // Blocks `NEXT VALUE FOR`, which advances a sequence.
    "NEXT",
];

/// T-SQL `SET` options that only affect parsing, formatting or diagnostics for the session.
const TSQL_SAFE_SET_OPTIONS: &[&str] = &[
    "NOCOUNT",
    "LANGUAGE",
    "DATEFORMAT",
    "QUOTED_IDENTIFIER",
    "ARITHABORT",
];

/// Prefixes for the `SET ANSI_*` family of session options.
const TSQL_SAFE_SET_PREFIXES: &[&str] = &["ANSI_"];

/// Splits a T-SQL script on `GO` batch separators.
///
/// A separator is a line whose trimmed content is `GO` or `GO <count>`, case-insensitively. `GO`
/// inside single-quoted strings, double-quoted identifiers, `--` line comments and `/* ... */`
/// block comments (including nested ones) is ignored. Returned batches are trimmed and empty
/// batches are dropped.
fn split_batches(sql: &str) -> Vec<&str> {
    let mut batches = Vec::new();
    let mut state = ScanState::default();
    let mut batch_start = 0;
    let mut line_start = 0;

    for segment in sql.split_inclusive('\n') {
        let line = segment.trim_end_matches(['\n', '\r']);
        if is_go_line(&sanitize_line(line, &mut state)) {
            push_batch(&mut batches, &sql[batch_start..line_start]);
            batch_start = line_start + segment.len();
        }
        line_start += segment.len();
    }

    push_batch(&mut batches, &sql[batch_start..]);
    batches
}

/// Validates every `;` separated statement in `cleaned`.
fn check_script(cleaned: &str, dialect: Dialect) -> Result<(), NotReadOnly> {
    for statement in cleaned.split(';') {
        let tokens = tokenize(statement);
        let Some(first) = tokens.first() else {
            // Empty statement (for example a trailing or doubled semicolon).
            continue;
        };

        let allowed = match dialect {
            Dialect::Postgres | Dialect::MySql | Dialect::Oracle => POSTGRES_ALLOWED_PREFIXES,
            Dialect::TSql => TSQL_ALLOWED_PREFIXES,
        };
        if !allowed.contains(&first.as_str()) {
            return Err(NotReadOnly);
        }

        match dialect {
            Dialect::Postgres | Dialect::MySql | Dialect::Oracle => {
                check_postgres_statement(&tokens)?
            }
            Dialect::TSql => check_tsql_statement(&tokens)?,
        }
    }

    Ok(())
}

/// Applies the PostgreSQL-specific token rules.
fn check_postgres_statement(tokens: &[String]) -> Result<(), NotReadOnly> {
    let Some(first) = tokens.first() else {
        return Ok(());
    };

    // EXPLAIN ANALYZE actually executes the statement, so it is never read-only safe. Some
    // clients/spellings use the British "ANALYSE".
    if first == "EXPLAIN"
        && tokens
            .iter()
            .any(|token| token == "ANALYZE" || token == "ANALYSE")
    {
        return Err(NotReadOnly);
    }

    // Row-locking clauses (`FOR UPDATE`, `FOR SHARE`, `FOR NO KEY UPDATE`, `FOR KEY SHARE`) take
    // locks and are not read-only safe.
    if has_row_lock(tokens) {
        return Err(NotReadOnly);
    }

    if tokens
        .iter()
        .any(|token| POSTGRES_FORBIDDEN_KEYWORDS.contains(&token.as_str()))
    {
        return Err(NotReadOnly);
    }

    Ok(())
}

/// Applies the T-SQL-specific token rules.
fn check_tsql_statement(tokens: &[String]) -> Result<(), NotReadOnly> {
    // T-SQL does not require semicolons, so a `SET` can follow another statement in the same token
    // stream. Every occurrence must be a safe option; `SELECT 1 SET NOCOUNT ON` is fine while
    // `SELECT 1 SET IMPLICIT_TRANSACTIONS ON` must be rejected.
    for (index, token) in tokens.iter().enumerate() {
        if token == "SET" && !tsql_set_is_safe(&tokens[index..]) {
            return Err(NotReadOnly);
        }
    }

    if tokens.iter().any(|token| {
        token.starts_with("SP_")
            || token.starts_with("XP_")
            || TSQL_FORBIDDEN_KEYWORDS.contains(&token.as_str())
    }) {
        return Err(NotReadOnly);
    }

    Ok(())
}

/// Whether a `SET` statement only touches safe session options.
///
/// `tokens` starts at the `SET` keyword, which may follow another statement without a semicolon.
fn tsql_set_is_safe(tokens: &[String]) -> bool {
    if tokens.len() < 3 {
        return false;
    }

    let option = tokens[1].as_str();
    if option == "TRANSACTION" {
        return tokens.get(2).is_some_and(|token| token == "ISOLATION")
            && tokens.get(3).is_some_and(|token| token == "LEVEL");
    }

    TSQL_SAFE_SET_OPTIONS.contains(&option)
        || TSQL_SAFE_SET_PREFIXES
            .iter()
            .any(|prefix| option.starts_with(prefix))
}

/// Detects `FOR UPDATE`/`FOR SHARE`/`FOR NO KEY UPDATE`/`FOR KEY SHARE` locking clauses.
fn has_row_lock(tokens: &[String]) -> bool {
    tokens.windows(2).any(|pair| {
        pair[0] == "FOR" && matches!(pair[1].as_str(), "UPDATE" | "SHARE" | "NO" | "KEY")
    })
}

/// Quote/comment state carried across lines while scanning for `GO` separators.
#[derive(Debug, Clone, Copy, Default)]
struct ScanState {
    single_quoted: bool,
    double_quoted: bool,
    block_depth: usize,
}

/// Replaces literals and comments in `line` with spaces, carrying `state` across lines.
///
/// The returned text keeps the line's length (in characters) so callers can still reason about
/// positions, while every construct that could hide a `GO` token becomes blank.
fn sanitize_line(line: &str, state: &mut ScanState) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();

    while let Some(current) = chars.next() {
        if state.block_depth > 0 {
            if current == '/' && chars.peek() == Some(&'*') {
                chars.next();
                state.block_depth += 1;
                out.push_str("  ");
            } else if current == '*' && chars.peek() == Some(&'/') {
                chars.next();
                state.block_depth -= 1;
                out.push_str("  ");
            } else {
                out.push(' ');
            }
            continue;
        }

        if state.single_quoted {
            out.push(' ');
            if current == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    out.push(' ');
                } else {
                    state.single_quoted = false;
                }
            }
            continue;
        }

        if state.double_quoted {
            out.push(' ');
            if current == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    out.push(' ');
                } else {
                    state.double_quoted = false;
                }
            }
            continue;
        }

        match current {
            '\'' => {
                state.single_quoted = true;
                out.push(' ');
            }
            '"' => {
                state.double_quoted = true;
                out.push(' ');
            }
            '-' if chars.peek() == Some(&'-') => {
                chars.next();
                out.push_str("  ");
                while let Some(ch) = chars.peek().copied() {
                    if ch == '\r' || ch == '\n' {
                        break;
                    }
                    chars.next();
                    out.push(' ');
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                state.block_depth = 1;
                out.push_str("  ");
            }
            _ => out.push(current),
        }
    }

    out
}

/// Whether a sanitized line is a `GO` or `GO <count>` batch separator.
fn is_go_line(line: &str) -> bool {
    let mut parts = line.split_whitespace();
    let Some(keyword) = parts.next() else {
        return false;
    };
    if !keyword.eq_ignore_ascii_case("GO") {
        return false;
    }

    match parts.next() {
        None => true,
        Some(count) => count.bytes().all(|byte| byte.is_ascii_digit()) && parts.next().is_none(),
    }
}

/// Pushes `batch` onto `batches` unless it is empty after trimming.
fn push_batch<'a>(batches: &mut Vec<&'a str>, batch: &'a str) {
    let trimmed = batch.trim();
    if !trimmed.is_empty() {
        batches.push(trimmed);
    }
}

/// Removes line comments, block comments (including nested ones), single-quoted literals,
/// double-quoted literals/identifiers and dollar-quoted strings, replacing each with a single
/// space so tokens cannot merge.
///
/// In [`Dialect::TSql`] `[` ... `]` delimited identifiers are skipped as well (with `]]` as the
/// escaped closing bracket) and Postgres dollar-quoting is disabled, matching the quoting rules of
/// SQL Server. This keeps `[a--b]` from opening a comment and `[it's]` from opening a string.
/// Quoted T-SQL identifiers are replaced with a `__QIDENT__` placeholder token instead of blank
/// space so a bare procedure call such as `[dbo].[p]` is still visible as the first token of its
/// statement, while `[commit]` in column position stays an ordinary identifier to the guard.
///
/// The scanner is deliberately conservative. Constructs whose meaning differs between database
/// dialects (backslash escapes, `#` comments, backtick identifiers) are rejected instead of being
/// guessed at, so two different servers can never disagree about where a literal ends.
fn strip_literals_and_comments(
    sql: &str,
    dialect: Dialect,
    strict: bool,
) -> Result<String, NotReadOnly> {
    let chars: Vec<char> = sql.chars().collect();
    let mut cleaned = String::with_capacity(sql.len());
    let mut i = 0;

    while i < chars.len() {
        match chars[i] {
            // MySQL starts a comment at `--` only before a space or control character:
            // `1 --1` is arithmetic there.
            '-' if chars.get(i + 1) == Some(&'-')
                && (dialect != Dialect::MySql
                    || chars
                        .get(i + 2)
                        .is_none_or(|c| c.is_whitespace() || c.is_control())) =>
            {
                i += 2;
                while i < chars.len() && chars[i] != '\n' && chars[i] != '\r' {
                    i += 1;
                }
                cleaned.push(' ');
            }
            '/' if dialect == Dialect::MySql && chars.get(i + 2) == Some(&'!') => {
                return Err(NotReadOnly);
            }
            '/' if chars.get(i + 1) == Some(&'*') => {
                i += 2;
                let mut depth = 1usize;
                while i < chars.len() && depth > 0 {
                    // MySQL and Oracle comments do not nest: the first `*/` ends them.
                    if !matches!(dialect, Dialect::MySql | Dialect::Oracle)
                        && chars[i] == '/'
                        && chars.get(i + 1) == Some(&'*')
                    {
                        depth += 1;
                        i += 2;
                    } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                if depth > 0 {
                    return Err(NotReadOnly);
                }
                cleaned.push(' ');
            }
            // T-SQL delimited identifier. Postgres has no such quoting, so the same scanner is
            // only applied to the T-SQL dialect.
            '[' if dialect == Dialect::TSql => {
                i += 1;
                loop {
                    let Some(&current) = chars.get(i) else {
                        // Unterminated identifier; refuse to guess what the server would do.
                        return Err(NotReadOnly);
                    };
                    if current == ']' {
                        if chars.get(i + 1) == Some(&']') {
                            // `]]` is an escaped closing bracket inside the identifier.
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                cleaned.push_str(" __QIDENT__ ");
            }
            // A `$` straight after a name belongs to it (`a$$`), and opens no quote.
            '$' if dialect == Dialect::Postgres && !(i > 0 && is_name_char(chars[i - 1])) => {
                if let Some(delimiter_len) = dollar_quote_delimiter_len(&chars[i..]) {
                    let delimiter = &chars[i..i + delimiter_len];
                    i += delimiter_len;
                    let mut closed = false;
                    while i + delimiter.len() <= chars.len() {
                        if &chars[i..i + delimiter.len()] == delimiter {
                            i += delimiter.len();
                            closed = true;
                            break;
                        }
                        i += 1;
                    }
                    if !closed {
                        // Unterminated dollar-quoted string; refuse to guess what the server
                        // would do with the rest of the input.
                        return Err(NotReadOnly);
                    }
                    cleaned.push(' ');
                } else {
                    // Not a dollar-quote opener (for example the `$1` parameter placeholder).
                    cleaned.push('$');
                    i += 1;
                }
            }
            // Oracle's alternative quoting, `q'{ it's }'`, read as the driver's
            // statement splitter reads it.
            'q' | 'Q'
                if dialect == Dialect::Oracle
                    && chars.get(i + 1) == Some(&'\'')
                    && i + 2 < chars.len() =>
            {
                let before = |back: usize| i.checked_sub(back).map(|at| chars[at]);
                if before(1).is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                    // `nq'...'` is also a literal, but the splitter does not know it.
                    if before(1).is_some_and(|c| c.eq_ignore_ascii_case(&'n'))
                        && !before(2).is_some_and(is_name_char)
                    {
                        return Err(NotReadOnly);
                    }
                    cleaned.push(chars[i]);
                    i += 1;
                    continue;
                }
                let close = match chars[i + 2] {
                    '[' => ']',
                    '{' => '}',
                    '<' => '>',
                    '(' => ')',
                    other => other,
                };
                i += 3;
                loop {
                    if i >= chars.len() {
                        return Err(NotReadOnly);
                    }
                    if chars[i] == close && chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                cleaned.push(' ');
            }
            quote @ ('\'' | '"') => {
                let single_quoted = quote == '\'';
                i += 1;
                loop {
                    let Some(&current) = chars.get(i) else {
                        // Unterminated literal; refuse to guess what the server would do.
                        return Err(NotReadOnly);
                    };
                    if current == quote {
                        if chars.get(i + 1) == Some(&quote) {
                            // Doubled quote is an escaped quote inside the literal.
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else if single_quoted && current == '\\' {
                        if dialect == Dialect::TSql && !strict {
                            // T-SQL string literals do not use backslash escapes, so paths such
                            // as 'C:\temp' are scanned as ordinary text.
                            i += 1;
                        } else {
                            // Postgres `E'...'` strings and MySQL string literals treat backslashes
                            // as escapes while standard strings do not. Rejecting any backslash
                            // keeps quote pairing unambiguous across dialects.
                            return Err(NotReadOnly);
                        }
                    } else {
                        i += 1;
                    }
                }
                if dialect == Dialect::TSql && !single_quoted {
                    cleaned.push_str(" __QIDENT__ ");
                } else {
                    cleaned.push(' ');
                }
            }
            // Backtick identifiers are MySQL syntax. `#` line comments are MySQL syntax and
            // also invalid outside quoted identifiers in read-only T-SQL. Postgres treats `#`
            // as an operator/identifier character, so stripping it could hide statements from
            // the guard (`#` is Postgres XOR). Reject them unless T-SQL relaxed scanning is
            // explicitly requested (writable actual plans may reference `#temp` tables).
            '`' if dialect == Dialect::MySql => {
                let close = chars[i + 1..].iter().position(|&c| c == '`');
                let Some(length) = close else {
                    return Err(NotReadOnly);
                };
                i += length + 2;
                cleaned.push_str(" __QIDENT__ ");
            }
            '`' => {
                return Err(NotReadOnly);
            }
            '#' if dialect == Dialect::TSql && !strict => {
                cleaned.push('#');
                i += 1;
            }
            '#' => {
                return Err(NotReadOnly);
            }
            current => {
                cleaned.push(current);
                i += 1;
            }
        }
    }

    Ok(cleaned)
}

/// Whether `c` can be part of an unquoted name.
fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Returns the length (in `char`s) of a Postgres dollar-quote opening delimiter at the start of
/// `rest`, if there is one.
///
/// Accepts `$$` and `$tag$`, where `tag` follows unquoted identifier rules: it cannot start with a
/// digit and contains only letters, digits and underscores. This deliberately does not match
/// placeholders such as `$1`.
fn dollar_quote_delimiter_len(rest: &[char]) -> Option<usize> {
    if rest.first() != Some(&'$') {
        return None;
    }

    match rest.get(1) {
        Some('$') => Some(2),
        Some(&next) if next.is_alphabetic() || next == '_' => {
            let mut index = 2;
            while let Some(&current) = rest.get(index) {
                if current.is_alphanumeric() || current == '_' {
                    index += 1;
                } else {
                    break;
                }
            }
            (rest.get(index) == Some(&'$')).then_some(index + 1)
        }
        _ => None,
    }
}

/// Splits a cleaned statement into uppercase alphanumeric tokens.
fn tokenize(statement: &str) -> Vec<String> {
    statement
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|token| !token.is_empty())
        .map(|token| token.to_ascii_uppercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_are_allowed() {
        for (sql, dialect) in [
            (
                "select * from t where a = 'drop table t'",
                Dialect::Postgres,
            ),
            (
                "with x as (select 1) select * from x; -- delete",
                Dialect::Postgres,
            ),
            ("explain select 1", Dialect::Postgres),
            ("show tables", Dialect::MySql),
            ("select `update` from `t`", Dialect::MySql),
            ("select top 5 * from [delete]", Dialect::TSql),
            ("", Dialect::Postgres),
        ] {
            assert!(is_read_only(sql, dialect), "{sql}");
        }
    }

    #[test]
    fn writes_and_tricks_are_not() {
        for (sql, dialect) in [
            ("delete from t", Dialect::Postgres),
            ("select 1; drop table t", Dialect::Postgres),
            (
                "with x as (delete from t returning *) select * from x",
                Dialect::Postgres,
            ),
            ("explain analyze delete from t", Dialect::Postgres),
            ("select * into copy from t", Dialect::Postgres),
            ("set default_transaction_read_only = off", Dialect::Postgres),
            ("select 1 /*! ; drop table t */", Dialect::MySql),
            ("select 1\nGO\ndrop table t", Dialect::TSql),
            ("select 1 exec sp_who", Dialect::TSql),
            ("select 'unterminated", Dialect::Postgres),
        ] {
            assert!(!is_read_only(sql, dialect), "{sql}");
        }
    }

    #[test]
    fn a_dollar_inside_a_name_hides_nothing() {
        let sql = "select 1 as a$$; delete from t; select 1 as b$$";
        assert!(!is_read_only(sql, Dialect::Postgres));
        assert!(is_read_only(
            "select $$delete$$, $tag$drop$tag$",
            Dialect::Postgres
        ));
    }

    #[test]
    fn oracle_quoting_and_comments_follow_oracle() {
        for sql in [
            "select q'{'}' from dual; delete from t; select q'{'}' from dual",
            "select /* /* */ 1 from dual; delete from t; select /* */ 1 from dual",
            "select nq'{'}' from dual",
            "select q'{unterminated' from dual",
        ] {
            assert!(!is_read_only(sql, Dialect::Oracle), "{sql}");
        }
        for sql in [
            "select q'{it's; delete}' from dual",
            "select Q'!drop!' from dual",
            "select seq from t where name = 'q'",
        ] {
            assert!(is_read_only(sql, Dialect::Oracle), "{sql}");
        }
    }

    #[test]
    fn mysql_comments_follow_mysql() {
        for sql in [
            "select 1 --1; delete from t",
            "select /* /* */ 1; delete from t; select /* */ 1",
        ] {
            assert!(!is_read_only(sql, Dialect::MySql), "{sql}");
        }
        for sql in [
            "select 1 -- delete",
            "select 1 --\tdelete",
            "select 1 /* /* */",
            "select 1 --",
        ] {
            assert!(is_read_only(sql, Dialect::MySql), "{sql}");
        }
    }
}
