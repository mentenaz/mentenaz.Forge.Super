use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mysql_async::prelude::Queryable as _;

use rusqlite::Connection as SqliteConnection;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::drivers::{DbType, mssql, mysql, oracle, postgres, sqlite};
use crate::errors::DatabaseError;
use crate::query::QueryResult;

/// Stable identifier for a saved connection, independent of connection order
/// or display title so saved metadata and keychain entries stay valid across
/// renames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ConnectionId(pub u64);

/// Stable identifier for a database within a connection (a connection may
/// expose more than one database, e.g. Postgres/MySQL/MSSQL).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DatabaseId(pub u64);

/// Lifecycle state of a connection, surfaced by the panel's status
/// indicators (`[●] [◐] [ ] [!]` per the spec).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    Disconnected,
    Connecting,
    Connected,
    Error(String),
}

/// Everything a network driver (Postgres/MySQL/MSSQL) needs to connect.
/// `password` never comes from `ConnectionConfig` — it's read from
/// `zed_credentials_provider` by the caller and passed in fresh per connect
/// attempt, never stored on this struct beyond the call itself.
#[derive(Clone)]
pub struct NetworkConnectParams {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: String,
    pub ssl: bool,
    /// Also ask the server to refuse writes, where it can.
    pub read_only: bool,
    /// SQL Server only: skip the certificate check.
    pub trust_server_certificate: bool,
}

/// Builds the credential-store lookup key for a network connection. The key
/// is connection-level, NOT per-database: a connection's password is the
/// same regardless of which database within it is selected, so there is no
/// per-database credential scoping (a server login owns the whole server).
/// This is why the URL omits the database field entirely.
pub fn credential_url(db_type: DbType, host: &str, port: u16) -> String {
    format!("database://{}/{host}:{port}", db_type.as_str())
}

/// Normalizes `params.database` for a server-level operation (discovery or
/// database creation) that needs *some* admin/maintenance database to connect
/// through, not a specific already-chosen one. Postgres has no "no database"
/// connect mode — an unset dbname makes the server default to one named after
/// the connecting user, which almost never exists, so it's defaulted to
/// `"postgres"` (every install's maintenance DB). MySQL and MSSQL both connect
/// fine with the field left empty, so they pass through.
fn normalize_admin_database(
    db_type: DbType,
    mut params: NetworkConnectParams,
) -> NetworkConnectParams {
    if db_type == DbType::Postgres && params.database.trim().is_empty() {
        params.database = "postgres".to_string();
    }
    params
}

/// Lists every database visible on the server `params` points at, dispatched
/// by `db_type`. `params.database` need not be set — see
/// [`normalize_admin_database`].
pub async fn list_databases(
    db_type: DbType,
    params: NetworkConnectParams,
) -> Result<Vec<String>, DatabaseError> {
    let params = normalize_admin_database(db_type, params);
    match db_type {
        DbType::Sqlite => Err(DatabaseError::Unsupported(
            "SQLite has no server-level database list".into(),
        )),
        DbType::Postgres => postgres::list_databases(params).await,
        DbType::MySql => mysql::list_databases(params).await,
        DbType::MsSql => mssql::list_databases(params).await,
        DbType::Oracle => oracle::list_databases(params).await,
    }
}

/// Creates a new database named `name` on the server `params` points at.
pub async fn create_database(
    db_type: DbType,
    params: NetworkConnectParams,
    name: &str,
) -> Result<(), DatabaseError> {
    let params = normalize_admin_database(db_type, params);
    match db_type {
        DbType::Sqlite => Err(DatabaseError::Unsupported(
            "SQLite has no server-level database creation".into(),
        )),
        DbType::Postgres => postgres::create_database(params, name).await,
        DbType::MySql => mysql::create_database(params, name).await,
        DbType::MsSql => mssql::create_database(params, name).await,
        DbType::Oracle => Err(DatabaseError::Unsupported(
            "Oracle has no server-level database creation; a service is provisioned by a DBA"
                .into(),
        )),
    }
}

/// A live driver connection, holding whatever handle type that driver needs.
///
/// SQLite/Postgres/MSSQL wrap their client in a mutex (none of those client
/// types tolerate concurrent access from multiple callers); `mysql_async`'s
/// `Pool` is already internally poolable/shareable, so it needs none.
/// Mirrors Forge's own `DbConn` enum shape.
#[derive(Clone)]
enum DbConn {
    Sqlite(Arc<Mutex<SqliteConnection>>, Arc<rusqlite::InterruptHandle>),
    Postgres {
        client: Arc<AsyncMutex<tokio_postgres::Client>>,
        cancel: tokio_postgres::CancelToken,
        ssl: bool,
        read_only: bool,
    },
    MySql {
        pool: mysql_async::Pool,
        /// The one session statements run in, so a transaction, `SET` or
        /// temporary table lasts from one statement to the next. Empty until
        /// the first statement, and after the connection is lost.
        session: Arc<AsyncMutex<Option<mysql_async::Conn>>>,
        read_only: bool,
    },
    /// Keeps what it was opened with: cancelling means opening it again.
    MsSql(
        // Empty after a cancel that could not connect again.
        Arc<AsyncMutex<Option<mssql::MsSqlClient>>>,
        Arc<NetworkConnectParams>,
    ),
    Oracle(oracle::OracleClient),
}

/// Live-session registry, keyed by `(ConnectionId, String)` — the string being
/// the database within the connection that the live session was dialed for. A
/// single connection keeps several *independent* live sessions open at once,
/// one per dialed database; switching between already-connected databases
/// never re-dials. SQLite registers under the empty database name (a SQLite
/// connection *is* a single database file).
///
/// `active` records which database within each connection the
/// connection-level entry points (`fetch_schema`, `execute_query`) route to —
/// set whenever a database tab is selected, so re-selecting a connected
/// database never re-dials.
#[derive(Default)]
pub struct ConnectionRegistry {
    sessions: HashMap<(ConnectionId, String), DbConn>,
    active: HashMap<ConnectionId, String>,
}

impl ConnectionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn register_first_database_as_active(&mut self, id: ConnectionId, database: &str) {
        if !self.active.contains_key(&id) {
            self.active.insert(id, database.to_string());
        }
    }

    /// Opens `path` as a SQLite connection and registers it under `id`. A
    /// SQLite connection *is* a single database file, so it registers one
    /// live session under the empty database name.
    pub fn connect_sqlite(&mut self, id: ConnectionId, path: &str) -> Result<(), DatabaseError> {
        let database = String::new();
        self.reject_if_database_already_connected(id, &database)?;
        let conn = sqlite::connect(path)?;
        self.sessions.insert((id, database.clone()), {
            let interrupt = Arc::new(conn.get_interrupt_handle());
            DbConn::Sqlite(Arc::new(Mutex::new(conn)), interrupt)
        });
        self.register_first_database_as_active(id, &database);
        Ok(())
    }

    /// Makes an open SQLite session refuse writes.
    pub fn make_sqlite_read_only(&self, id: ConnectionId) -> Result<(), DatabaseError> {
        let conn = self.sqlite_handle(id).ok_or(DatabaseError::NotFound(id))?;
        let conn = conn
            .lock()
            .map_err(|_| DatabaseError::Connection("the SQLite connection is unusable".into()))?;
        conn.execute_batch("PRAGMA query_only = ON")
            .map_err(|e| DatabaseError::Connection(format!("failed to make read-only: {e}")))
    }

    /// Opens a PostgreSQL connection to `params.database` and registers it
    /// under `(id, params.database)`. If this is the connection's first
    /// dialed database it also becomes the active one. Async — callers run
    /// this on a real tokio runtime, never on GPUI's own executor.
    pub async fn connect_postgres(
        &mut self,
        id: ConnectionId,
        params: NetworkConnectParams,
    ) -> Result<(), DatabaseError> {
        self.reject_if_database_already_connected(id, &params.database)?;
        let database = params.database.clone();
        let ssl = params.ssl;
        let read_only = params.read_only;
        let client = postgres::connect(params).await?;
        self.sessions.insert(
            (id, database.clone()),
            DbConn::Postgres {
                cancel: client.cancel_token(),
                client: Arc::new(AsyncMutex::new(client)),
                ssl,
                read_only,
            },
        );
        self.register_first_database_as_active(id, &database);
        Ok(())
    }

    /// Opens a MySQL connection pool for `params.database`, registering it
    /// under `(id, params.database)`. Async, same runtime guidance as
    /// Postgres.
    pub async fn connect_mysql(
        &mut self,
        id: ConnectionId,
        params: NetworkConnectParams,
    ) -> Result<(), DatabaseError> {
        self.reject_if_database_already_connected(id, &params.database)?;
        let database = params.database.clone();
        let read_only = params.read_only;
        let pool = mysql::connect(params).await?;
        self.sessions.insert(
            (id, database.clone()),
            DbConn::MySql {
                pool,
                session: Arc::default(),
                read_only,
            },
        );
        self.register_first_database_as_active(id, &database);
        Ok(())
    }

    /// Opens an MSSQL connection for `params.database`, registering it under
    /// `(id, params.database)`. Async, same runtime guidance as Postgres.
    pub async fn connect_mssql(
        &mut self,
        id: ConnectionId,
        params: NetworkConnectParams,
    ) -> Result<(), DatabaseError> {
        self.reject_if_database_already_connected(id, &params.database)?;
        let database = params.database.clone();
        let client = mssql::connect(params.clone()).await?;
        self.sessions.insert(
            (id, database.clone()),
            DbConn::MsSql(Arc::new(AsyncMutex::new(Some(client))), Arc::new(params)),
        );
        self.register_first_database_as_active(id, &database);
        Ok(())
    }

    /// Opens an Oracle connection to the service named `params.database`,
    /// registering it under `(id, params.database)`. The driver is
    /// synchronous; `oracle::connect` moves the blocking work onto
    /// `spawn_blocking`, so callers need a tokio runtime but not a thread of
    /// their own.
    pub async fn connect_oracle(
        &mut self,
        id: ConnectionId,
        params: NetworkConnectParams,
    ) -> Result<(), DatabaseError> {
        self.reject_if_database_already_connected(id, &params.database)?;
        let database = params.database.clone();
        let client = oracle::connect(params).await?;
        self.sessions
            .insert((id, database.clone()), DbConn::Oracle(client));
        self.register_first_database_as_active(id, &database);
        Ok(())
    }

    /// True when `id` has at least one live session, across any database.
    pub fn is_connected(&self, id: ConnectionId) -> bool {
        self.sessions.keys().any(|(conn_id, _)| *conn_id == id)
    }

    /// True when the specific `database` on `id` has a live session.
    pub fn is_database_connected(&self, id: ConnectionId, database: &str) -> bool {
        self.sessions.contains_key(&(id, database.to_string()))
    }

    /// The database names that have live sessions on `id` (excluding the
    /// SQLite empty-database slot), sorted. Used by the panel's `+ Add
    /// Database` picker.
    pub fn live_databases(&self, id: ConnectionId) -> Vec<String> {
        let mut names: Vec<String> = self
            .sessions
            .keys()
            .filter(|(conn_id, db)| *conn_id == id && !db.is_empty())
            .map(|(_, db)| db.clone())
            .collect();
        names.sort();
        names
    }

    /// Routes the connection-level entry points to `database` on `id`. The
    /// panel calls this when a database tab is selected, so re-selecting an
    /// already-connected database never re-dials it.
    pub fn set_active_database(&mut self, id: ConnectionId, database: &str) {
        if self.sessions.contains_key(&(id, database.to_string())) {
            self.active.insert(id, database.to_string());
        }
    }

    /// The database name `id`'s connection-level entry points currently route
    /// to.
    pub fn active_database(&self, id: ConnectionId) -> Option<String> {
        self.active.get(&id).cloned()
    }

    fn reject_if_database_already_connected(
        &self,
        id: ConnectionId,
        database: &str,
    ) -> Result<(), DatabaseError> {
        if self.sessions.contains_key(&(id, database.to_string())) {
            return Err(DatabaseError::Connection(format!(
                "database {} is already connected on this connection",
                database
            )));
        }
        Ok(())
    }

    /// Closes and removes *every* live session registered under `id` (all its
    /// databases), leaving the connection fully disconnected. Dropping each
    /// `DbConn` closes whichever driver handle it holds.
    pub fn disconnect(&mut self, id: ConnectionId) -> Result<(), DatabaseError> {
        let removed: Vec<(ConnectionId, String)> = self
            .sessions
            .keys()
            .filter(|(conn_id, _)| *conn_id == id)
            .cloned()
            .collect();
        if removed.is_empty() {
            return Err(DatabaseError::NotFound(id));
        }
        for key in removed {
            self.sessions.remove(&key);
        }
        self.active.remove(&id);
        Ok(())
    }

    /// Closes just the live session for `database` on `id`, leaving any other
    /// still-connected databases on the same connection alive. If this was
    /// the connection's active database, another still-connected database
    /// (if any) becomes active.
    pub fn disconnect_database(
        &mut self,
        id: ConnectionId,
        database: &str,
    ) -> Result<(), DatabaseError> {
        let key = (id, database.to_string());
        if self.sessions.remove(&key).is_none() {
            return Err(DatabaseError::NotFound(id));
        }
        if self.active.get(&id).map(String::as_str) == Some(database) {
            self.active.remove(&id);
            if let Some(next) = self.live_databases(id).into_iter().next() {
                self.active.insert(id, next);
            }
        }
        Ok(())
    }

    /// Returns a cloned handle to the live SQLite connection registered under
    /// `id`, so callers (schema fetch, query) can run off the main thread
    /// without holding a live borrow of the registry. SQLite registers under
    /// the empty database name.
    pub fn sqlite_handle(&self, id: ConnectionId) -> Option<Arc<Mutex<SqliteConnection>>> {
        match self.sessions.get(&(id, String::new())) {
            Some(DbConn::Sqlite(conn, _)) => Some(conn.clone()),
            _ => None,
        }
    }

    /// Fetches `id`'s schema for its active database, dispatching to whatever
    /// driver that session is actually connected with — callers don't need
    /// their own per-type match.
    pub async fn fetch_schema(
        &self,
        id: ConnectionId,
    ) -> Result<crate::metadata::Schema, DatabaseError> {
        let database = self
            .active_database(id)
            .ok_or(DatabaseError::NotFound(id))?;
        self.fetch_schema_database(id, &database).await
    }

    /// Fetches the schema of one specific live database session on `id`.
    pub async fn fetch_schema_database(
        &self,
        id: ConnectionId,
        database: &str,
    ) -> Result<crate::metadata::Schema, DatabaseError> {
        match self.sessions.get(&(id, database.to_string())) {
            None => Err(DatabaseError::NotFound(id)),
            Some(DbConn::Sqlite(conn, _)) => {
                let conn = conn.lock().unwrap();
                sqlite::fetch_schema(&conn)
            }
            Some(DbConn::Postgres { client, .. }) => {
                let client = client.lock().await;
                postgres::fetch_schema(&client).await
            }
            Some(DbConn::MySql { pool, .. }) => mysql::fetch_schema(pool).await,
            Some(DbConn::MsSql(client, params)) => {
                let mut slot = client.lock().await;
                mssql::fetch_schema(open_mssql(&mut slot, params).await?).await
            }
            Some(DbConn::Oracle(client)) => oracle::fetch_schema(client).await,
        }
    }

    /// Runs one ad-hoc SQL statement against `id`'s active database session —
    /// the SQL workbench's entry point.
    pub async fn execute_query(
        &self,
        id: ConnectionId,
        sql: &str,
    ) -> Result<crate::query::QueryResult, DatabaseError> {
        let database = self
            .active_database(id)
            .ok_or(DatabaseError::NotFound(id))?;
        self.execute_query_database(id, &database, sql).await
    }

    /// Runs one ad-hoc SQL statement against a specific live database session
    /// on `id`.
    pub async fn execute_query_database(
        &self,
        id: ConnectionId,
        database: &str,
        sql: &str,
    ) -> Result<crate::query::QueryResult, DatabaseError> {
        self.session(id, database)
            .ok_or(DatabaseError::NotFound(id))?
            .execute(sql, &CancellationToken::new())
            .await
    }

    /// A handle to one live session. It runs queries without borrowing the
    /// registry, so a slow one holds up nothing else.
    pub fn session(&self, id: ConnectionId, database: &str) -> Option<Session> {
        self.sessions
            .get(&(id, database.to_string()))
            .cloned()
            .map(Session)
    }
}

/// The SQL Server client in `slot`, connecting first if there is none.
async fn open_mssql<'a>(
    slot: &'a mut Option<mssql::MsSqlClient>,
    params: &NetworkConnectParams,
) -> Result<&'a mut mssql::MsSqlClient, DatabaseError> {
    Ok(match slot {
        Some(client) => client,
        None => slot.insert(mssql::connect(params.clone()).await?),
    })
}

/// How long a cancel request gets before it is sent again. The server ignores
/// one that arrives before the statement has started.
const CANCEL_RETRY: Duration = Duration::from_millis(500);

/// See [`ConnectionRegistry::session`].
#[derive(Clone)]
pub struct Session(DbConn);

impl Session {
    /// Whether cancelling stops the query. The Oracle driver cannot.
    pub fn can_cancel(&self) -> bool {
        !matches!(self.0, DbConn::Oracle(_))
    }

    /// Runs `sql`, stopping early with [`DatabaseError::Cancelled`] once
    /// `cancel` is cancelled. Needs a tokio runtime.
    /// Whether `error`, from [`Self::execute`], came with the session being
    /// lost. Only PostgreSQL and MySQL keep one that can be.
    pub async fn lost_connection(&self, error: &str) -> bool {
        match &self.0 {
            DbConn::Postgres { client, .. } => client.lock().await.is_closed(),
            DbConn::MySql { .. } => error.contains("connection was lost"),
            _ => false,
        }
    }

    pub async fn execute(
        &self,
        sql: &str,
        cancel: &CancellationToken,
    ) -> Result<QueryResult, DatabaseError> {
        if cancel.is_cancelled() {
            return Err(DatabaseError::Cancelled);
        }
        match &self.0 {
            DbConn::Sqlite(conn, interrupt) => {
                let conn = conn.clone();
                let sql = sql.to_owned();
                let task = tokio::task::spawn_blocking(move || {
                    let conn = conn.lock().map_err(|_| {
                        DatabaseError::Connection("the SQLite connection is unusable".into())
                    })?;
                    sqlite::execute_query(&conn, &sql)
                });
                let query = async {
                    task.await.map_err(|e| {
                        DatabaseError::Connection(format!("SQLite worker failed: {e}"))
                    })?
                };
                run_cancellable(query, cancel, || async { interrupt.interrupt() }).await
            }
            DbConn::Postgres {
                client,
                cancel: token,
                ssl,
                read_only,
            } => {
                let client = client.lock().await;
                // The session's default can be switched off by the SQL itself. A
                // transaction of its own cannot, and rolling it back undoes any
                // setting the SQL changed.
                if *read_only {
                    postgres::begin_read_only(&client).await?;
                }
                let outcome =
                    run_cancellable(postgres::execute_query(&client, sql), cancel, || async {
                        if let Err(error) = postgres::cancel(token.clone(), *ssl).await {
                            log::warn!("{error}");
                        }
                    })
                    .await;
                if *read_only {
                    postgres::roll_back(&client).await?;
                }
                outcome
            }
            DbConn::MySql {
                pool,
                session,
                read_only,
            } => {
                let sql_error = |e: mysql_async::Error| DatabaseError::Query(e.to_string());
                let mut slot = session.lock().await;
                let mut conn = match slot.take() {
                    Some(conn) => conn,
                    None => pool.get_conn().await.map_err(sql_error)?,
                };
                let thread = conn.id();
                let outcome = run_cancellable(
                    mysql::execute_query(&mut conn, sql),
                    cancel,
                    || async move {
                        let killed = async {
                            let mut killer = pool.get_conn().await?;
                            killer.query_drop(format!("KILL QUERY {thread}")).await
                        };
                        if let Err(error) = killed.await {
                            log::warn!("failed to cancel: {error}");
                        }
                    },
                )
                .await;
                // A lost session is not replaced until the next statement, so
                // nothing meant for a transaction runs outside it unnoticed.
                if let Err(error) = &outcome
                    && conn.ping().await.is_err()
                {
                    return Err(DatabaseError::Connection(format!(
                        "the connection was lost, and any open transaction was rolled back. \
                         Run it again to use a new session.\n{error}"
                    )));
                }
                // A read-only session goes back to the pool, which resets it,
                // so SQL cannot switch writing on for what runs next.
                if !*read_only {
                    *slot = Some(conn);
                }
                outcome
            }
            DbConn::MsSql(client, params) => {
                let mut slot = client.lock().await;
                let client = open_mssql(&mut slot, params).await?;
                let outcome = tokio::select! {
                    outcome = mssql::execute_query(client, sql) => Some(outcome),
                    () = cancel.cancelled() => None,
                };
                match outcome {
                    Some(outcome) => outcome,
                    None => {
                        // tiberius cannot cancel. Closing the session makes
                        // the server abort the statement and roll it back.
                        // If it cannot be opened again now, the next query does.
                        *slot = None;
                        if let Err(error) = open_mssql(&mut slot, params).await {
                            log::warn!("{error}");
                        }
                        Err(DatabaseError::Cancelled)
                    }
                }
            }
            DbConn::Oracle(client) => oracle::execute_query(client, sql).await,
        }
    }
}

/// Runs `query`; once `cancel` fires, calls `stop` until the query ends. A
/// query that finishes anyway keeps its result, so a change that was applied
/// is never reported as cancelled.
async fn run_cancellable<Stop, Stopping>(
    query: impl Future<Output = Result<QueryResult, DatabaseError>>,
    cancel: &CancellationToken,
    stop: Stop,
) -> Result<QueryResult, DatabaseError>
where
    Stop: Fn() -> Stopping,
    Stopping: Future<Output = ()>,
{
    let mut query = std::pin::pin!(query);
    tokio::select! {
        outcome = &mut query => return outcome,
        () = cancel.cancelled() => {}
    }
    loop {
        stop().await;
        if let Ok(outcome) = tokio::time::timeout(CANCEL_RETRY, &mut query).await {
            return outcome.map_err(|_| DatabaseError::Cancelled);
        }
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;

    const ENDLESS: &str = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) \
                           SELECT count(*) FROM n";

    fn sqlite_session() -> (tempfile::TempPath, Session) {
        let file = tempfile::NamedTempFile::new().unwrap();
        sqlite::connect(file.path().to_str().unwrap()).unwrap();
        let path = file.into_temp_path();
        let mut registry = ConnectionRegistry::new();
        let id = ConnectionId(1);
        registry.connect_sqlite(id, path.to_str().unwrap()).unwrap();
        (path, registry.session(id, "").unwrap())
    }

    #[test]
    fn a_running_query_can_be_cancelled_and_the_session_still_works() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (_path, session) = sqlite_session();
            let cancel = CancellationToken::new();
            let canceller = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                canceller.cancel();
            });
            let outcome = session.execute(ENDLESS, &cancel).await;
            assert!(
                matches!(outcome, Err(DatabaseError::Cancelled)),
                "{outcome:?}"
            );

            let after = session.execute("SELECT 1", &CancellationToken::new()).await;
            assert_eq!(after.unwrap().rows.len(), 1);
        });
    }

    #[test]
    fn a_read_only_sqlite_session_refuses_writes() {
        let file = tempfile::NamedTempFile::new().unwrap();
        sqlite::connect(file.path().to_str().unwrap()).unwrap();
        let mut registry = ConnectionRegistry::new();
        let id = ConnectionId(1);
        registry.connect_sqlite(id, file.path().to_str().unwrap()).unwrap();
        registry.make_sqlite_read_only(id).unwrap();
        let conn = registry.sqlite_handle(id).unwrap();
        assert!(sqlite::execute_query(&conn.lock().unwrap(), "CREATE TABLE t (a)").is_err());
    }

    /// Needs a PostgreSQL server on localhost; set `POSTGRES_TEST_USER`,
    /// `POSTGRES_TEST_PASSWORD` and `POSTGRES_TEST_DATABASE`.
    #[test]
    #[ignore]
    fn a_read_only_postgres_session_stays_read_only() {
        let var = |name: &str| std::env::var(name).unwrap_or_default();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut registry = ConnectionRegistry::new();
            let id = ConnectionId(1);
            let params = NetworkConnectParams {
                host: "localhost".into(),
                port: 5432,
                database: var("POSTGRES_TEST_DATABASE"),
                username: var("POSTGRES_TEST_USER"),
                password: var("POSTGRES_TEST_PASSWORD"),
                ssl: false,
                read_only: true,
                trust_server_certificate: false,
            };
            let database = params.database.clone();
            registry.connect_postgres(id, params).await.unwrap();
            let session = registry.session(id, &database).unwrap();
            let run = async |sql: &str| session.execute(sql, &CancellationToken::new()).await;

            run("SET default_transaction_read_only = off")
                .await
                .unwrap();
            run("CREATE TABLE forge_read_only_probe (a int)")
                .await
                .unwrap_err();
            // The failed statement leaves the session usable.
            assert_eq!(run("SELECT 1").await.unwrap().rows.len(), 1);
        });
    }

    async fn mysql_registry(read_only: bool) -> (ConnectionRegistry, ConnectionId, String) {
        let var = |name: &str| std::env::var(name).unwrap_or_default();
        let params = NetworkConnectParams {
            host: "localhost".into(),
            port: var("MYSQL_TEST_PORT").parse().unwrap_or(3306),
            database: var("MYSQL_TEST_DATABASE"),
            username: var("MYSQL_TEST_USER"),
            password: var("MYSQL_TEST_PASSWORD"),
            ssl: false,
            read_only,
            trust_server_certificate: false,
        };
        let database = params.database.clone();
        let mut registry = ConnectionRegistry::new();
        let id = ConnectionId(1);
        registry.connect_mysql(id, params).await.unwrap();
        (registry, id, database)
    }

    /// Needs a MySQL or MariaDB server on localhost; set `MYSQL_TEST_USER`,
    /// `MYSQL_TEST_PASSWORD`, `MYSQL_TEST_DATABASE` and `MYSQL_TEST_PORT`.
    #[test]
    #[ignore]
    fn mysql_statements_share_one_session() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (registry, id, database) = mysql_registry(false).await;
            let session = registry.session(id, &database).unwrap();
            let run = async |sql: &str| session.execute(sql, &CancellationToken::new()).await;

            // A temporary table is gone with its session, so nothing is left.
            run("CREATE TEMPORARY TABLE forge_tx_probe (id INT) ENGINE = InnoDB")
                .await
                .unwrap();
            run("INSERT INTO forge_tx_probe VALUES (1), (2), (3)")
                .await
                .unwrap();
            run("START TRANSACTION").await.unwrap();
            run("DELETE FROM forge_tx_probe").await.unwrap();
            run("ROLLBACK").await.unwrap();
            let count = run("SELECT COUNT(*) FROM forge_tx_probe").await.unwrap();
            assert_eq!(count.rows[0][0].as_deref(), Some("3"));

            // A failed statement keeps the session.
            run("SELECT * FROM forge_no_such_table").await.unwrap_err();
            run("SELECT * FROM forge_tx_probe").await.unwrap();

            let own = run("SELECT CONNECTION_ID()").await.unwrap().rows[0][0]
                .clone()
                .unwrap();
            let (other, other_id, other_database) = mysql_registry(false).await;
            other
                .execute_query_database(other_id, &other_database, &format!("KILL {own}"))
                .await
                .unwrap();
            let lost = run("SELECT 1").await.unwrap_err().to_string();
            assert!(lost.contains("connection was lost"), "{lost}");
            assert_eq!(run("SELECT 1").await.unwrap().rows.len(), 1);
        });
    }

    /// Needs the same server as the test above.
    #[test]
    #[ignore]
    fn a_read_only_mysql_session_stays_read_only() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (registry, id, database) = mysql_registry(true).await;
            let session = registry.session(id, &database).unwrap();
            let run = async |sql: &str| session.execute(sql, &CancellationToken::new()).await;

            run("SET SESSION TRANSACTION READ WRITE").await.unwrap();
            run("CREATE TABLE forge_read_only_probe (a INT)")
                .await
                .unwrap_err();
        });
    }

    #[test]
    fn rows_past_the_limit_are_dropped_and_flagged() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (_path, session) = sqlite_session();
            let sql = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n \
                       WHERE i < 10001) SELECT i FROM n";
            let result = session
                .execute(sql, &CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(result.rows.len(), crate::query::MAX_ROWS);
            assert!(result.truncated);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_sqlite_file() -> tempfile::TempPath {
        let file = tempfile::NamedTempFile::new().unwrap();
        sqlite::connect(file.path().to_str().unwrap()).unwrap();
        file.into_temp_path()
    }

    #[test]
    fn connects_to_a_valid_sqlite_file() {
        let path = temp_sqlite_file();
        let mut registry = ConnectionRegistry::new();
        let id = ConnectionId(1);

        registry.connect_sqlite(id, path.to_str().unwrap()).unwrap();

        assert!(registry.is_connected(id));
        assert!(registry.is_database_connected(id, ""));
    }

    #[test]
    fn rejects_an_invalid_path() {
        let dir = tempfile::tempdir().unwrap();
        let missing_path = dir.path().join("does-not-exist.db");
        let mut registry = ConnectionRegistry::new();

        let result = registry.connect_sqlite(ConnectionId(1), missing_path.to_str().unwrap());

        assert!(result.is_err());
        assert!(!registry.is_connected(ConnectionId(1)));
    }

    #[test]
    fn rejects_a_non_sqlite_file() {
        let mut not_sqlite = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut not_sqlite, b"not a sqlite database").unwrap();
        let mut registry = ConnectionRegistry::new();

        let result = registry.connect_sqlite(ConnectionId(1), not_sqlite.path().to_str().unwrap());

        assert!(result.is_err());
    }

    #[test]
    fn rejects_connecting_a_duplicate_id() {
        let path = temp_sqlite_file();
        let mut registry = ConnectionRegistry::new();

        let id = ConnectionId(1);
        registry.connect_sqlite(id, path.to_str().unwrap()).unwrap();

        let result = registry.connect_sqlite(id, path.to_str().unwrap());

        assert!(result.is_err());
    }

    #[test]
    fn disconnect_removes_a_live_connection() {
        let path = temp_sqlite_file();
        let mut registry = ConnectionRegistry::new();

        let id = ConnectionId(1);
        registry.connect_sqlite(id, path.to_str().unwrap()).unwrap();

        registry.disconnect(id).unwrap();

        assert!(!registry.is_connected(id));
    }

    #[test]
    fn disconnecting_a_missing_connection_errors() {
        let mut registry = ConnectionRegistry::new();

        let result = registry.disconnect(ConnectionId(1));

        assert!(result.is_err());
    }

    #[test]
    fn sqlite_handle_is_available_after_connect() {
        let path = temp_sqlite_file();
        let mut registry = ConnectionRegistry::new();

        let id = ConnectionId(1);
        registry.connect_sqlite(id, path.to_str().unwrap()).unwrap();

        let handle = registry.sqlite_handle(id);

        assert!(handle.is_some());
    }

    #[test]
    fn sqlite_handle_missing_when_not_connected() {
        let registry = ConnectionRegistry::new();

        assert!(registry.sqlite_handle(ConnectionId(1)).is_none());
    }

    #[test]
    fn live_databases_tracks_the_dialed_database() {
        let path = temp_sqlite_file();
        let mut registry = ConnectionRegistry::new();

        let id = ConnectionId(1);
        registry.connect_sqlite(id, path.to_str().unwrap()).unwrap();

        let dbs = registry.live_databases(id);

        assert!(dbs.is_empty());
        assert!(registry.active_database(id).is_some());
    }
}
