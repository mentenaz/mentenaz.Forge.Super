//! MySQL/MariaDB driver.
//!
//! `mysql_async::Pool` is already poolable/shareable on its own — unlike
//! the other three drivers, no `Arc<Mutex<_>>` wrapper is needed in
//! `ConnectionRegistry`.

use mysql_async::prelude::Queryable;
use mysql_async::{OptsBuilder, Pool, SslOpts, params};

use crate::connection::NetworkConnectParams;
use crate::errors::DatabaseError;
use crate::metadata::{ColumnInfo, ForeignKey, IndexInfo, Schema, TableInfo, ViewInfo};
use crate::query::{MAX_ROWS, QueryResult};

/// Opens a MySQL/MariaDB connection pool and proves it works with a trivial
/// query — matching every other driver's eager-validation behavior (a
/// `Pool` alone doesn't actually open a connection until first use).
pub async fn connect(params: NetworkConnectParams) -> Result<Pool, DatabaseError> {
    let mut opts = OptsBuilder::default()
        .ip_or_hostname(params.host)
        .tcp_port(params.port)
        // An empty dbname is a legitimate "no default database yet" connect
        // (used for server-level discovery before a database is picked) —
        // sending it as `Some("")` instead of `None` makes the server reject
        // the `USE` with an empty identifier, so only set it when non-empty.
        .db_name(if params.database.is_empty() {
            None
        } else {
            Some(params.database)
        })
        .user(Some(params.username))
        .pass(Some(params.password));

    if params.ssl {
        opts = opts.ssl_opts(Some(SslOpts::default()));
    }

    // `setup` runs again whenever a pooled connection is reset.
    if params.read_only {
        opts = opts.setup(vec!["SET SESSION TRANSACTION READ ONLY"]);
    }

    let pool = Pool::new(opts);

    let mut conn = pool
        .get_conn()
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to connect: {e}")))?;
    conn.query_drop("SELECT 1")
        .await
        .map_err(|e| DatabaseError::Connection(format!("connection check failed: {e}")))?;
    drop(conn);

    Ok(pool)
}

/// Lists every database visible on the server. `params.database` should be
/// left empty by callers doing server-level discovery — MySQL, unlike
/// Postgres, connects fine with no default database selected.
pub async fn list_databases(params: NetworkConnectParams) -> Result<Vec<String>, DatabaseError> {
    let pool = connect(params).await?;
    let mut conn = pool
        .get_conn()
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to get connection: {e}")))?;
    let names: Vec<String> = conn
        .query("SHOW DATABASES")
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to list databases: {e}")))?;
    drop(conn);
    pool.disconnect()
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to close connection: {e}")))?;
    Ok(names)
}

/// Creates a new database on the server `params` is already pointed at.
pub async fn create_database(params: NetworkConnectParams, name: &str) -> Result<(), DatabaseError> {
    let pool = connect(params).await?;
    let mut conn = pool
        .get_conn()
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to get connection: {e}")))?;
    conn.query_drop(format!("CREATE DATABASE `{}`", name.replace('`', "``")))
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to create database: {e}")))?;
    drop(conn);
    pool.disconnect()
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to close connection: {e}")))?;
    Ok(())
}

/// Runs one ad-hoc SQL statement — the SQL workbench's entry point.
///
/// Whether it returned a result set is read from the reply, not guessed from
/// the statement's first word, which a leading comment or `(` would fool.
pub async fn execute_query(
    conn: &mut mysql_async::Conn,
    sql: &str,
) -> Result<QueryResult, DatabaseError> {
    let start = std::time::Instant::now();
    let sql_error = |e: mysql_async::Error| DatabaseError::Query(e.to_string());

    let mut result = conn.query_iter(sql).await.map_err(sql_error)?;
    let columns: Vec<String> = result
        .columns()
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|c| c.name_str().to_string())
        .collect();

    let mut rows = Vec::new();
    let mut truncated = false;
    while let Some(mut row) = result.next().await.map_err(sql_error)? {
        if rows.len() >= MAX_ROWS {
            truncated = true;
            break;
        }
        rows.push(
            (0..row.len())
                .map(|i| mysql_cell(row.take(i).unwrap_or(mysql_async::Value::NULL)))
                .collect(),
        );
    }
    let affected = result.affected_rows();
    result.drop_result().await.map_err(sql_error)?;

    Ok(QueryResult {
        rows_affected: columns.is_empty().then_some(affected),
        columns,
        rows,
        exec_ms: start.elapsed().as_millis() as u64,
        truncated,
    })
}

fn mysql_cell(value: mysql_async::Value) -> Option<String> {
    use mysql_async::Value;
    match value {
        Value::NULL => None,
        Value::Bytes(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        Value::Int(n) => Some(n.to_string()),
        Value::UInt(n) => Some(n.to_string()),
        Value::Float(f) => Some(f.to_string()),
        Value::Double(d) => Some(d.to_string()),
        Value::Date(year, month, day, hour, min, sec, _) => Some(format!(
            "{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}"
        )),
        Value::Time(negative, days, hours, minutes, seconds, _) => Some(format!(
            "{}{:02}:{:02}:{:02}",
            if negative { "-" } else { "" },
            days as u32 * 24 + hours as u32,
            minutes,
            seconds
        )),
    }
}

/// Discovers every user table's columns/foreign keys/indexes, and every
/// view's columns and defining SQL, in the connected database.
pub async fn fetch_schema(pool: &Pool) -> Result<Schema, DatabaseError> {
    let mut conn = pool
        .get_conn()
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to get connection: {e}")))?;

    let table_names: Vec<String> = conn
        .query(
            "SELECT TABLE_NAME FROM INFORMATION_SCHEMA.TABLES \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_TYPE = 'BASE TABLE' \
             ORDER BY TABLE_NAME",
        )
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to list tables: {e}")))?;

    let mut tables = Vec::with_capacity(table_names.len());
    for name in table_names {
        let columns = table_columns(&mut conn, &name).await?;
        let foreign_keys = table_foreign_keys(&mut conn, &name).await?;
        let indexes = table_indexes(&mut conn, &name).await?;
        tables.push(TableInfo {
            name,
            columns,
            foreign_keys,
            indexes,
        });
    }

    let view_rows: Vec<(String, Option<String>)> = conn
        .query(
            "SELECT TABLE_NAME, VIEW_DEFINITION FROM INFORMATION_SCHEMA.VIEWS \
             WHERE TABLE_SCHEMA = DATABASE() ORDER BY TABLE_NAME",
        )
        .await
        .map_err(|e| DatabaseError::Connection(format!("failed to list views: {e}")))?;

    let mut views = Vec::with_capacity(view_rows.len());
    for (name, definition) in view_rows {
        let columns = table_columns(&mut conn, &name).await?;
        views.push(ViewInfo { name, columns, definition: definition.unwrap_or_default() });
    }

    Ok(Schema { tables, views })
}

async fn table_columns(
    conn: &mut mysql_async::Conn,
    table: &str,
) -> Result<Vec<ColumnInfo>, DatabaseError> {
    let rows: Vec<(String, String, String, String)> = conn
        .exec(
            "SELECT COLUMN_NAME, DATA_TYPE, IS_NULLABLE, COLUMN_KEY \
             FROM INFORMATION_SCHEMA.COLUMNS \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = :table \
             ORDER BY ORDINAL_POSITION",
            params! { "table" => table },
        )
        .await
        .map_err(|e| {
            DatabaseError::Connection(format!("failed to read columns for {table}: {e}"))
        })?;

    Ok(rows
        .into_iter()
        .map(|(name, type_name, is_nullable, column_key)| ColumnInfo {
            name,
            type_name,
            nullable: is_nullable == "YES",
            primary_key: column_key == "PRI",
        })
        .collect())
}

async fn table_foreign_keys(
    conn: &mut mysql_async::Conn,
    table: &str,
) -> Result<Vec<ForeignKey>, DatabaseError> {
    let rows: Vec<(String, String, String)> = conn
        .exec(
            "SELECT COLUMN_NAME, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME \
             FROM INFORMATION_SCHEMA.KEY_COLUMN_USAGE \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = :table \
                 AND REFERENCED_TABLE_NAME IS NOT NULL",
            params! { "table" => table },
        )
        .await
        .map_err(|e| {
            DatabaseError::Connection(format!("failed to read foreign keys for {table}: {e}"))
        })?;

    Ok(rows
        .into_iter()
        .map(|(from_column, to_table, to_column)| ForeignKey {
            from_column,
            to_table,
            to_column,
        })
        .collect())
}

/// Every index on `table` (including the implicit one backing a `PRIMARY
/// KEY`/`UNIQUE` constraint — MySQL always lists those in `STATISTICS` too,
/// so this reports what's actually there rather than filtering them out).
/// Rows come back ordered by index name then key position, so grouping is
/// just "same name as the row before → same index, append the column".
async fn table_indexes(
    conn: &mut mysql_async::Conn,
    table: &str,
) -> Result<Vec<IndexInfo>, DatabaseError> {
    let rows: Vec<(String, i64, String)> = conn
        .exec(
            "SELECT INDEX_NAME, NON_UNIQUE, COLUMN_NAME \
             FROM INFORMATION_SCHEMA.STATISTICS \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = :table \
             ORDER BY INDEX_NAME, SEQ_IN_INDEX",
            params! { "table" => table },
        )
        .await
        .map_err(|e| {
            DatabaseError::Connection(format!("failed to read indexes for {table}: {e}"))
        })?;

    let mut indexes: Vec<IndexInfo> = Vec::new();
    for (index_name, non_unique, column_name) in rows {
        match indexes.last_mut() {
            Some(index) if index.name == index_name => index.columns.push(column_name),
            _ => indexes.push(IndexInfo {
                name: index_name,
                unique: non_unique == 0,
                columns: vec![column_name],
            }),
        }
    }
    Ok(indexes)
}
