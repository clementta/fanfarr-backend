//! Bridges `sea-query` parameter values to `sqlx` arguments for any supported backend.

use sea_query::{Value, Values};
use sqlx::{Arguments, Database, Encode, Type};

use crate::DbError;

/// Convert rendered `sea-query` values into backend-specific `sqlx` arguments.
///
/// Only the portable column types used by the schema are supported (ADR 0007): booleans,
/// integers, floats, text and bytes. Anything else is a programming error surfaced as
/// [`DbError::UnsupportedValue`].
pub(crate) fn to_arguments<A>(values: Values) -> Result<A, DbError>
where
    A: Arguments,
    for<'t> Option<bool>: Encode<'t, A::Database> + Type<A::Database>,
    for<'t> Option<i32>: Encode<'t, A::Database> + Type<A::Database>,
    for<'t> Option<i64>: Encode<'t, A::Database> + Type<A::Database>,
    for<'t> Option<f64>: Encode<'t, A::Database> + Type<A::Database>,
    for<'t> Option<String>: Encode<'t, A::Database> + Type<A::Database>,
    for<'t> Option<Vec<u8>>: Encode<'t, A::Database> + Type<A::Database>,
    A::Database: Database,
{
    let mut args = A::default();
    for value in values {
        let added = match value {
            // Booleans are stored as 0/1 integers on both backends (portable schema).
            Value::Bool(v) => args.add(v.map(i64::from)),
            Value::TinyInt(v) => args.add(v.map(i32::from)),
            Value::SmallInt(v) => args.add(v.map(i32::from)),
            Value::Int(v) => args.add(v.map(i64::from)),
            Value::BigInt(v) => args.add(v),
            Value::TinyUnsigned(v) => args.add(v.map(i32::from)),
            Value::SmallUnsigned(v) => args.add(v.map(i32::from)),
            Value::Unsigned(v) => args.add(v.map(i64::from)),
            Value::Float(v) => args.add(v.map(f64::from)),
            Value::Double(v) => args.add(v),
            Value::String(v) => args.add(v),
            Value::Char(v) => args.add(v.map(String::from)),
            Value::Bytes(v) => args.add(v),
            // LIMIT/OFFSET arrive as u64; anything beyond i64::MAX is a bug.
            Value::BigUnsigned(v) => args.add(
                v.map(i64::try_from)
                    .transpose()
                    .map_err(|_| DbError::UnsupportedValue("u64 > i64::MAX"))?,
            ),
            Value::Enum(_) => return Err(DbError::UnsupportedValue("enum")),
        };
        added.map_err(|e| DbError::Bind(e.to_string()))?;
    }
    Ok(args)
}
