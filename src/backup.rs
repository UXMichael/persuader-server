//! A copy of the database in a file, which can be read back into an empty database of any kind.
//!
//! The file is compressed text with one JSON value per line: a head, then for each table a line with its name and
//! columns followed by its rows, and at the end the number of rows, so that a file that was cut off is noticed.

use crate::db::{Db, Error, Row, Value as DbValue, migrate};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use chrono::{DateTime, Utc};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, BufWriter, Write},
    path::Path,
    time::Duration,
};
use uuid::Uuid;

const FORMAT: u32 = 1;
const ORACLE_ATTEMPTS: u32 = 15;
/// Worthless after a few minutes.
const SKIPPED: [&str; 3] = ["login_attempts", "device_grants", "servers"];

#[derive(Serialize, Deserialize)]
struct Head {
    /// Also says what kind of file this is.
    persuader_server_backup: u32,
    version: String,
    created_at: DateTime<Utc>,
    migrations: Vec<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Line {
    Table { name: String, columns: Vec<String> },
    Row(Vec<Value>),
    End { rows: u64 },
}

/// Returns the number of rows. The file is there only when it is complete, and only its owner may read it.
pub async fn write(db: &Db, path: &Path) -> Result<u64> {
    ensure!(!path.exists(), "{} exists already", path.display());
    let status = migrate::status(db).await?;
    ensure!(!status.applied.is_empty(), "the database has no tables of persuader-server");
    ensure!(
        !status.is_newer(),
        "a newer persuader-server has updated the database, use that one for the backup"
    );

    let mut partial = path.as_os_str().to_owned();
    partial.push(".partial");
    let partial = Path::new(&partial);
    let mut result = write_file(db, partial, &status.applied).await;
    for _ in 0..ORACLE_ATTEMPTS {
        // Oracle cannot show the state of a moment within seconds after a table was changed.
        if !result.as_ref().is_err_and(|error| format!("{error:#}").contains("ORA-01466")) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        result = write_file(db, partial, &status.applied).await;
    }
    match &result {
        Ok(_) => {
            std::fs::rename(partial, path).with_context(|| format!("could not write {}", path.display()))?
        }
        Err(_) => drop(std::fs::remove_file(partial)),
    }
    result
}

async fn write_file(db: &Db, path: &Path, migrations: &[i64]) -> Result<u64> {
    let mut options = File::options();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path).with_context(|| format!("could not write {}", path.display()))?;
    let mut out = GzEncoder::new(BufWriter::new(file), Compression::default());
    let tables = migrate::tables(|version| migrations.contains(&version));
    line(
        &mut out,
        &Head {
            persuader_server_backup: FORMAT,
            version: env!("CARGO_PKG_VERSION").into(),
            created_at: Utc::now(),
            migrations: migrations.to_vec(),
        },
    )?;
    let mut transaction = db.begin().await?;
    transaction.freeze().await?;
    let mut count = 0;
    for table in tables.iter().filter(|table| !SKIPPED.contains(&table.name.as_str())) {
        let columns: Vec<_> = table.columns.iter().map(|(name, _)| name.clone()).collect();
        let sql = format!("SELECT {} FROM {}", columns.join(", "), table.name);
        line(&mut out, &Line::Table { name: table.name.clone(), columns })?;
        let mut write = |row: &Row| -> Result<()> {
            let values = table.columns.iter().map(|(name, kind)| read(row, name, kind));
            line(&mut out, &Line::Row(values.collect::<Result<_>>()?))?;
            count += 1;
            Ok(())
        };
        if let Some(parent) = &table.parent {
            let rows = transaction.query(&sql, vec![]).await?;
            for row in parents_first(rows, |row| Ok((row.get("id")?, row.get(parent)?)))? {
                write(&row)?;
            }
        } else {
            // One by one: all files of the knowledge together may be larger than the memory.
            transaction
                .stream(&sql, &mut |row| write(&row).map_err(|error| Error::new(format!("{error:#}"))))
                .await?;
        }
    }
    transaction.commit().await?;
    line(&mut out, &Line::End { rows: count })?;
    let file = out.finish()?.into_inner().map_err(|error| error.into_error())?;
    file.sync_all()?;
    Ok(count)
}

/// The rows of a tree in an order in which each can be inserted. `ids` returns the id of a row and of its parent.
fn parents_first<T>(rows: Vec<T>, ids: impl Fn(&T) -> Result<(Uuid, Option<Uuid>)>) -> Result<Vec<T>> {
    let mut children: HashMap<Option<Uuid>, Vec<(Uuid, T)>> = HashMap::new();
    let count = rows.len();
    for row in rows {
        let (id, parent) = ids(&row)?;
        children.entry(parent).or_default().push((id, row));
    }
    let mut sorted = Vec::with_capacity(count);
    let mut next = children.remove(&None).unwrap_or_default();
    while let Some((id, row)) = next.pop() {
        sorted.push(row);
        next.extend(children.remove(&Some(id)).unwrap_or_default());
    }
    ensure!(sorted.len() == count, "a table has rows that are their own parents");
    Ok(sorted)
}

fn line(out: &mut impl Write, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *out, value)?;
    out.write_all(b"\n")?;
    Ok(())
}

/// Fills an empty database and returns the number of rows. The tables end up as this program needs them.
pub async fn restore(db: &Db, path: &Path) -> Result<u64> {
    let file = File::open(path).with_context(|| format!("could not read {}", path.display()))?;
    let mut lines = BufReader::new(GzDecoder::new(BufReader::new(file))).lines();
    let head: Head = lines
        .next()
        .and_then(|line| serde_json::from_str(&line.ok()?).ok())
        .with_context(|| format!("{} is no backup of persuader-server", path.display()))?;
    let known = |version: &i64| migrate::MIGRATIONS.iter().any(|migration| migration.version == *version);
    ensure!(
        head.persuader_server_backup <= FORMAT && head.migrations.iter().all(known),
        "the backup is from persuader-server {}, which is newer than this one",
        head.version
    );

    // First the tables as they were, then the rows, then what has changed since.
    let had = |version: i64| head.migrations.contains(&version);
    migrate::run_some(db, had).await?;
    let tables = migrate::tables(had);
    for table in &tables {
        let sql = format!("SELECT count(*) AS n FROM {}", table.name);
        let row = db.query_one(&sql, vec![]).await?.context("the database does not count")?;
        ensure!(
            SKIPPED.contains(&table.name.as_str()) || row.get::<i64>("n")? == 0,
            "the database is not empty, there is something in the table {}",
            table.name
        );
    }

    let mut transaction = db.begin().await?;
    let mut insert: Option<(String, Vec<&str>)> = None;
    let mut count = 0;
    let mut complete = false;
    for text in lines {
        let text = text.context("the backup is damaged")?;
        match serde_json::from_str(&text).context("the backup is damaged")? {
            Line::Table { name, columns } => {
                let table = tables.iter().find(|table| table.name == name);
                let table = table.with_context(|| format!("the backup has an unknown table {name}"))?;
                let kinds = columns.iter().map(|column| {
                    let known = table.columns.iter().find(|(name, _)| name == column);
                    known.map(|(_, kind)| kind.as_str())
                });
                let kinds: Option<Vec<_>> = kinds.collect();
                let kinds = kinds.with_context(|| format!("the backup has an unknown column in {name}"))?;
                let places: Vec<_> = (1..=columns.len()).map(|index| format!("${index}")).collect();
                let sql =
                    format!("INSERT INTO {name} ({}) VALUES ({})", columns.join(", "), places.join(", "));
                insert = Some((sql, kinds));
            }
            Line::Row(values) => {
                let (sql, kinds) = insert.as_ref().context("the backup is damaged")?;
                ensure!(values.len() == kinds.len(), "the backup is damaged");
                let values = values.into_iter().zip(kinds).map(|(value, kind)| parse(value, kind));
                transaction.execute(sql, values.collect::<Result<_>>()?).await?;
                count += 1;
            }
            Line::End { rows } => {
                ensure!(rows == count, "the backup is damaged: it has {count} instead of {rows} rows");
                complete = true;
            }
        }
    }
    ensure!(complete, "the backup is incomplete");
    transaction.commit().await?;
    migrate::run(db).await?;
    Ok(count)
}

/// Independent of how the database stores the type.
fn read(row: &Row, column: &str, kind: &str) -> Result<Value> {
    fn json<T: Serialize>(value: T) -> Result<Value> {
        Ok(serde_json::to_value(value)?)
    }
    match kind {
        "uuid" => json(row.get::<Option<Uuid>>(column)?),
        "time" => json(row.get::<Option<DateTime<Utc>>>(column)?),
        "bytes" | "hash" => json(row.get::<Option<Vec<u8>>>(column)?.map(|bytes| BASE64.encode(bytes))),
        "long" => json(row.get::<Option<i64>>(column)?),
        "bool" => json(row.get::<Option<bool>>(column)?),
        "double" => json(row.get::<Option<f64>>(column)?),
        // An empty text and none are the same, see the type.
        "text" => json(row.get::<String>(column)?),
        // As text, which keeps it as it is written.
        "key" | "json" => json(row.get::<Option<String>>(column)?),
        _ => bail!("the column {column} has the unknown type {kind}"),
    }
}

fn parse(value: Value, kind: &str) -> Result<DbValue> {
    use crate::db::ToValue;
    fn of<T: serde::de::DeserializeOwned>(value: Value) -> Result<Option<T>> {
        serde_json::from_value(value).context("the backup is damaged")
    }
    Ok(match kind {
        "uuid" => of::<Uuid>(value)?.to_value(),
        "time" => of::<DateTime<Utc>>(value)?.to_value(),
        "bytes" | "hash" => {
            let bytes = of::<String>(value)?.map(|text| BASE64.decode(text)).transpose();
            bytes.context("the backup is damaged")?.to_value()
        }
        "long" => of::<i64>(value)?.to_value(),
        "bool" => of::<bool>(value)?.to_value(),
        "double" => of::<f64>(value)?.to_value(),
        "json" => match of::<String>(value)? {
            Some(text) => DbValue::Json(text),
            None => None::<Value>.to_value(),
        },
        _ => of::<String>(value)?.to_value(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::tests::{empty, ready},
        pm2::{Status, UnitKind},
        store::{Account, SessionKind, Store},
        values,
    };
    use serde_json::json;

    #[test]
    fn parents_come_before_their_children() {
        let ids: Vec<_> = (0..4).map(|_| Uuid::new_v4()).collect();
        let row = |id: usize, parent: Option<usize>| (ids[id], parent.map(|parent| ids[parent]));
        let rows = vec![row(3, Some(2)), row(2, Some(0)), row(1, None), row(0, None)];
        let sorted = parents_first(rows, |row| Ok(*row)).unwrap();
        assert_eq!(sorted.len(), 4);
        for (at, (_, parent)) in sorted.iter().enumerate() {
            assert!(parent.is_none_or(|parent| sorted[..at].iter().any(|(id, _)| *id == parent)));
        }
        assert!(parents_first(vec![row(0, Some(1)), row(1, Some(0))], |row| Ok(*row)).is_err());
    }

    #[tokio::test]
    async fn a_backup_restores_everything() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.backup");
        let db = ready().await;
        let store = Store::new(db.clone());
        let account = Account {
            provider: "github",
            issuer: "https://github.com".into(),
            subject: "1".into(),
            login: "ada".into(),
            name: "Ada Größe".into(),
            email: None,
        };
        let user = store.sign_in(&account, true).await.unwrap();
        let (token, _) = store.create_session(user.id, SessionKind::Web, "Test").await.unwrap();
        let config = json!({ "z": "ü 🦀", "a": [1, 2.5, null] });
        let profile = store.create_profile(user.id, "Plan", "", &config).await.unwrap();

        assert_eq!(write(&db, &path).await.unwrap(), 4);
        assert!(write(&db, &path).await.unwrap_err().to_string().contains("exists already"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Never over existing data.
        assert!(restore(&db, &path).await.unwrap_err().to_string().contains("not empty"));

        let copy = empty().await;
        assert_eq!(restore(&copy, &path).await.unwrap(), 4);
        assert!(migrate::status(&copy).await.unwrap().pending.is_empty());
        let copy = Store::new(copy);
        let (_, same) = copy.session_user(&token, SessionKind::Web).await.unwrap().unwrap();
        assert_eq!((same.id, same.name, same.email), (user.id, user.name, None));
        assert_eq!(same.created_at, user.created_at);
        let same = copy.profile(profile.id).await.unwrap().unwrap();
        assert_eq!((same.description.as_str(), same.config.to_string()), ("", config.to_string()));
        assert_eq!(copy.sign_in(&account, false).await.unwrap().id, user.id);
    }

    #[tokio::test]
    async fn a_backup_keeps_portfolios_with_what_is_in_them() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.backup");
        let db = ready().await;
        let store = Store::new(db.clone());
        let portfolio =
            store.create_unit(UnitKind::Portfolio, "Shop", "", None, Status::Running).await.unwrap();
        let mut programmes = Vec::new();
        for name in ["Orders", "Returns", "Payment"] {
            let place = Some(portfolio);
            programmes.push(
                store.create_unit(UnitKind::Programme, name, "", place, Status::Running).await.unwrap(),
            );
        }
        // The organisation, which is not listed.
        db.execute("INSERT INTO units (id, kind) VALUES ($1, 'organisation')", values![Uuid::nil()])
            .await
            .unwrap();

        // Five units, the names of the portfolio and the programmes, and the stamp for the clients.
        assert_eq!(write(&db, &path).await.unwrap(), 10);
        let copy = empty().await;
        assert_eq!(restore(&copy, &path).await.unwrap(), 10);
        let units = Store::new(copy).units().await.unwrap();
        assert_eq!(units.len(), 4);
        for unit in units {
            assert_eq!(unit.parent_id, programmes.contains(&unit.id).then_some(portfolio), "{}", unit.name);
        }
    }

    #[tokio::test]
    async fn a_damaged_backup_changes_no_data() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.backup");
        std::fs::write(&path, "something else").unwrap();
        let db = empty().await;
        assert!(restore(&db, &path).await.unwrap_err().to_string().contains("no backup"));

        let id = uuid::Uuid::new_v4();
        let head = json!({ "persuader_server_backup": 1, "version": "0.6.0", "created_at": Utc::now(), "migrations": [1] });
        let table = json!({ "table": { "name": "users", "columns": ["id", "name", "role", "state"] } });
        let row = json!({ "row": [id, "Ada", "user", "active"] });
        let mut out = GzEncoder::new(File::create(&path).unwrap(), Compression::default());
        write!(out, "{head}\n{table}\n{row}\n").unwrap();
        out.finish().unwrap();
        assert!(restore(&db, &path).await.unwrap_err().to_string().contains("incomplete"));
        assert!(Store::new(db).user(id).await.unwrap().is_none());
    }
}
