//! Values on their way to and from a database.

use super::{Error, Result};
use chrono::{DateTime, Utc};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// NULL. The databases want to know the type, too, so it carries any value of it.
    Null(Box<Value>),
    Bool(bool),
    Long(i64),
    Double(f64),
    Text(String),
    /// Goes into a column of the type `{json}`.
    Json(String),
    Bytes(Vec<u8>),
    Uuid(Uuid),
    /// The databases keep microseconds.
    Time(DateTime<Utc>),
}

impl Value {
    fn is_null(&self) -> bool {
        matches!(self, Self::Null(_))
    }
}

pub trait ToValue {
    fn to_value(&self) -> Value;
}

macro_rules! to_value {
    ($($type:ty, $self:ident => $value:expr, $empty:expr;)*) => { $(
        impl ToValue for $type {
            fn to_value(&$self) -> Value { $value }
        }
        impl ToValue for Option<$type> {
            fn to_value(&self) -> Value {
                match self {
                    Some(value) => value.to_value(),
                    None => Value::Null(Box::new($empty)),
                }
            }
        }
    )* };
}

to_value! {
    bool, self => Value::Bool(*self), Value::Bool(false);
    i64, self => Value::Long(*self), Value::Long(0);
    f64, self => Value::Double(*self), Value::Double(0.0);
    &str, self => Value::Text((*self).to_owned()), Value::Text(String::new());
    String, self => Value::Text(self.clone()), Value::Text(String::new());
    Vec<u8>, self => Value::Bytes(self.clone()), Value::Bytes(Vec::new());
    Uuid, self => Value::Uuid(*self), Value::Uuid(Uuid::nil());
    DateTime<Utc>, self => Value::Time(*self), Value::Time(DateTime::UNIX_EPOCH);
    serde_json::Value, self => Value::Json(self.to_string()), Value::Json(String::new());
}

impl ToValue for Value {
    fn to_value(&self) -> Value {
        self.clone()
    }
}

impl<T: ToValue> ToValue for &T {
    fn to_value(&self) -> Value {
        (*self).to_value()
    }
}

pub trait FromValue: Sized {
    fn from_value(value: Value) -> Option<Self>;
}

macro_rules! from_value {
    ($($type:ty { $($pattern:pat => $result:expr),* $(,)? })*) => { $(
        impl FromValue for $type {
            fn from_value(value: Value) -> Option<Self> {
                match value {
                    $($pattern => $result,)*
                    _ => None,
                }
            }
        }
    )* };
}

from_value! {
    bool { Value::Bool(value) => Some(value), Value::Long(value) => Some(value != 0) }
    i64 { Value::Long(value) => Some(value) }
    f64 { Value::Double(value) => Some(value), Value::Long(value) => Some(value as f64) }
    // To Oracle an empty text is NULL.
    String { Value::Text(value) | Value::Json(value) => Some(value), Value::Null(_) => Some(String::new()) }
    Vec<u8> { Value::Bytes(value) => Some(value) }
    Uuid { Value::Uuid(value) => Some(value), Value::Text(value) => value.parse().ok() }
    DateTime<Utc> { Value::Time(value) => Some(value) }
    serde_json::Value { Value::Json(value) | Value::Text(value) => serde_json::from_str(&value).ok() }
}

impl<T: FromValue> FromValue for Option<T> {
    fn from_value(value: Value) -> Option<Self> {
        if value.is_null() { Some(None) } else { T::from_value(value).map(Some) }
    }
}

#[derive(Debug, Clone)]
pub struct Row {
    /// In lower case; Oracle has them in upper case.
    pub(super) columns: Arc<[String]>,
    pub(super) values: Vec<Value>,
}

impl Row {
    pub(super) fn new(columns: &Arc<[String]>, values: Vec<Value>) -> Self {
        Self { columns: columns.clone(), values }
    }

    pub fn get<T: FromValue>(&self, column: &str) -> Result<T> {
        let index = self
            .columns
            .iter()
            .position(|name| name == column)
            .ok_or_else(|| Error::new(format!("the result has no column {column}")))?;
        T::from_value(self.values[index].clone())
            .ok_or_else(|| Error::new(format!("the column {column} has an unexpected value")))
    }
}
