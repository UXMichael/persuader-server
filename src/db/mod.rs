//! One interface to the databases the server can work with: PostgreSQL, MariaDB, SQL Server and Oracle.
//!
//! SQL is written once, in the part of the language that all four understand, with `$1` for parameters and the words
//! in braces of [`Kind::word`] for what they name differently. What is not available: `RETURNING` (change, then read
//! in the same transaction), `ON CONFLICT` (insert and look at [`Error::is_unique_violation`]), `LIMIT` (use
//! `ORDER BY ... OFFSET 0 ROWS FETCH NEXT n ROWS ONLY`), arrays, and columns named like a keyword of one of them
//! (`key`, `level`, `comment`, `date`, `number`, `order`).

pub mod create;
mod mariadb;
pub mod migrate;
mod mssql;
mod oracle;
mod postgres;
mod value;

pub use value::{Row, ToValue, Value};

use std::{fmt, sync::Arc};
use url::Url;

/// Connections of one server to the database.
const CONNECTIONS: u32 = 10;
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Postgres,
    MariaDb,
    Mssql,
    Oracle,
}

impl Kind {
    pub fn of(url: &Url) -> Result<Self> {
        match url.scheme() {
            "postgres" | "postgresql" => Ok(Self::Postgres),
            "mariadb" | "mysql" => Ok(Self::MariaDb),
            "mssql" | "sqlserver" => Ok(Self::Mssql),
            "oracle" => Ok(Self::Oracle),
            other => Err(Error::new(format!(
                "unknown database {other}://, use postgres://, mariadb://, mssql:// or oracle://"
            ))),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::MariaDb => "MariaDB",
            Self::Mssql => "SQL Server",
            Self::Oracle => "Oracle",
        }
    }

    /// What stands for `{word}` in SQL. Times are UTC everywhere.
    fn word(self, word: &str) -> Option<&'static str> {
        let index = self as usize;
        let words = match word {
            "now" => ["now()", "utc_timestamp(6)", "sysutcdatetime()", "sys_extract_utc(systimestamp)"],
            // Types of columns
            "uuid" => ["uuid", "char(36) character set ascii", "uniqueidentifier", "varchar2(36)"],
            // A SHA-256
            "hash" => ["bytea", "varbinary(32)", "varbinary(32)", "raw(32)"],
            // Up to 255 characters, can have an index. Upper and lower case differ, as in PostgreSQL.
            "key" => [
                "text",
                "varchar(255) character set utf8mb4 collate utf8mb4_nopad_bin",
                "nvarchar(255) collate Latin1_General_100_BIN2",
                "varchar2(255 char)",
            ],
            // Any length, no index. Never `NOT NULL`: to Oracle an empty text is NULL. It is read as empty text.
            "text" => ["text", "longtext character set utf8mb4", "nvarchar(max)", "clob"],
            // Keeps the order of the keys.
            "json" => ["json", "longtext character set utf8mb4", "nvarchar(max)", "clob"],
            "bytes" => ["bytea", "longblob", "varbinary(max)", "blob"],
            "time" => ["timestamptz", "datetime(6)", "datetime2(6)", "timestamp(6)"],
            "long" => ["bigint", "bigint", "bigint", "number(19)"],
            "bool" => ["boolean", "boolean", "bit", "number(1)"],
            "double" => ["double precision", "double", "float", "binary_double"],
            // For a primary key of several texts: SQL Server allows only 900 bytes in a clustered one.
            "nonclustered" => ["", "", "nonclustered", ""],
            _ => return None,
        };
        Some(words[index])
    }

    /// The SQL as this database expects it, and the parameters in the order in which it reads them.
    fn translate(self, sql: &str, parameters: Vec<Value>) -> Result<(String, Vec<Value>)> {
        let mut result = String::with_capacity(sql.len() + 32);
        let mut order = Vec::new();
        let mut rest = sql;
        while let Some(at) = rest.find(['\'', '$', '{']) {
            result.push_str(&rest[..at]);
            let tail = &rest[at..];
            let length = match tail.as_bytes()[0] {
                b'\'' => {
                    let end = tail[1..].find('\'').ok_or_else(|| Error::new("SQL with an open text"))? + 2;
                    result.push_str(&tail[..end]);
                    end
                }
                b'{' => {
                    let end = tail.find('}').ok_or_else(|| Error::new("SQL with an open brace"))?;
                    let word = &tail[1..end];
                    result.push_str(
                        self.word(word)
                            .ok_or_else(|| Error::new(format!("SQL with the unknown word {{{word}}}")))?,
                    );
                    end + 1
                }
                _ => {
                    let digits = tail[1..].bytes().take_while(u8::is_ascii_digit).count();
                    let index: usize = tail[1..=digits]
                        .parse()
                        .ok()
                        .filter(|index| (1..=parameters.len()).contains(index))
                        .ok_or_else(|| Error::new("SQL with a parameter that has no value"))?;
                    match self {
                        Self::Postgres => result.push_str(&tail[..=digits]),
                        Self::Mssql => result.push_str(&format!("@P{index}")),
                        // These two count the places, not the parameters.
                        Self::MariaDb | Self::Oracle => {
                            order.push(index - 1);
                            match self {
                                Self::MariaDb => result.push('?'),
                                _ => result.push_str(&format!(":p{}", order.len())),
                            }
                        }
                    }
                    digits + 1
                }
            };
            rest = &tail[length..];
        }
        result.push_str(rest);
        let parameters = match self {
            Self::MariaDb | Self::Oracle => {
                order.into_iter().map(|index| parameters[index].clone()).collect()
            }
            _ => parameters,
        };
        Ok((result, parameters))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub struct Error {
    unique_violation: bool,
    source: anyhow::Error,
}

impl Error {
    pub fn new(message: impl fmt::Display) -> Self {
        Self { unique_violation: false, source: anyhow::anyhow!("{message}") }
    }

    fn from_driver(error: impl std::error::Error + Send + Sync + 'static, unique_violation: bool) -> Self {
        Self { unique_violation, source: error.into() }
    }

    /// The entry exists already.
    pub fn is_unique_violation(&self) -> bool {
        self.unique_violation
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        write!(formatter, "database: {}", self.source)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.source()
    }
}

/// What a statement did: rows of a query, or how many rows it changed.
#[derive(Default)]
struct Outcome {
    rows: Vec<Row>,
    affected: u64,
}

#[derive(Clone)]
pub struct Db {
    kind: Kind,
    pool: Pool,
}

#[derive(Clone)]
enum Pool {
    Postgres(sqlx::PgPool),
    MariaDb(sqlx::MySqlPool),
    Mssql(mssql_rs::Pool),
    Oracle(Arc<oracledb::Pool>),
}

/// Receives the rows of [`Transaction::stream`].
type Each<'a> = dyn FnMut(Row) -> Result<()> + Send + 'a;

/// A transaction, read committed. Dropping it takes everything back.
pub struct Transaction {
    kind: Kind,
    connection: Connection,
}

enum Connection {
    Postgres(sqlx::Transaction<'static, sqlx::Postgres>),
    MariaDb(sqlx::Transaction<'static, sqlx::MySql>),
    Mssql(mssql::Transaction),
    Oracle(oracle::Transaction),
}

impl Db {
    pub async fn connect(url: &str) -> Result<Self> {
        let url = Url::parse(url).map_err(|error| Error::new(format!("the address is wrong: {error}")))?;
        let kind = Kind::of(&url)?;
        let pool = match kind {
            Kind::Postgres => Pool::Postgres(postgres::connect(&url).await?),
            Kind::MariaDb => Pool::MariaDb(mariadb::connect(&url).await?),
            Kind::Mssql => Pool::Mssql(mssql::connect(&url).await?),
            Kind::Oracle => Pool::Oracle(oracle::connect(&url).await?),
        };
        Ok(Self { kind, pool })
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub async fn query(&self, sql: &str, parameters: Vec<Value>) -> Result<Vec<Row>> {
        Ok(self.run(sql, parameters, true).await?.rows)
    }

    pub async fn query_one(&self, sql: &str, parameters: Vec<Value>) -> Result<Option<Row>> {
        Ok(self.query(sql, parameters).await?.into_iter().next())
    }

    /// Returns the number of rows that the statement found.
    pub async fn execute(&self, sql: &str, parameters: Vec<Value>) -> Result<u64> {
        Ok(self.run(sql, parameters, false).await?.affected)
    }

    async fn run(&self, sql: &str, parameters: Vec<Value>, query: bool) -> Result<Outcome> {
        let (sql, parameters) = self.kind.translate(sql, parameters)?;
        match &self.pool {
            Pool::Postgres(pool) => {
                let mut connection = pool.acquire().await.map_err(postgres::error)?;
                postgres::run(&mut connection, sql, parameters, query).await
            }
            Pool::MariaDb(pool) => {
                let mut connection = pool.acquire().await.map_err(mariadb::error)?;
                mariadb::run(&mut connection, sql, parameters, query).await
            }
            Pool::Mssql(pool) => {
                let mut connection = mssql::acquire(pool).await?;
                mssql::run(&mut connection, sql, parameters, query).await
            }
            Pool::Oracle(pool) => oracle::run(pool.clone(), sql, parameters, query).await,
        }
    }

    pub async fn begin(&self) -> Result<Transaction> {
        let connection = match &self.pool {
            Pool::Postgres(pool) => Connection::Postgres(pool.begin().await.map_err(postgres::error)?),
            Pool::MariaDb(pool) => Connection::MariaDb(pool.begin().await.map_err(mariadb::error)?),
            Pool::Mssql(pool) => Connection::Mssql(mssql::Transaction::begin(pool).await?),
            Pool::Oracle(pool) => Connection::Oracle(oracle::Transaction::begin(pool.clone()).await?),
        };
        Ok(Transaction { kind: self.kind, connection })
    }
}

impl Transaction {
    /// Shows only what was there at this moment, whatever others change meanwhile. Before the first query.
    pub async fn freeze(&mut self) -> Result<()> {
        let sql = match &mut self.connection {
            Connection::Postgres(_) => "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY",
            Connection::MariaDb(connection) => return mariadb::freeze(connection).await,
            // Others have to wait before they change what was read. A snapshot would have to be allowed first.
            Connection::Mssql(_) => "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
            Connection::Oracle(_) => "SET TRANSACTION READ ONLY",
        };
        self.execute(sql, vec![]).await.map(drop)
    }

    pub async fn query(&mut self, sql: &str, parameters: Vec<Value>) -> Result<Vec<Row>> {
        Ok(self.run(sql, parameters, true).await?.rows)
    }

    pub async fn query_one(&mut self, sql: &str, parameters: Vec<Value>) -> Result<Option<Row>> {
        Ok(self.query(sql, parameters).await?.into_iter().next())
    }

    /// Returns the number of rows that the statement found.
    pub async fn execute(&mut self, sql: &str, parameters: Vec<Value>) -> Result<u64> {
        Ok(self.run(sql, parameters, false).await?.affected)
    }

    /// Like `query`, for more rows than fit into memory. An error of `each` ends it.
    pub async fn stream(&mut self, sql: &str, each: &mut Each<'_>) -> Result<()> {
        let (sql, _) = self.kind.translate(sql, vec![])?;
        match &mut self.connection {
            Connection::Postgres(connection) => postgres::stream(connection, sql, each).await,
            Connection::MariaDb(connection) => mariadb::stream(connection, sql, each).await,
            Connection::Mssql(connection) => connection.stream(sql, each).await,
            Connection::Oracle(connection) => connection.stream(sql, each).await,
        }
    }

    async fn run(&mut self, sql: &str, parameters: Vec<Value>, query: bool) -> Result<Outcome> {
        let (sql, parameters) = self.kind.translate(sql, parameters)?;
        match &mut self.connection {
            Connection::Postgres(connection) => postgres::run(connection, sql, parameters, query).await,
            Connection::MariaDb(connection) => mariadb::run(connection, sql, parameters, query).await,
            Connection::Mssql(connection) => connection.run(sql, parameters, query).await,
            Connection::Oracle(connection) => connection.run(sql, parameters, query).await,
        }
    }

    pub async fn commit(self) -> Result<()> {
        match self.connection {
            Connection::Postgres(connection) => connection.commit().await.map_err(postgres::error),
            Connection::MariaDb(connection) => connection.commit().await.map_err(mariadb::error),
            Connection::Mssql(connection) => connection.commit().await,
            Connection::Oracle(connection) => connection.commit().await,
        }
    }
}

/// User, password and other parts of an address are percent-encoded.
fn decoded(part: &str) -> Result<String> {
    percent_encoding::percent_decode_str(part)
        .decode_utf8()
        .map(|part| part.into_owned())
        .map_err(|_| Error::new("the address contains characters that are not UTF-8"))
}

/// The options behind `?` of an address, as far as `known` names them.
fn options<const N: usize>(url: &Url, known: [&str; N]) -> Result<[Option<String>; N]> {
    let mut values = [const { None }; N];
    for (name, value) in url.query_pairs() {
        let index = known.iter().position(|known| *known == name).ok_or_else(|| {
            Error::new(format!("unknown option {name} in the address, there are: {}", known.join(", ")))
        })?;
        values[index] = Some(value.into_owned());
    }
    Ok(values)
}

fn flag(name: &str, value: Option<String>, default: bool) -> Result<bool> {
    match value.as_deref() {
        None => Ok(default),
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        Some(_) => Err(Error::new(format!("the option {name} in the address must be true or false"))),
    }
}

/// Values for the parameters `$1`, `$2`, ... of a statement.
#[macro_export]
macro_rules! values {
    ($($value:expr),* $(,)?) => { vec![$($crate::db::ToValue::to_value(&$value)),*] };
}

#[cfg(test)]
pub mod tests;
