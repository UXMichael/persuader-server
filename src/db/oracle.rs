//! Oracle, through the driver of Oracle, which needs no Oracle client. It blocks, so it runs on threads of its own.
//!
//! Address: `oracle://user:password@host:1521/service`, with the options `tls` (default `false`) and `wallet`
//! (directory of a wallet with certificates).

use super::{CONNECT_TIMEOUT, CONNECTIONS, Error, Outcome, Result, Row, Value, decoded, flag, options};
use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};
use oracledb::{Config, Connection, OracleTimestamp, Pool, PoolConfig, ToDbValue};
use std::sync::Arc;
use tokio::sync::mpsc;
use url::Url;

const UNIQUE_VIOLATION: usize = 1;
/// Rows that [`Transaction::stream`] holds in memory. They can have large files in them.
const STREAMED_ROWS: u32 = 10;

pub async fn connect(url: &Url) -> Result<Arc<Pool>> {
    let [tls, wallet] = options(url, ["tls", "wallet"])?;
    let protocol = if flag("tls", tls, false)? { "tcps" } else { "tcp" };
    let service = decoded(url.path().trim_start_matches('/'))?;
    let host = url.host_str().unwrap_or("localhost");
    let mut config = Config::default()
        .set_credentials(&decoded(url.username())?, &decoded(url.password().unwrap_or_default())?)
        .set_transport_connect_timeout(Some(CONNECT_TIMEOUT))
        .set_program("persuader-server")
        .map_err(error)?;
    if let Some(wallet) = wallet {
        config = config.set_wallet_location(wallet);
    }
    let config = config
        .set_connect_string(&format!("{protocol}://{host}:{}/{service}", url.port().unwrap_or(1521)))
        .map_err(error)?;
    let config = PoolConfig::from_connection_config(config)
        .set_min_connections(1)
        .set_max_connections(CONNECTIONS as usize)
        .set_connection_increment(1);
    blocking(move || {
        let pool = oracledb::create_pool(config).map_err(error)?;
        pool.acquire().map_err(error)?.ping().map_err(error)?;
        Ok(Arc::new(pool))
    })
    .await
}

fn error(error: oracledb::Error) -> Error {
    let unique = error.db_error_code() == Some(UNIQUE_VIOLATION);
    Error::from_driver(error, unique)
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(Error::new)?
}

pub async fn run(pool: Arc<Pool>, sql: String, parameters: Vec<Value>, query: bool) -> Result<Outcome> {
    blocking(move || {
        let connection = pool.acquire().map_err(error)?;
        let outcome = run_on(&connection, &sql, parameters, query)?;
        if !query {
            connection.commit().map_err(error)?;
        }
        Ok(outcome)
    })
    .await
}

fn run_on(connection: &Connection, sql: &str, parameters: Vec<Value>, query: bool) -> Result<Outcome> {
    let parameters = parameters.into_iter().map(parameter).collect::<Result<Vec<_>>>()?;
    let parameters: Vec<&dyn ToDbValue> = parameters.iter().map(|value| &**value).collect();
    if !query {
        let affected = connection.execute(sql, &parameters).map_err(error)?.rows_affected();
        return Ok(Outcome { affected, ..Outcome::default() });
    }
    let cursor = connection.query(sql, &parameters).map_err(error)?;
    let columns: Arc<[String]> = cursor.columns().iter().map(|column| column.name().to_lowercase()).collect();
    let rows =
        cursor.map(|row| Ok(Row::new(&columns, values(&mut row.map_err(error)?)?))).collect::<Result<_>>()?;
    Ok(Outcome { rows, ..Outcome::default() })
}

/// Ends early when nobody receives the rows any more.
fn send_rows(connection: &Connection, sql: &str, rows: &mpsc::Sender<Row>) -> Result<()> {
    let builder = connection.statement(sql).map_err(error)?.fetch_array_size(STREAMED_ROWS);
    let statement = builder.build().map_err(error)?;
    let cursor = statement.query(&[]).map_err(error)?;
    let columns: Arc<[String]> = cursor.columns().iter().map(|column| column.name().to_lowercase()).collect();
    for row in cursor {
        let row = Row::new(&columns, values(&mut row.map_err(error)?)?);
        if rows.blocking_send(row).is_err() {
            break;
        }
    }
    Ok(())
}

fn parameter(value: Value) -> Result<Box<dyn ToDbValue>> {
    Ok(match value {
        Value::Bool(value) => Box::new(i64::from(value)),
        Value::Long(value) => Box::new(value),
        Value::Double(value) => Box::new(value),
        Value::Text(value) | Value::Json(value) => Box::new(value),
        Value::Bytes(value) => Box::new(value),
        Value::Uuid(value) => Box::new(value.to_string()),
        Value::Time(value) => Box::new(timestamp(value)?),
        Value::Null(kind) => match *kind {
            Value::Bytes(_) => Box::new(None::<Vec<u8>>),
            _ => Box::new(None::<String>),
        },
    })
}

/// Without a time zone, like the columns. Oracle would convert others to the zone of the session.
fn timestamp(time: DateTime<Utc>) -> Result<OracleTimestamp> {
    let year = i16::try_from(time.year()).map_err(Error::new)?;
    let micros = time.nanosecond().min(999_999_999) / 1_000 * 1_000;
    OracleTimestamp::new_timestamp(
        year,
        time.month() as u8,
        time.day() as u8,
        time.hour() as u8,
        time.minute() as u8,
        time.second() as u8,
        micros,
    )
    .map_err(error)
}

fn time(value: OracleTimestamp) -> Option<DateTime<Utc>> {
    let time = NaiveDate::from_ymd_opt(value.year().into(), value.month().into(), value.day().into())?
        .and_hms_nano_opt(
            value.hour().into(),
            value.minute().into(),
            value.second().into(),
            value.nanoseconds(),
        )?;
    Some(DateTime::from_naive_utc_and_offset(time, Utc))
}

fn values(row: &mut oracledb::Row) -> Result<Vec<Value>> {
    let types: Vec<String> = row.columns().iter().map(|column| column.db_type().name().to_owned()).collect();
    let null = || Value::Null(Box::new(Value::Text(String::new())));
    let mut values = Vec::with_capacity(types.len());
    for (index, kind) in types.iter().enumerate() {
        values.push(
            match kind.as_str() {
                "DB_TYPE_NUMBER" => row.take::<Option<i64>>(index).map(|value| value.map(Value::Long)),
                "DB_TYPE_BINARY_DOUBLE" => {
                    row.take::<Option<f64>>(index).map(|value| value.map(Value::Double))
                }
                "DB_TYPE_RAW" | "DB_TYPE_LONG_RAW" | "DB_TYPE_BLOB" => {
                    row.take::<Option<Vec<u8>>>(index).map(|value| value.map(Value::Bytes))
                }
                "DB_TYPE_TIMESTAMP" => row
                    .take::<Option<OracleTimestamp>>(index)
                    .map(|value| value.and_then(time).map(Value::Time)),
                _ => row.take::<Option<String>>(index).map(|value| value.map(Value::Text)),
            }
            .map_err(error)?
            .unwrap_or_else(null),
        );
    }
    Ok(values)
}

/// The pool takes back what was not committed when it gets the connection.
pub struct Transaction(Option<Connection>);

impl Transaction {
    pub async fn begin(pool: Arc<Pool>) -> Result<Self> {
        blocking(move || pool.acquire().map(|connection| Self(Some(connection))).map_err(error)).await
    }

    pub async fn run(&mut self, sql: String, parameters: Vec<Value>, query: bool) -> Result<Outcome> {
        let connection = self.0.take().ok_or_else(|| Error::new("the transaction has ended"))?;
        let (connection, outcome) = blocking(move || {
            let outcome = run_on(&connection, &sql, parameters, query);
            Ok((connection, outcome))
        })
        .await?;
        self.0 = Some(connection);
        outcome
    }

    /// Hands over one row after the other, without holding them all in memory.
    pub async fn stream(&mut self, sql: String, each: &mut super::Each<'_>) -> Result<()> {
        let connection = self.0.take().ok_or_else(|| Error::new("the transaction has ended"))?;
        let (sender, mut rows) = mpsc::channel(1);
        let work = tokio::spawn(blocking(move || {
            let result = send_rows(&connection, &sql, &sender);
            Ok((connection, result))
        }));
        let mut handled = Ok(());
        while let Some(row) = rows.recv().await {
            handled = each(row);
            if handled.is_err() {
                break;
            }
        }
        drop(rows);
        let (connection, sent) = work.await.map_err(Error::new)??;
        self.0 = Some(connection);
        handled.and(sent)
    }

    pub async fn commit(mut self) -> Result<()> {
        let connection = self.0.take().ok_or_else(|| Error::new("the transaction has ended"))?;
        blocking(move || connection.commit().map_err(error)).await
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        if let Some(connection) = self.0.take() {
            // Speaks with the database.
            match tokio::runtime::Handle::try_current() {
                Ok(runtime) => drop(runtime.spawn_blocking(move || drop(connection))),
                Err(_) => drop(connection),
            }
        }
    }
}
