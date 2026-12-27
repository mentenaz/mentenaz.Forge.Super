//! MSSQL driver.
//!
//! `tiberius` speaks its own protocol over any `AsyncRead + AsyncWrite`
//! stream — it doesn't dial the socket itself. `tokio_util::compat` bridges
//! a plain `tokio::net::TcpStream` into the shape tiberius expects, matching
//! Forge's own approach (confirmed via the earlier survey) rather than
//! pulling in a second TLS-aware connector; TLS is instead handled by
//! `tiberius::Config`'s own `encryption` setting, negotiated over the same
//! plain TCP stream per the MSSQL wire protocol (TDS's TLS handshake is
//! in-band, unlike Postgres/MySQL's separate-connector model).

use tiberius::{AuthMethod, Client, Config, EncryptionLevel};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use crate::connection::NetworkConnectParams;
use crate::errors::DatabaseError;
use crate::metadata::{ColumnInfo, ForeignKey, IndexInfo, Schema, TableInfo, ViewInfo};
use crate::query::{MAX_ROWS, QueryResult};

/// A connected MSSQL client, over a plain TCP stream wrapped for tiberius's
/// `AsyncRead + AsyncWrite` expectations.
pub type MsSqlClient = Client<Compat<TcpStream>>;

/// Opens an MSSQL connection and proves it works with a trivial query.
pub async fn connect(params: NetworkConnectParams) -> Result<MsSqlClient, DatabaseError> {
    let mut config = Config::new();
    config.host(&params.host);
    config.port(params.port);
    if !params.database.is_empty() {
        config.database(&params.database);
    }
    config.authentication(AuthMethod::sql_server(&params.username, &params.password));
    config.encryption(if params.ssl {
        EncryptionLevel::Required
    } else {
        EncryptionLevel::NotSupported
    });
    if params.trust_server_certificate {
        config.trust_cert();
    }

    let tcp_stream = TcpStream::connect(config.get_addr())
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to open TCP connection: {e}")))?;
    tcp_stream
        .set_nodelay(true)
        .map_err(|e| DatabaseError::Connection(format!("failed to configure socket: {e}")))?;

    let mut client = Client::connect(config, tcp_stream.compat_write())
        .await
        .map_err(|e| {
            let mut message = format!("failed to connect: {e}");
            if message.to_ascii_lowercase().contains("cert") {
                message.push_str(
                    ". If you trust this server, turn on \"Trust certificate\" for the connection",
                );
            }
            DatabaseError::Connection(message)
        })?;

    client
        .simple_query("SELECT 1")
        .await
        .map_err(|e| DatabaseError::Connection(format!("connection check failed: {e}")))?;

    Ok(client)
}

/// Lists every database visible on the server. `params.database` should be
/// left empty by callers doing server-level discovery — an empty `DATABASE`
/// field in the TDS login packet makes the server fall back to the login's
/// configured default database (usually `master`), which every login has.
pub async fn list_databases(params: NetworkConnectParams) -> Result<Vec<String>, DatabaseError> {
    let mut client = connect(params).await?;
    let rows = client
        .simple_query("SELECT name FROM sys.databases ORDER BY name")
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to list databases: {e}")))?
        .into_first_result()
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to list databases: {e}")))?;

    Ok(rows
        .into_iter()
        .filter_map(|row| row.get::<&str, _>(0).map(str::to_string))
        .collect())
}

/// Creates a new database on the server `params` is already pointed at.
pub async fn create_database(params: NetworkConnectParams, name: &str) -> Result<(), DatabaseError> {
    let mut client = connect(params).await?;
    let sql = format!("CREATE DATABASE [{}]", name.replace(']', "]]"));
    client
        .execute(sql, &[])
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to create database: {e}")))?;
    Ok(())
}

/// Runs one ad-hoc SQL statement — the SQL workbench's entry point.
///
/// Columns come from the reply's metadata, so a query that matches nothing
/// still lists them. A statement with no result set reports the number of
/// rows it changed, read with `@@ROWCOUNT` in the same batch.
pub async fn execute_query(client: &mut MsSqlClient, sql: &str) -> Result<QueryResult, DatabaseError> {
    use futures::TryStreamExt as _;
    use tiberius::QueryItem;

    const COUNT_COLUMN: &str = "forge_rows_affected";

    let start = std::time::Instant::now();
    let sql_error = |e: tiberius::error::Error| DatabaseError::Query(e.to_string());
    // `CREATE VIEW` and friends must be alone in their batch, so the count is
    // only asked for after statements that can take it.
    let first_word = first_word(sql);
    let batch = if matches!(
        first_word.as_str(),
        "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" | "MERGE"
    ) {
        format!("{sql}\n;SELECT @@ROWCOUNT AS {COUNT_COLUMN}")
    } else {
        sql.to_string()
    };

    let mut stream = client.simple_query(batch).await.map_err(sql_error)?;
    let mut columns: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut rows_affected = None;
    let mut truncated = false;
    let mut counting = false;

    // Read to the end even past the limit: a later error must be reported.
    while let Some(item) = stream.try_next().await.map_err(sql_error)? {
        match item {
            QueryItem::Metadata(metadata) => {
                let names: Vec<&str> = metadata.columns().iter().map(|c| c.name()).collect();
                counting = names == [COUNT_COLUMN];
                if !counting && metadata.result_index() == 0 {
                    columns = names.into_iter().map(str::to_string).collect();
                }
            }
            QueryItem::Row(row) if counting => {
                rows_affected = row.try_get::<i32, usize>(0).ok().flatten().map(|n| n as u64);
            }
            // Only the first result set is shown.
            QueryItem::Row(row) if row.result_index() == 0 => {
                if rows.len() >= MAX_ROWS {
                    truncated = true;
                } else {
                    rows.push((0..columns.len()).map(|i| mssql_cell(&row, i)).collect());
                }
            }
            QueryItem::Row(_) => {}
        }
    }

    if !columns.is_empty() {
        rows_affected = None;
    } else if rows_affected.is_none() {
        rows_affected = Some(0);
    }

    Ok(QueryResult {
        columns,
        rows,
        rows_affected,
        exec_ms: start.elapsed().as_millis() as u64,
        truncated,
    })
}

/// The first keyword of `sql` in upper case, past leading comments and `;`.
fn first_word(sql: &str) -> String {
    let mut rest = sql;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ';');
        if let Some(comment) = rest.strip_prefix("--") {
            rest = comment.split_once('\n').map_or("", |(_, after)| after);
        } else if rest.starts_with("/*") {
            // T-SQL block comments nest.
            let bytes = rest.as_bytes();
            let (mut depth, mut index) = (0usize, 0);
            while index < bytes.len() {
                match (bytes[index], bytes.get(index + 1)) {
                    (b'/', Some(b'*')) => {
                        depth += 1;
                        index += 2;
                    }
                    (b'*', Some(b'/')) => {
                        depth -= 1;
                        index += 2;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => index += 1,
                }
            }
            rest = rest.get(index..).unwrap_or_default();
        } else {
            break;
        }
    }
    rest.chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// `value` with its decimal point `scale` digits from the right.
fn format_decimal(value: i128, scale: usize) -> String {
    let digits = format!("{:0>width$}", value.unsigned_abs(), width = scale + 1);
    let (whole, fraction) = digits.split_at(digits.len() - scale);
    let sign = if value < 0 { "-" } else { "" };
    if scale == 0 {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction}")
    }
}

/// Reads column `i` as a string, trying the common wire types in turn
/// (`tiberius::Row::get()` panics on a type mismatch, so `try_get` it is).
fn mssql_cell(row: &tiberius::Row, i: usize) -> Option<String> {
    macro_rules! read {
        ($type:ty, $show:expr) => {
            if let Ok(Some(value)) = row.try_get::<$type, usize>(i) {
                let show: fn($type) -> String = $show;
                return Some(show(value));
            }
        };
    }
    read!(&str, |v| v.to_owned());
    read!(i64, |v| v.to_string());
    read!(i32, |v| v.to_string());
    read!(i16, |v| v.to_string());
    read!(u8, |v| v.to_string());
    read!(f64, |v| v.to_string());
    read!(f32, |v| v.to_string());
    read!(bool, |v| if v { "1" } else { "0" }.to_owned());
    read!(tiberius::numeric::Numeric, |v| format_decimal(
        v.value(),
        usize::from(v.scale())
    ));
    read!(chrono::NaiveDateTime, |v| v.to_string());
    read!(chrono::NaiveDate, |v| v.to_string());
    read!(chrono::NaiveTime, |v| v.to_string());
    read!(chrono::DateTime<chrono::FixedOffset>, |v| v.to_string());
    read!(tiberius::Uuid, |v| v.to_string());
    None
}

/// Discovers every user table's columns/foreign keys/indexes, and every
/// view's columns and defining SQL, in the connected database.
pub async fn fetch_schema(client: &mut MsSqlClient) -> Result<Schema, DatabaseError> {
    let table_names: Vec<(String, String)> = client
        .simple_query(
            "SELECT TABLE_SCHEMA, TABLE_NAME FROM INFORMATION_SCHEMA.TABLES \
             WHERE TABLE_TYPE = 'BASE TABLE' \
             ORDER BY CASE TABLE_SCHEMA WHEN 'dbo' THEN 0 ELSE 1 END, TABLE_SCHEMA, TABLE_NAME",
        )
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to list tables: {e}")))?
        .into_first_result()
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to list tables: {e}")))?
        .into_iter()
        .map(|row| (text(&row, 0), text(&row, 1)))
        .collect();

    let mut tables = Vec::with_capacity(table_names.len());
    for (schema, name) in table_names {
        let columns = table_columns(client, &schema, &name).await?;
        let foreign_keys = table_foreign_keys(client, &schema, &name).await?;
        let indexes = table_indexes(client, &schema, &name).await?;
        tables.push(TableInfo {
            name: display_name(&schema, &name),
            columns,
            foreign_keys,
            indexes,
        });
    }

    let view_rows = client
        .simple_query(
            "SELECT s.name, v.name, m.definition FROM sys.views v \
             JOIN sys.schemas s ON s.schema_id = v.schema_id \
             JOIN sys.sql_modules m ON m.object_id = v.object_id \
             ORDER BY CASE s.name WHEN 'dbo' THEN 0 ELSE 1 END, s.name, v.name",
        )
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to list views: {e}")))?
        .into_first_result()
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to list views: {e}")))?;

    let mut views = Vec::with_capacity(view_rows.len());
    for row in view_rows {
        let (schema, name) = (text(&row, 0), text(&row, 1));
        let columns = table_columns(client, &schema, &name).await?;
        views.push(ViewInfo {
            name: display_name(&schema, &name),
            columns,
            definition: text(&row, 2),
        });
    }

    Ok(Schema { tables, views })
}

/// How a table of `schema` is named in the panel: `dbo` ones by their name
/// alone, the others as `schema.name`.
fn display_name(schema: &str, name: &str) -> String {
    if schema == "dbo" {
        name.to_string()
    } else {
        format!("{schema}.{name}")
    }
}

/// Column `index` of a schema query, empty when null.
fn text(row: &tiberius::Row, index: usize) -> String {
    row.get::<&str, _>(index).unwrap_or_default().to_string()
}

/// Runs a schema query about one table. The names go as parameters: a table
/// may be called anything, and must never become part of the SQL.
async fn table_rows(
    client: &mut MsSqlClient,
    sql: &str,
    schema: &str,
    table: &str,
    what: &str,
) -> Result<Vec<tiberius::Row>, DatabaseError> {
    let error = |e: tiberius::error::Error| {
        DatabaseError::Connection(format!("failed to read {what} for {schema}.{table}: {e}"))
    };
    client
        .query(sql, &[&schema, &table])
        .await
        .map_err(error)?
        .into_first_result()
        .await
        .map_err(error)
}

async fn table_columns(
    client: &mut MsSqlClient,
    schema: &str,
    table: &str,
) -> Result<Vec<ColumnInfo>, DatabaseError> {
    let query = "SELECT c.COLUMN_NAME, c.DATA_TYPE, c.IS_NULLABLE, \
         CASE WHEN pk.COLUMN_NAME IS NOT NULL THEN 1 ELSE 0 END AS IS_PRIMARY_KEY \
         FROM INFORMATION_SCHEMA.COLUMNS c \
         LEFT JOIN ( \
             SELECT ku.COLUMN_NAME \
             FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS tc \
             JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE ku \
                 ON tc.CONSTRAINT_SCHEMA = ku.CONSTRAINT_SCHEMA \
                 AND tc.CONSTRAINT_NAME = ku.CONSTRAINT_NAME \
             WHERE tc.CONSTRAINT_TYPE = 'PRIMARY KEY' \
                 AND tc.TABLE_SCHEMA = @P1 AND tc.TABLE_NAME = @P2 \
         ) pk ON pk.COLUMN_NAME = c.COLUMN_NAME \
         WHERE c.TABLE_SCHEMA = @P1 AND c.TABLE_NAME = @P2 \
         ORDER BY c.ORDINAL_POSITION";

    Ok(table_rows(client, query, schema, table, "columns")
        .await?
        .into_iter()
        .map(|row| ColumnInfo {
            name: text(&row, 0),
            type_name: text(&row, 1),
            nullable: row.get::<&str, _>(2) == Some("YES"),
            primary_key: row.get::<i32, _>(3) == Some(1),
        })
        .collect())
}

async fn table_foreign_keys(
    client: &mut MsSqlClient,
    schema: &str,
    table: &str,
) -> Result<Vec<ForeignKey>, DatabaseError> {
    let query = "SELECT fk_col.name, pk_schema.name, pk_tab.name, pk_col.name \
         FROM sys.foreign_key_columns fkc \
         JOIN sys.tables fk_tab ON fk_tab.object_id = fkc.parent_object_id \
         JOIN sys.schemas fk_schema ON fk_schema.schema_id = fk_tab.schema_id \
         JOIN sys.columns fk_col ON fk_col.object_id = fkc.parent_object_id \
             AND fk_col.column_id = fkc.parent_column_id \
         JOIN sys.tables pk_tab ON pk_tab.object_id = fkc.referenced_object_id \
         JOIN sys.schemas pk_schema ON pk_schema.schema_id = pk_tab.schema_id \
         JOIN sys.columns pk_col ON pk_col.object_id = fkc.referenced_object_id \
             AND pk_col.column_id = fkc.referenced_column_id \
         WHERE fk_schema.name = @P1 AND fk_tab.name = @P2 \
         ORDER BY fkc.constraint_object_id, fkc.constraint_column_id";

    Ok(table_rows(client, query, schema, table, "foreign keys")
        .await?
        .into_iter()
        .map(|row| ForeignKey {
            from_column: text(&row, 0),
            to_table: display_name(&text(&row, 1), &text(&row, 2)),
            to_column: text(&row, 3),
        })
        .collect())
}

/// Every index on `table` (including the implicit one backing a `PRIMARY
/// KEY`/`UNIQUE` constraint — `sys.indexes` always lists those too, so this
/// reports what's actually there rather than filtering them out).
/// `i.name IS NOT NULL` excludes the heap "index" a table with no clustered
/// index otherwise shows up as; `is_included_column = 0` excludes `INCLUDE`
/// columns (present in the index but not part of its key). Rows come back
/// ordered by index name then key position, so grouping is just "same name
/// as the row before → same index, append the column".
async fn table_indexes(
    client: &mut MsSqlClient,
    schema: &str,
    table: &str,
) -> Result<Vec<IndexInfo>, DatabaseError> {
    let query = "SELECT i.name, i.is_unique, c.name \
         FROM sys.indexes i \
         JOIN sys.tables t ON t.object_id = i.object_id \
         JOIN sys.schemas s ON s.schema_id = t.schema_id \
         JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
         JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
         WHERE s.name = @P1 AND t.name = @P2 AND i.name IS NOT NULL \
             AND ic.is_included_column = 0 \
         ORDER BY i.name, ic.key_ordinal";

    let rows = table_rows(client, query, schema, table, "indexes").await?;

    let mut indexes: Vec<IndexInfo> = Vec::new();
    for row in rows {
        let name = row.get::<&str, _>(0).unwrap_or_default().to_string();
        let unique = row.get::<bool, _>(1).unwrap_or_default();
        let column = row.get::<&str, _>(2).unwrap_or_default().to_string();
        match indexes.last_mut() {
            Some(index) if index.name == name => index.columns.push(column),
            _ => indexes.push(IndexInfo { name, unique, columns: vec![column] }),
        }
    }
    Ok(indexes)
}

#[cfg(test)]
mod first_word_tests {
    #[test]
    fn comments_and_semicolons_are_skipped() {
        for (sql, word) in [
            ("/* note */ insert into t values (1)", "INSERT"),
            ("/* a /* b */ c */\nupdate t set a = 1", "UPDATE"),
            ("-- one\n  ;with x as (select 1) delete from t", "WITH"),
            ("create view v as select 1", "CREATE"),
            ("/* unterminated", ""),
        ] {
            assert_eq!(super::first_word(sql), word, "{sql}");
        }
    }
}

#[cfg(test)]
mod decimal_tests {
    #[test]
    fn decimals_keep_their_point_and_sign() {
        assert_eq!(super::format_decimal(18900, 2), "189.00");
        assert_eq!(super::format_decimal(-5, 3), "-0.005");
        assert_eq!(super::format_decimal(42, 0), "42");
    }
}
