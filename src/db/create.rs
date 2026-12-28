//! Creates the database itself, for `persuader-server setup`.

use super::{Db, Error, Kind, Result, decoded};
use crate::values;
use url::Url;

/// The address of the same database server without the database that is asked for. Oracle has users instead of
/// databases, which only its administrator creates.
fn server_of(url: &Url) -> Result<Option<Url>> {
    let base = match Kind::of(url)? {
        Kind::Postgres => "/postgres",
        Kind::MariaDb => "/",
        Kind::Mssql => "/master",
        Kind::Oracle => return Ok(None),
    };
    let mut url = url.clone();
    url.set_path(base);
    Ok(Some(url))
}

fn name_of(url: &Url) -> Result<String> {
    decoded(url.path().trim_start_matches('/'))
}

/// Whether the server answers, but has no such database.
pub async fn is_missing(url: &Url) -> bool {
    let (Ok(Some(server)), Ok(name)) = (server_of(url), name_of(url)) else { return false };
    let Ok(db) = Db::connect(server.as_str()).await else { return false };
    let sql = match db.kind() {
        Kind::Postgres => "SELECT count(*) AS found FROM pg_database WHERE datname = $1",
        Kind::MariaDb => "SELECT count(*) AS found FROM information_schema.schemata WHERE schema_name = $1",
        _ => "SELECT count(*) AS found FROM sys.databases WHERE name = $1",
    };
    match db.query_one(sql, values![name]).await {
        Ok(Some(row)) => count(&row).is_some_and(|found| found == 0),
        _ => false,
    }
}

fn count(row: &super::Row) -> Option<i64> {
    row.get("found").ok()
}

pub async fn create(url: &Url) -> Result<()> {
    let server =
        server_of(url)?.ok_or_else(|| Error::new("an administrator of Oracle has to create the user"))?;
    let name = name_of(url)?;
    if !is_plain(&name) {
        return Err(Error::new("the name may only have letters, digits and _, and begins with a letter"));
    }
    let db = Db::connect(server.as_str()).await?;
    match db.kind() {
        Kind::Postgres => {
            db.execute(&format!("CREATE DATABASE \"{name}\" ENCODING 'UTF8' TEMPLATE template0"), vec![])
                .await?
        }
        Kind::MariaDb => {
            db.execute(&format!("CREATE DATABASE `{name}` CHARACTER SET utf8mb4"), vec![]).await?
        }
        _ => {
            db.execute(&format!("CREATE DATABASE [{name}]"), vec![]).await?;
            // Reading does not wait for writing then.
            db.execute(&format!("ALTER DATABASE [{name}] SET READ_COMMITTED_SNAPSHOT ON"), vec![]).await?
        }
    };
    Ok(())
}

/// It becomes part of the SQL.
fn is_plain(name: &str) -> bool {
    name.len() <= 63
        && name.starts_with(|first: char| first.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}
