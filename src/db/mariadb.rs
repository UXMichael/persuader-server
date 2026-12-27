//! MariaDB, through sqlx.

use super::{CONNECT_TIMEOUT, CONNECTIONS, Error, Outcome, Result, Row, Value};
use chrono::{DateTime, NaiveDateTime, Utc};
use futures_util::TryStreamExt;
use sqlx::{
    AssertSqlSafe, Column, Executor, MySqlConnection, MySqlPool, Row as _, Type, TypeInfo, ValueRef,
    mysql::{MySqlArguments, MySqlPoolOptions, MySqlRow},
    query::Query,
};
use std::sync::Arc;
use url::Url;

pub async fn connect(url: &Url) -> Result<MySqlPool> {
    let mut options = MySqlPoolOptions::new().max_connections(CONNECTIONS).acquire_timeout(CONNECT_TIMEOUT);
    // The same as with the other databases. The default would show a transaction old rows after it changed them.
    options = options.after_connect(|connection, _| {
        Box::pin(async move {
            connection.execute("SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED").await?;
            Ok(())
        })
    });
    options.connect(url.as_str()).await.map_err(error)
}

pub fn error(error: sqlx::Error) -> Error {
    let unique = error.as_database_error().is_some_and(|error| error.is_unique_violation());
    Error::from_driver(error, unique)
}

pub async fn run(
    connection: &mut MySqlConnection,
    sql: String,
    parameters: Vec<Value>,
    query: bool,
) -> Result<Outcome> {
    let mut statement = sqlx::query(AssertSqlSafe(sql));
    for value in parameters {
        statement = bind(statement, value);
    }
    if !query {
        let affected = statement.execute(connection).await.map_err(error)?.rows_affected();
        return Ok(Outcome { affected, ..Outcome::default() });
    }
    let rows = statement.fetch_all(connection).await.map_err(error)?;
    let Some(first) = rows.first() else { return Ok(Outcome::default()) };
    let columns: Arc<[String]> = first.columns().iter().map(|column| column.name().to_lowercase()).collect();
    let rows = rows.iter().map(|row| Ok(Row::new(&columns, values(row)?))).collect::<Result<_>>()?;
    Ok(Outcome { rows, ..Outcome::default() })
}

/// Ends the empty transaction and begins one that keeps to the rows of this moment.
pub async fn freeze(connection: &mut MySqlConnection) -> Result<()> {
    for sql in [
        "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ",
        "START TRANSACTION WITH CONSISTENT SNAPSHOT",
        // For the transactions after this one.
        "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED",
    ] {
        connection.execute(sql).await.map_err(error)?;
    }
    Ok(())
}

/// Hands over one row after the other, without holding them all in memory.
pub async fn stream(connection: &mut MySqlConnection, sql: String, each: &mut super::Each<'_>) -> Result<()> {
    let mut rows = sqlx::query(AssertSqlSafe(sql)).fetch(connection);
    let mut columns: Option<Arc<[String]>> = None;
    while let Some(row) = rows.try_next().await.map_err(error)? {
        let columns = columns
            .get_or_insert_with(|| row.columns().iter().map(|column| column.name().to_lowercase()).collect());
        each(Row::new(columns, values(&row)?))?;
    }
    Ok(())
}

fn bind(
    query: Query<'static, sqlx::MySql, MySqlArguments>,
    value: Value,
) -> Query<'static, sqlx::MySql, MySqlArguments> {
    match value {
        Value::Bool(value) => query.bind(value),
        Value::Long(value) => query.bind(value),
        Value::Double(value) => query.bind(value),
        Value::Text(value) | Value::Json(value) => query.bind(value),
        Value::Bytes(value) => query.bind(value),
        Value::Uuid(value) => query.bind(value.to_string()),
        Value::Time(value) => query.bind(value.naive_utc()),
        Value::Null(_) => query.bind(None::<String>),
    }
}

fn values(row: &MySqlRow) -> Result<Vec<Value>> {
    let value = |index| -> sqlx::Result<Value> {
        let raw = row.try_get_raw(index)?;
        let kind = raw.type_info().name().to_owned();
        let text = <String as Type<sqlx::MySql>>::compatible(&raw.type_info());
        if raw.is_null() {
            return Ok(Value::Null(Box::new(Value::Text(String::new()))));
        }
        Ok(match kind.as_str() {
            "BOOLEAN" => Value::Bool(row.try_get(index)?),
            "TINYINT" | "SMALLINT" | "INT" | "MEDIUMINT" | "BIGINT" => Value::Long(row.try_get(index)?),
            "DOUBLE" => Value::Double(row.try_get(index)?),
            "DATETIME" => Value::Time(DateTime::<Utc>::from_naive_utc_and_offset(
                row.try_get::<NaiveDateTime, _>(index)?,
                Utc,
            )),
            // By the collation: sqlx also calls text binary when upper and lower case differ in it.
            _ if text => Value::Text(row.try_get(index)?),
            _ => Value::Bytes(row.try_get(index)?),
        })
    };
    (0..row.len()).map(value).collect::<sqlx::Result<_>>().map_err(error)
}
