//! PostgreSQL, through sqlx.

use super::{CONNECT_TIMEOUT, CONNECTIONS, Error, Outcome, Result, Row, Value};
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use serde_json::value::RawValue;
use sqlx::{
    AssertSqlSafe, Column, Encode, PgConnection, PgPool, Row as _, Type, TypeInfo, ValueRef,
    encode::IsNull,
    error::BoxDynError,
    postgres::{PgArgumentBuffer, PgArguments, PgPoolOptions, PgRow, PgTypeInfo, types::Oid},
    query::Query,
};
use std::sync::Arc;
use url::Url;
use uuid::Uuid;

pub async fn connect(url: &Url) -> Result<PgPool> {
    PgPoolOptions::new()
        .max_connections(CONNECTIONS)
        .acquire_timeout(CONNECT_TIMEOUT)
        .connect(url.as_str())
        .await
        .map_err(error)
}

pub fn error(error: sqlx::Error) -> Error {
    let unique = error.as_database_error().is_some_and(|error| error.is_unique_violation());
    Error::from_driver(error, unique)
}

pub async fn run(
    connection: &mut PgConnection,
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
    let columns: Arc<[String]> = first.columns().iter().map(|column| column.name().to_owned()).collect();
    let rows = rows.iter().map(|row| Ok(Row::new(&columns, values(row)?))).collect::<Result<_>>()?;
    Ok(Outcome { rows, ..Outcome::default() })
}

/// Hands over one row after the other, without holding them all in memory.
pub async fn stream(connection: &mut PgConnection, sql: String, each: &mut super::Each<'_>) -> Result<()> {
    let mut rows = sqlx::query(AssertSqlSafe(sql)).fetch(connection);
    let mut columns: Option<Arc<[String]>> = None;
    while let Some(row) = rows.try_next().await.map_err(error)? {
        let columns = columns
            .get_or_insert_with(|| row.columns().iter().map(|column| column.name().to_owned()).collect());
        each(Row::new(columns, values(&row)?))?;
    }
    Ok(())
}

fn bind(
    query: Query<'static, sqlx::Postgres, PgArguments>,
    value: Value,
) -> Query<'static, sqlx::Postgres, PgArguments> {
    match value {
        Value::Bool(value) => query.bind(value),
        Value::Long(value) => query.bind(value),
        Value::Double(value) => query.bind(value),
        Value::Text(value) => query.bind(value),
        Value::Json(value) => query.bind(Json(value)),
        Value::Bytes(value) => query.bind(value),
        Value::Uuid(value) => query.bind(value),
        Value::Time(value) => query.bind(value),
        Value::Null(kind) => match *kind {
            Value::Bool(_) => query.bind(None::<bool>),
            Value::Long(_) => query.bind(None::<i64>),
            Value::Double(_) => query.bind(None::<f64>),
            Value::Json(_) => query.bind(None::<Json>),
            Value::Bytes(_) => query.bind(None::<Vec<u8>>),
            Value::Uuid(_) => query.bind(None::<Uuid>),
            Value::Time(_) => query.bind(None::<DateTime<Utc>>),
            Value::Text(_) | Value::Null(_) => query.bind(None::<String>),
        },
    }
}

/// JSON as it is written. The type of sqlx would send it as `jsonb`, which sorts the keys.
struct Json(String);

impl Type<sqlx::Postgres> for Json {
    fn type_info() -> PgTypeInfo {
        // The fixed number of the type `json`.
        PgTypeInfo::with_oid(Oid(114))
    }
}

impl Encode<'_, sqlx::Postgres> for Json {
    fn encode_by_ref(&self, buffer: &mut PgArgumentBuffer) -> std::result::Result<IsNull, BoxDynError> {
        buffer.extend_from_slice(self.0.as_bytes());
        Ok(IsNull::No)
    }
}

fn values(row: &PgRow) -> Result<Vec<Value>> {
    let value = |index| -> sqlx::Result<Value> {
        let raw = row.try_get_raw(index)?;
        let kind = raw.type_info().name().to_owned();
        if raw.is_null() {
            return Ok(Value::Null(Box::new(Value::Text(String::new()))));
        }
        Ok(match kind.as_str() {
            "BOOL" => Value::Bool(row.try_get(index)?),
            "INT2" => Value::Long(row.try_get::<i16, _>(index)?.into()),
            "INT4" => Value::Long(row.try_get::<i32, _>(index)?.into()),
            "INT8" => Value::Long(row.try_get(index)?),
            "FLOAT8" => Value::Double(row.try_get(index)?),
            "JSON" => Value::Json(row.try_get::<&RawValue, _>(index)?.get().to_owned()),
            "BYTEA" => Value::Bytes(row.try_get(index)?),
            "UUID" => Value::Uuid(row.try_get(index)?),
            "TIMESTAMPTZ" => Value::Time(row.try_get(index)?),
            _ => Value::Text(row.try_get(index)?),
        })
    };
    (0..row.len()).map(value).collect::<sqlx::Result<_>>().map_err(error)
}
