//! SQL Server, through the driver of Microsoft.
//!
//! Address: `mssql://user:password@host:1433/database`, with the options `encrypt` (default `true`),
//! `trust-certificate` (default `false`, for a certificate that nobody has signed) and `ca` (file with the
//! certificate of the server).

use super::{CONNECT_TIMEOUT, CONNECTIONS, Error, Outcome, Result, Row, Value, decoded, flag, options};
use chrono::{DateTime, NaiveDateTime, Utc};
use futures_util::TryStreamExt;
use mssql_rs::{AuthMethod, Client, Config, EncryptionLevel, Pool, PooledConnection, TdsManager, ToSql};
use mssql_tds::datatypes::column_values::ColumnValues;
use std::{pin::Pin, sync::Arc};
use url::Url;
use uuid::Uuid;

/// Unique constraint, unique index.
const UNIQUE_VIOLATIONS: [u32; 2] = [2627, 2601];

pub async fn connect(url: &Url) -> Result<Pool> {
    let [encrypt, trust, ca] = options(url, ["encrypt", "trust-certificate", "ca"])?;
    let mut config = Config::new();
    config
        .host(url.host_str().unwrap_or("localhost"))
        .port(url.port().unwrap_or(1433))
        .database(decoded(url.path().trim_start_matches('/'))?)
        .authentication(AuthMethod::sql_server(
            decoded(url.username())?,
            decoded(url.password().unwrap_or_default())?,
        ))
        .application_name("persuader-server");
    config.encryption(if flag("encrypt", encrypt, true)? {
        EncryptionLevel::Required
    } else {
        EncryptionLevel::Off
    });
    if flag("trust-certificate", trust, false)? {
        config.trust_cert();
    }
    if let Some(ca) = ca {
        config.trust_cert_ca(ca);
    }
    let pool = TdsManager::create_pool(config, CONNECTIONS as usize).map_err(Error::new)?;
    drop(acquire(&pool).await?);
    Ok(pool)
}

/// The futures of the driver are so deeply nested that the compiler gives up on them, unless they are boxed.
type Boxed<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

pub fn acquire(pool: &Pool) -> Boxed<'_, PooledConnection> {
    Box::pin(async move {
        match tokio::time::timeout(CONNECT_TIMEOUT, pool.get()).await {
            Ok(connection) => connection.map_err(|error| Error::from_driver(error, false)),
            Err(_) => Err(Error::new("SQL Server does not answer, or all connections are busy")),
        }
    })
}

fn error(error: mssql_rs::Error) -> Error {
    let unique = match &error {
        mssql_rs::Error::Tds(mssql_tds::error::Error::SqlServerError { diagnostics }) => {
            diagnostics.errors.iter().any(|error| UNIQUE_VIOLATIONS.contains(&error.number))
        }
        _ => false,
    };
    Error::from_driver(error, unique)
}

pub fn run(client: &mut Client, sql: String, parameters: Vec<Value>, query: bool) -> Boxed<'_, Outcome> {
    Box::pin(run_on(client, sql, parameters, query))
}

async fn run_on(client: &mut Client, sql: String, parameters: Vec<Value>, query: bool) -> Result<Outcome> {
    let parameters: Vec<_> = parameters.into_iter().map(parameter).collect();
    let parameters: Vec<&dyn ToSql> = parameters.iter().map(|value| &**value as &dyn ToSql).collect();
    if !query {
        let affected = client.execute(sql, &parameters).await.map_err(error)?.total();
        return Ok(Outcome { affected, ..Outcome::default() });
    }
    let rows = client.query(sql, &parameters).await.map_err(error)?.into_first_result();
    let Some(first) = rows.first() else { return Ok(Outcome::default()) };
    let columns: Arc<[String]> = first.columns().iter().map(|column| column.name().to_lowercase()).collect();
    let rows = rows.iter().map(|row| Ok(Row::new(&columns, values(row)?))).collect::<Result<_>>()?;
    Ok(Outcome { rows, ..Outcome::default() })
}

/// Hands over one row after the other, without holding them all in memory.
pub fn stream<'a>(client: &'a mut Client, sql: String, each: &'a mut super::Each<'_>) -> Boxed<'a, ()> {
    Box::pin(async move {
        let mut rows = client.query_streamed(sql, &[]);
        let mut columns: Option<Arc<[String]>> = None;
        while let Some(row) = rows.try_next().await.map_err(error)? {
            let columns = columns.get_or_insert_with(|| {
                row.columns().iter().map(|column| column.name().to_lowercase()).collect()
            });
            each(Row::new(columns, values(&row)?))?;
        }
        Ok(())
    })
}

fn parameter(value: Value) -> Box<dyn ToSql + Send + Sync> {
    match value {
        Value::Bool(value) => Box::new(value),
        Value::Long(value) => Box::new(value),
        Value::Double(value) => Box::new(value),
        Value::Text(value) | Value::Json(value) => Box::new(value),
        Value::Bytes(value) => Box::new(value),
        Value::Uuid(value) => Box::new(value),
        Value::Time(value) => Box::new(value.naive_utc()),
        Value::Null(kind) => match *kind {
            Value::Bytes(_) => Box::new(None::<Vec<u8>>),
            // Text goes into columns of every other type.
            _ => Box::new(None::<String>),
        },
    }
}

fn values(row: &mssql_rs::Row) -> Result<Vec<Value>> {
    let value = |index: usize| -> mssql_rs::Result<Value> {
        let missing = || mssql_rs::Error::Conversion(format!("column {index} cannot be read"));
        Ok(match row.raw_value(index).ok_or_else(missing)? {
            ColumnValues::Null => Value::Null(Box::new(Value::Text(String::new()))),
            ColumnValues::Bit(value) => Value::Bool(*value),
            ColumnValues::TinyInt(value) => Value::Long((*value).into()),
            ColumnValues::SmallInt(value) => Value::Long((*value).into()),
            ColumnValues::Int(value) => Value::Long((*value).into()),
            ColumnValues::BigInt(value) => Value::Long(*value),
            ColumnValues::Float(value) => Value::Double(*value),
            ColumnValues::Bytes(value) => Value::Bytes(value.clone()),
            ColumnValues::Uuid(_) => Value::Uuid(row.try_get::<Uuid, _>(index)?.ok_or_else(missing)?),
            ColumnValues::DateTime2(_) => Value::Time(DateTime::from_naive_utc_and_offset(
                row.try_get::<NaiveDateTime, _>(index)?.ok_or_else(missing)?,
                Utc,
            )),
            _ => Value::Text(row.try_get::<String, _>(index)?.ok_or_else(missing)?),
        })
    };
    (0..row.len()).map(value).collect::<mssql_rs::Result<_>>().map_err(error)
}

/// The connection returns to the pool only after a commit. The pool would clean up a transaction just before it
/// hands out the connection again, and until then others wait for its locks.
pub struct Transaction(Option<Box<PooledConnection>>);

impl Transaction {
    pub async fn begin(pool: &Pool) -> Result<Self> {
        let mut transaction = Self(Some(Box::new(acquire(pool).await?)));
        transaction.batch("BEGIN TRANSACTION").await?;
        Ok(transaction)
    }

    fn client(&mut self) -> Result<&mut PooledConnection> {
        self.0.as_deref_mut().ok_or_else(|| Error::new("the transaction has ended"))
    }

    fn batch<'a>(&'a mut self, sql: &'a str) -> Boxed<'a, ()> {
        Box::pin(async move {
            self.client()?.simple_query(sql).await.map_err(error)?;
            Ok(())
        })
    }

    pub async fn run(&mut self, sql: String, parameters: Vec<Value>, query: bool) -> Result<Outcome> {
        run(self.client()?, sql, parameters, query).await
    }

    pub async fn stream(&mut self, sql: String, each: &mut super::Each<'_>) -> Result<()> {
        stream(self.client()?, sql, each).await
    }

    pub async fn commit(mut self) -> Result<()> {
        self.batch("COMMIT TRANSACTION").await?;
        // Back to the pool.
        drop(self.0.take());
        Ok(())
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        if let Some(connection) = self.0.take() {
            // Closes the connection, and with it the transaction.
            drop(PooledConnection::take(*connection));
        }
    }
}
