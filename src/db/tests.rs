//! Databases for tests, and what every kind of database has to do alike.
//!
//! `DATABASE_URL` names the server that the tests use; each test gets a database of its own there. Its user must
//! be allowed to create databases (Oracle: users).

use super::*;
use chrono::{SubsecRound, Utc};
use std::sync::atomic::{AtomicU32, Ordering};
use tokio::sync::OnceCell;
use uuid::Uuid;

const PREFIX: &str = "persuader_test_";
/// Databases of runs that are over are deleted after this many seconds.
const KEEP: i64 = 3600;

/// An empty database.
pub async fn empty() -> Db {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    static CLEANED: OnceCell<()> = OnceCell::const_new();
    // Not in the environment of the tests, but in the developer's `.env`.
    dotenvy::dotenv().ok();
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is missing, see .env.example");
    let mut url = Url::parse(&url).unwrap();
    let admin = Db::connect(url.as_str()).await.unwrap();
    let now = Utc::now().timestamp();
    CLEANED.get_or_init(|| clean(&admin, now)).await;
    let name = format!("{PREFIX}{now}_{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    if admin.kind() == Kind::Oracle {
        admin
            .execute(&format!("CREATE USER {name} IDENTIFIED BY test QUOTA UNLIMITED ON users"), vec![])
            .await
            .unwrap();
        admin.execute(&format!("GRANT CREATE SESSION, CREATE TABLE TO {name}"), vec![]).await.unwrap();
        url.set_username(&name).unwrap();
        url.set_password(Some("test")).unwrap();
    } else {
        admin.execute(&format!("CREATE DATABASE {name}"), vec![]).await.unwrap();
        url.set_path(&name);
    }
    Db::connect(url.as_str()).await.unwrap()
}

/// A database with all tables.
pub async fn ready() -> Db {
    let db = empty().await;
    migrate::run(&db).await.unwrap();
    db
}

async fn clean(admin: &Db, now: i64) {
    let sql = match admin.kind() {
        Kind::Postgres => "SELECT datname AS name FROM pg_database",
        Kind::MariaDb => "SELECT schema_name AS name FROM information_schema.schemata",
        Kind::Mssql => "SELECT name FROM sys.databases",
        Kind::Oracle => "SELECT lower(username) AS name FROM all_users",
    };
    for row in admin.query(sql, vec![]).await.unwrap() {
        let name: String = row.get("name").unwrap();
        let started = name.strip_prefix(PREFIX).and_then(|rest| rest.split('_').next()?.parse::<i64>().ok());
        if started.is_some_and(|started| started < now - KEEP) {
            let sql = match admin.kind() {
                Kind::Oracle => format!("DROP USER {name} CASCADE"),
                _ => format!("DROP DATABASE {name}"),
            };
            // Another run may be faster.
            admin.execute(&sql, vec![]).await.ok();
        }
    }
}

#[test]
fn sql_is_translated() {
    let sql = "UPDATE t SET a = $2, at = {now}, b = '{$1}' WHERE id = $1 OR c = $2";
    let translate = |kind: Kind| kind.translate(sql, values!["one", "two"]).unwrap();
    let (postgres, parameters) = translate(Kind::Postgres);
    assert_eq!(postgres, "UPDATE t SET a = $2, at = now(), b = '{$1}' WHERE id = $1 OR c = $2");
    assert_eq!(parameters, values!["one", "two"]);
    let (oracle, parameters) = translate(Kind::Oracle);
    assert_eq!(
        oracle,
        "UPDATE t SET a = :p1, at = sys_extract_utc(systimestamp), b = '{$1}' WHERE id = :p2 OR c = :p3"
    );
    assert_eq!(parameters, values!["two", "one", "two"]);
    assert!(translate(Kind::MariaDb).0.ends_with("WHERE id = ? OR c = ?"));
    assert!(translate(Kind::Mssql).0.ends_with("WHERE id = @P1 OR c = @P2"));

    for wrong in ["SELECT $3", "SELECT $", "SELECT {what}", "SELECT 'open"] {
        assert!(Kind::MariaDb.translate(wrong, values!["one"]).is_err(), "{wrong}");
    }
}

#[tokio::test]
async fn values_come_back_as_they_were() {
    let db = empty().await;
    db.execute(
        "CREATE TABLE things (id {uuid} PRIMARY KEY, name {key}, body {text}, config {json}, data {bytes},
             digest {hash}, happened {time}, amount {long}, enabled {bool}, ratio {double})",
        vec![],
    )
    .await
    .unwrap();
    const INSERT: &str = "INSERT INTO things VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)";
    let id = Uuid::new_v4();
    // More than the 32767 bytes that Oracle has in a plain parameter, and characters of 1 to 4 bytes.
    let body = "Größe ≤ 🦀 'x' \\ $1 {now}\n".repeat(5_000);
    let config = serde_json::json!({ "z": 1, "a": { "text": "ä".repeat(40_000) } });
    let data: Vec<u8> = (0..=255).cycle().take(200_000).collect();
    let time = Utc::now().trunc_subsecs(6);
    let written = values![id, "Ärger", body, config, data, vec![7u8; 32], time, i64::MAX, true, 0.25];
    assert_eq!(db.execute(INSERT, written).await.unwrap(), 1);
    let row = db.query_one("SELECT * FROM things WHERE id = $1", values![id]).await.unwrap().unwrap();
    assert_eq!(row.get::<Uuid>("id").unwrap(), id);
    assert_eq!(row.get::<String>("name").unwrap(), "Ärger");
    assert!(row.get::<String>("body").unwrap() == body);
    // Also the order of the keys.
    let expected = config.to_string();
    assert!(row.get::<String>("config").unwrap() == expected);
    assert!(row.get::<Vec<u8>>("data").unwrap() == data);
    assert_eq!(row.get::<chrono::DateTime<Utc>>("happened").unwrap(), time);
    assert_eq!(row.get::<i64>("amount").unwrap(), i64::MAX);
    assert!(row.get::<bool>("enabled").unwrap());
    assert_eq!(row.get::<f64>("ratio").unwrap(), 0.25);
    assert!(row.get::<i64>("nothing").is_err());

    // Empty, and nothing at all.
    let id = Uuid::new_v4();
    let nothing = values![
        id,
        "",
        "",
        None::<serde_json::Value>,
        None::<Vec<u8>>,
        None::<Vec<u8>>,
        None::<chrono::DateTime<Utc>>,
        None::<i64>,
        None::<bool>,
        None::<f64>,
    ];
    db.execute(INSERT, nothing).await.unwrap();
    let row = db.query_one("SELECT * FROM things WHERE id = $1", values![id]).await.unwrap().unwrap();
    assert_eq!(row.get::<String>("body").unwrap(), "");
    assert_eq!(row.get::<Option<Vec<u8>>>("data").unwrap(), None);
    assert_eq!(row.get::<Option<chrono::DateTime<Utc>>>("happened").unwrap(), None);
    assert_eq!(row.get::<Option<bool>>("enabled").unwrap(), None);

    // The clock of the database is UTC, the comparison exact, and only so many rows come back.
    let sql = "SELECT id FROM things WHERE happened BETWEEN $1 AND {now} ORDER BY id
               OFFSET 0 ROWS FETCH NEXT 5 ROWS ONLY";
    assert_eq!(db.query(sql, values![time]).await.unwrap().len(), 1);
    let sql = "SELECT count(*) AS n FROM things WHERE name = $1";
    assert_eq!(db.query_one(sql, values!["ärger"]).await.unwrap().unwrap().get::<i64>("n").unwrap(), 0);
}

#[tokio::test]
async fn transactions_are_taken_back_and_their_locks_released() {
    let db = empty().await;
    db.execute("CREATE TABLE things (id {long} PRIMARY KEY, name {key} NOT NULL)", vec![]).await.unwrap();
    let insert = "INSERT INTO things (id, name) VALUES ($1, $2)";
    let count = "SELECT count(*) AS n FROM things";

    let mut transaction = db.begin().await.unwrap();
    transaction.execute(insert, values![1i64, "one"]).await.unwrap();
    assert_eq!(transaction.query_one(count, vec![]).await.unwrap().unwrap().get::<i64>("n").unwrap(), 1);
    drop(transaction);
    // Waits for the lock if the first transaction still has it.
    tokio::time::timeout(std::time::Duration::from_secs(10), db.execute(insert, values![1i64, "one"]))
        .await
        .expect("the lock is still there")
        .unwrap();

    let error = db.execute(insert, values![1i64, "again"]).await.unwrap_err();
    assert!(error.is_unique_violation(), "{error}");
    assert!(!db.execute("DELETE FROM nothing", vec![]).await.unwrap_err().is_unique_violation());

    let mut transaction = db.begin().await.unwrap();
    // Also counts rows that keep their value.
    let update = "UPDATE things SET name = 'one' WHERE id = $1";
    assert_eq!(transaction.execute(update, values![1i64]).await.unwrap(), 1);
    assert_eq!(transaction.execute(update, values![2i64]).await.unwrap(), 0);
    transaction.execute(insert, values![2i64, "two"]).await.unwrap();
    transaction.commit().await.unwrap();
    assert_eq!(db.query_one(count, vec![]).await.unwrap().unwrap().get::<i64>("n").unwrap(), 2);

    // More transactions than connections, some of them given up.
    let tasks = (10..60i64).map(|id| {
        let db = db.clone();
        tokio::spawn(async move {
            let mut transaction = db.begin().await.unwrap();
            transaction.execute(insert, values![id, "many"]).await.unwrap();
            if id % 2 == 0 {
                transaction.commit().await.unwrap();
            }
        })
    });
    for task in tasks.collect::<Vec<_>>() {
        task.await.unwrap();
    }
    assert_eq!(db.query_one(count, vec![]).await.unwrap().unwrap().get::<i64>("n").unwrap(), 27);
}

#[tokio::test]
async fn servers_update_the_tables_at_the_same_time() {
    let db = empty().await;
    let before = migrate::status(&db).await.unwrap();
    assert_eq!((before.current(), before.pending.len()), (0, migrate::MIGRATIONS.len()));
    let servers = (0..4).map(|_| {
        let db = db.clone();
        tokio::spawn(async move { migrate::run(&db).await })
    });
    for server in servers.collect::<Vec<_>>() {
        server.await.unwrap().unwrap();
    }
    let after = migrate::status(&db).await.unwrap();
    assert_eq!((after.current(), after.pending.len()), (migrate::latest(), 0));
}

#[tokio::test]
async fn an_interrupted_update_goes_on_where_it_stopped() {
    let db = empty().await;
    if matches!(db.kind(), Kind::Postgres | Kind::Mssql) {
        // They take back an unfinished migration themselves.
        return;
    }
    migrate::stop_after(&db, 3).await.unwrap();
    assert_eq!(migrate::status(&db).await.unwrap().current(), 0);
    // Begun by a program with other statements.
    let checksum = "SELECT checksum FROM schema_migrations";
    let checksum: String = db.query_one(checksum, vec![]).await.unwrap().unwrap().get("checksum").unwrap();
    let change = "UPDATE schema_migrations SET checksum = $1";
    db.execute(change, values!["other"]).await.unwrap();
    assert!(migrate::run(&db).await.is_err());
    db.execute(change, values![checksum]).await.unwrap();
    migrate::run(&db).await.unwrap();
    assert_eq!(migrate::status(&db).await.unwrap().current(), migrate::latest());
    db.query("SELECT * FROM profiles", vec![]).await.unwrap();
}

/// Backups rely on it.
#[tokio::test]
async fn the_migrations_describe_all_columns() {
    let db = ready().await;
    let sql = match db.kind() {
        Kind::Postgres => {
            "SELECT table_name, column_name FROM information_schema.columns WHERE table_schema = 'public'"
        }
        Kind::MariaDb => {
            "SELECT table_name, column_name FROM information_schema.columns WHERE table_schema = database()"
        }
        Kind::Mssql => "SELECT table_name, column_name FROM information_schema.columns",
        Kind::Oracle => {
            "SELECT lower(table_name) AS table_name, lower(column_name) AS column_name FROM user_tab_columns"
        }
    };
    let mut found: Vec<(String, String)> = Vec::new();
    for row in db.query(sql, vec![]).await.unwrap() {
        let table: String = row.get("table_name").unwrap();
        if !table.starts_with("schema_") {
            found.push((table, row.get("column_name").unwrap()));
        }
    }
    let mut described: Vec<_> = migrate::tables(|_| true)
        .into_iter()
        .flat_map(|table| table.columns.into_iter().map(move |(column, _)| (table.name.clone(), column)))
        .collect();
    found.sort();
    described.sort();
    assert_eq!(found, described);
}

#[tokio::test]
async fn a_database_of_a_version_before_0_5_is_taken_over() {
    let db = empty().await;
    if db.kind() != Kind::Postgres {
        return;
    }
    db.execute("CREATE TABLE _sqlx_migrations (version {long}, success {bool})", vec![]).await.unwrap();
    // All migrations, so that this test need not change with a new one.
    for migration in migrate::MIGRATIONS {
        let values = values![migration.version, migration.version == 1];
        db.execute("INSERT INTO _sqlx_migrations VALUES ($1, $2)", values).await.unwrap();
    }
    let status = migrate::status(&db).await.unwrap();
    assert_eq!((status.current(), status.pending.len()), (1, migrate::MIGRATIONS.len() - 1));
    db.execute("UPDATE _sqlx_migrations SET success = true WHERE version <> 5", vec![]).await.unwrap();
    assert_eq!(migrate::status(&db).await.unwrap().pending, ["servers"]);
    // Its tables are there already, so only the new one is created.
    migrate::run(&db).await.unwrap();
    let status = migrate::status(&db).await.unwrap();
    assert_eq!((status.current(), status.pending.len()), (migrate::latest(), 0));
}

#[tokio::test]
async fn rows_can_be_read_one_by_one() {
    let db = empty().await;
    db.execute("CREATE TABLE files (id {long} PRIMARY KEY, content {bytes})", vec![]).await.unwrap();
    let content = |id: i64| vec![id as u8; 10_000];
    for id in 0..25 {
        db.execute("INSERT INTO files (id, content) VALUES ($1, $2)", values![id, content(id)])
            .await
            .unwrap();
    }
    let mut transaction = db.begin().await.unwrap();
    let mut next = 0;
    let sql = "SELECT id, content FROM files ORDER BY id";
    let mut each = |row: Row| {
        assert_eq!(row.get::<i64>("id")?, next);
        assert_eq!(row.get::<Vec<u8>>("content")?, content(next));
        next += 1;
        Ok(())
    };
    transaction.stream(sql, &mut each).await.unwrap();
    assert_eq!(next, 25);
    transaction.stream("SELECT id FROM files WHERE id > 99", &mut |_| panic!("no rows")).await.unwrap();

    let mut count = 0;
    let mut each = |_| {
        count += 1;
        if count == 3 { Err(Error::new("enough")) } else { Ok(()) }
    };
    assert!(transaction.stream(sql, &mut each).await.unwrap_err().to_string().contains("enough"));
    assert_eq!(count, 3);
}
