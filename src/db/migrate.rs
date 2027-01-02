//! Creates the tables and brings them up to date. A migration is a file in `migrations/`, written once for all
//! databases (see [`super::Kind::word`]), and is never changed after its release.
//!
//! PostgreSQL and SQL Server apply a migration as a whole or not at all. MariaDB and Oracle commit every change of a
//! table at once; there the table `schema_migrations` counts the finished statements, and the next attempt goes on
//! after them.

use super::{Db, Kind, Result, Row, Value};
use crate::values;
use anyhow::{Context, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    sql: &'static str,
}

/// In ascending order. A gap may be filled later: what counts is which ones a database has.
pub const MIGRATIONS: &[Migration] = &[
    Migration { version: 1, name: "initial", sql: include_str!("../../migrations/0001_initial.sql") },
    Migration { version: 3, name: "projects", sql: include_str!("../../migrations/0003_projects.sql") },
    Migration { version: 4, name: "knowledge", sql: include_str!("../../migrations/0004_knowledge.sql") },
    Migration { version: 5, name: "servers", sql: include_str!("../../migrations/0005_servers.sql") },
    Migration { version: 6, name: "pm2", sql: include_str!("../../migrations/0006_pm2.sql") },
    Migration { version: 7, name: "extensions", sql: include_str!("../../migrations/0007_extensions.sql") },
    Migration { version: 8, name: "live boards", sql: include_str!("../../migrations/0008_live_boards.sql") },
    Migration { version: 9, name: "plugins", sql: include_str!("../../migrations/0009_plugins.sql") },
    Migration { version: 10, name: "settings", sql: include_str!("../../migrations/0010_settings.sql") },
    Migration { version: 11, name: "workflows", sql: include_str!("../../migrations/0011_workflows.sql") },
    Migration { version: 12, name: "milestones", sql: include_str!("../../migrations/0012_milestones.sql") },
    Migration {
        version: 13,
        name: "priorities and attachments",
        sql: include_str!("../../migrations/0013_priorities_attachments.sql"),
    },
    Migration { version: 14, name: "runners", sql: include_str!("../../migrations/0014_runners.sql") },
    Migration {
        version: 15,
        name: "run branches",
        sql: include_str!("../../migrations/0015_run_branches.sql"),
    },
    Migration { version: 16, name: "computers", sql: include_str!("../../migrations/0016_computers.sql") },
    Migration { version: 17, name: "schedules", sql: include_str!("../../migrations/0017_schedules.sql") },
    Migration { version: 18, name: "item links", sql: include_str!("../../migrations/0018_item_links.sql") },
];

/// The version of the tables that this program works with.
pub fn latest() -> i64 {
    MIGRATIONS.last().map_or(0, |migration| migration.version)
}

impl Migration {
    /// The statements without comments. A semicolon ends one only at the end of a line.
    fn statements(&self) -> impl Iterator<Item = String> {
        let lines: Vec<_> = self
            .sql
            .lines()
            .map(|line| line.split_once("--").map_or(line, |(sql, _)| sql).trim_end())
            .filter(|line| !line.trim().is_empty())
            .collect();
        let sql = lines.join("\n") + "\n";
        let statements: Vec<_> = sql.split(";\n").map(|part| part.trim().to_owned()).collect();
        statements.into_iter().filter(|part| !part.is_empty())
    }

    /// Of the statements, so that a comment may still be corrected.
    fn checksum(&self) -> String {
        self.checksum_of(usize::MAX)
    }

    /// Of the first `count` statements.
    fn checksum_of(&self, count: usize) -> String {
        let mut hash = Sha256::new();
        self.statements().take(count).for_each(|statement| hash.update(statement + ";"));
        hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

/// How the tables of the database compare to this program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    /// The migrations that are complete, also those that only a newer program knows.
    pub applied: Vec<i64>,
    /// Migrations of this program that the database lacks.
    pub pending: Vec<&'static str>,
}

impl Status {
    fn new(applied: Vec<i64>) -> Self {
        let missing = MIGRATIONS.iter().filter(|migration| !applied.contains(&migration.version));
        Self { pending: missing.map(|migration| migration.name).collect(), applied }
    }

    pub fn current(&self) -> i64 {
        self.applied.last().copied().unwrap_or(0)
    }

    /// A newer program has updated the tables.
    pub fn is_newer(&self) -> bool {
        self.current() > latest()
    }
}

struct Applied {
    version: i64,
    checksum: String,
    statements: i64,
    finished: bool,
}

impl Applied {
    fn read(row: &Row) -> Result<Self> {
        Ok(Self {
            version: row.get("version")?,
            checksum: row.get("checksum")?,
            statements: row.get("statements")?,
            finished: row.get::<Option<chrono::DateTime<chrono::Utc>>>("finished_at")?.is_some(),
        })
    }
}

/// Does not change anything.
pub async fn status(db: &Db) -> anyhow::Result<Status> {
    Ok(Status::new(if exists(db, "schema_migrations").await? {
        applied(db).await?.iter().filter(|row| row.finished).map(|row| row.version).collect()
    } else if exists(db, "_sqlx_migrations").await? {
        // Versions before 0.5 had another table, see `adopt`.
        former(db).await?.iter().map(|migration| migration.version).collect()
    } else {
        Vec::new()
    }))
}

/// Brings the tables up to date. Servers may do this at the same time. A database that is newer than the program is
/// left alone: the version before an update has to work with the new tables.
pub async fn run(db: &Db) -> anyhow::Result<()> {
    run_some(db, |_| true).await
}

/// Applies only the migrations that `wanted` names by their version, for data of an older program.
pub async fn run_some(db: &Db, wanted: impl Fn(i64) -> bool) -> anyhow::Result<()> {
    create_own_tables(db).await?;
    // The transaction holds the lock on this row while other connections change the tables.
    let mut lock = db.begin().await?;
    lock.execute("UPDATE schema_lock SET id = id WHERE id = 1", vec![]).await?;

    adopt(db).await?;
    let applied = applied(db).await?;
    for migration in MIGRATIONS.iter().filter(|migration| wanted(migration.version)) {
        let known = applied.iter().find(|row| row.version == migration.version);
        if let Some(known) = known {
            let same = known.checksum == migration.checksum()
                || (!known.finished
                    && known.checksum == migration.checksum_of(usize::try_from(known.statements)?));
            ensure!(
                same,
                "another version of persuader-server has {} the migration {} {}, which differs from this one",
                if known.finished { "applied" } else { "begun" },
                migration.version,
                migration.name
            );
            if known.finished {
                continue;
            }
        }
        tracing::info!("updating the database: {} {}", migration.version, migration.name);
        apply(db, migration, known.map_or(0, |row| row.statements))
            .await
            .with_context(|| format!("the migration {} {} failed", migration.version, migration.name))?;
    }
    lock.commit().await?;
    Ok(())
}

async fn create_own_tables(db: &Db) -> anyhow::Result<()> {
    create(
        db,
        "CREATE TABLE schema_migrations (
             version {long} NOT NULL PRIMARY KEY, name {key} NOT NULL, checksum {key} NOT NULL,
             statements {long} NOT NULL, started_at {time} NOT NULL, finished_at {time})",
        "schema_migrations",
    )
    .await?;
    create(db, "CREATE TABLE schema_lock (id {long} NOT NULL PRIMARY KEY)", "schema_lock").await?;
    if let Err(error) = db.execute("INSERT INTO schema_lock (id) VALUES (1)", vec![]).await
        && !error.is_unique_violation()
    {
        return Err(error.into());
    }
    Ok(())
}

async fn apply(db: &Db, migration: &Migration, done: i64) -> anyhow::Result<()> {
    const COUNT: &str = "UPDATE schema_migrations SET statements = $2, checksum = $3 WHERE version = $1";
    const FINISH: &str = "UPDATE schema_migrations SET finished_at = {now}, checksum = $2 WHERE version = $1";
    const START: &str = "INSERT INTO schema_migrations (version, name, checksum, statements, started_at)
                         VALUES ($1, $2, $3, 0, {now})";
    let start = values![migration.version, migration.name, migration.checksum_of(0)];
    if matches!(db.kind(), Kind::Postgres | Kind::Mssql) {
        let mut transaction = db.begin().await?;
        transaction.execute(START, start).await?;
        for statement in migration.statements() {
            transaction.execute(&statement, vec![]).await?;
        }
        transaction.execute(FINISH, values![migration.version, migration.checksum()]).await?;
        transaction.commit().await?;
        return Ok(());
    }
    if done == 0
        && let Err(error) = db.execute(START, start).await
        && !error.is_unique_violation()
    {
        return Err(error.into());
    }
    for (index, statement) in (1i64..).zip(migration.statements()).skip(usize::try_from(done)?) {
        db.execute(&statement, vec![]).await.with_context(|| format!("in statement {index}"))?;
        // Only what is finished has to stay as it is: a corrected release may change the statement that failed.
        let checksum = migration.checksum_of(usize::try_from(index)?);
        db.execute(COUNT, values![migration.version, index, checksum]).await?;
    }
    db.execute(FINISH, values![migration.version, migration.checksum()]).await?;
    Ok(())
}

/// Takes over a PostgreSQL database of a version before 0.5, which had another table for its migrations.
async fn adopt(db: &Db) -> anyhow::Result<()> {
    if db.kind() != Kind::Postgres || !exists(db, "_sqlx_migrations").await? || !applied(db).await?.is_empty()
    {
        return Ok(());
    }
    for migration in former(db).await? {
        db.execute(
            "INSERT INTO schema_migrations (version, name, checksum, statements, started_at, finished_at)
             VALUES ($1, $2, $3, 0, {now}, {now})",
            values![migration.version, migration.name, migration.checksum()],
        )
        .await?;
    }
    Ok(())
}

/// The migrations that a version before 0.5 has applied.
async fn former(db: &Db) -> Result<Vec<&'static Migration>> {
    let rows = db.query("SELECT version FROM _sqlx_migrations WHERE success", vec![]).await?;
    let versions = rows.iter().map(|row| row.get("version")).collect::<Result<Vec<i64>>>()?;
    Ok(MIGRATIONS.iter().filter(|migration| versions.contains(&migration.version)).collect())
}

/// A table as the migrations describe it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    /// The columns with the word for their type, see [`super::Kind::word`].
    pub columns: Vec<(String, String)>,
    /// The column that names another row of the same table by its `id`, as in a tree.
    pub parent: Option<String>,
}

/// The tables after the migrations that `wanted` names, in an order in which every table comes after those it
/// refers to.
pub fn tables(wanted: impl Fn(i64) -> bool) -> Vec<Table> {
    let mut tables: Vec<Table> = Vec::new();
    for statement in
        MIGRATIONS.iter().filter(|migration| wanted(migration.version)).flat_map(Migration::statements)
    {
        let words: Vec<_> = statement.split_whitespace().collect();
        if let ["CREATE", "TABLE", name, ..] = words[..] {
            let columns = statement.lines().skip(1).filter_map(column).collect();
            let reference = format!(" REFERENCES {name} (id)");
            let parent = statement.lines().find(|line| line.contains(&reference)).and_then(column);
            let parent = parent.map(|(column, _)| column);
            tables.push(Table { name: name.to_owned(), columns, parent });
        } else if let ["ALTER", "TABLE", name, "ADD", ..] = words[..]
            && let Some(table) = tables.iter_mut().find(|table| table.name == name)
        {
            table.columns.extend(statement.split_once(" ADD ").and_then(|(_, column_)| column(column_)));
        }
    }
    tables
}

/// `name {type} ...`
fn column(line: &str) -> Option<(String, String)> {
    let mut words = line.split_whitespace();
    let name = words.next()?;
    let kind = words.next()?.strip_prefix('{')?.split_once('}')?.0;
    Some((name.to_owned(), kind.to_owned()))
}

/// Leaves the first migration after some of its statements, as a server that loses its power.
#[cfg(test)]
pub async fn stop_after(db: &Db, statements: usize) -> anyhow::Result<()> {
    create_own_tables(db).await?;
    let first = &MIGRATIONS[0];
    db.execute(
        "INSERT INTO schema_migrations (version, name, checksum, statements, started_at)
         VALUES ($1, $2, $3, $4, {now})",
        values![first.version, first.name, first.checksum_of(statements), i64::try_from(statements)?],
    )
    .await?;
    for statement in first.statements().take(statements) {
        db.execute(&statement, vec![]).await?;
    }
    Ok(())
}

async fn applied(db: &Db) -> Result<Vec<Applied>> {
    let rows = db.query("SELECT * FROM schema_migrations ORDER BY version", vec![]).await?;
    rows.iter().map(Applied::read).collect()
}

async fn create(db: &Db, sql: &str, table: &str) -> anyhow::Result<()> {
    if exists(db, table).await? {
        return Ok(());
    }
    match db.execute(sql, vec![]).await {
        // Another server was faster.
        Err(_) if exists(db, table).await? => Ok(()),
        result => result.map(drop).with_context(|| format!("could not create the table {table}")),
    }
}

async fn exists(db: &Db, table: &str) -> Result<bool> {
    let sql = match db.kind() {
        Kind::Postgres => {
            "SELECT 1 AS found FROM information_schema.tables
             WHERE table_schema = current_schema() AND table_name = $1"
        }
        Kind::MariaDb => {
            "SELECT 1 AS found FROM information_schema.tables WHERE table_schema = database() AND table_name = $1"
        }
        Kind::Mssql => {
            "SELECT 1 AS found FROM information_schema.tables
             WHERE table_schema = schema_name() AND table_name = $1"
        }
        Kind::Oracle => "SELECT 1 AS found FROM user_tables WHERE table_name = upper($1)",
    };
    Ok(db.query_one(sql, vec![Value::Text(table.to_owned())]).await?.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_are_numbered_and_their_statements_are_found() {
        assert!(MIGRATIONS.is_sorted_by(|first, second| first.version < second.version));
        for migration in MIGRATIONS {
            for statement in migration.statements() {
                assert!(!statement.contains("--") && !statement.ends_with(';'), "{statement}");
                for kind in [Kind::Postgres, Kind::MariaDb, Kind::Mssql, Kind::Oracle] {
                    kind.translate(&statement, vec![]).unwrap();
                }
            }
        }
    }
}
