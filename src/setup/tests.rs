//! The setup against a real database server, without starting the installed program.

use super::*;
use crate::{db::tests::empty, tests::fake_entra};
use axum::{
    body::{Body, to_bytes},
    http::StatusCode,
};
use serde_json::{Value, json};
use tower::ServiceExt;

struct Page {
    setup: Shared,
    folder: tempfile::TempDir,
}

impl Page {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        Self { setup: Arc::new(Setup::new(folder.path().into(), false).unwrap()), folder }
    }

    async fn call(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let method = if body.is_null() { "GET" } else { "POST" };
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(KEY_HEADER, &self.setup.key)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let answer = router(self.setup.clone()).oneshot(request).await.unwrap();
        let status = answer.status();
        let bytes = to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn values(&self, folder: &str) -> std::collections::HashMap<String, String> {
        env_file::read(&self.folder.path().join(folder)).unwrap()
    }
}

/// A new database as the form names it, with the password.
async fn form() -> Value {
    let url = empty().await;
    let name = url.query_one(name_of_database(&url), vec![]).await.unwrap().unwrap().get::<String>("name");
    let mut address = Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    if url.kind() == crate::db::Kind::Oracle {
        address.set_username(&name.unwrap()).unwrap();
        address.set_password(Some("test")).unwrap();
    } else {
        address.set_path(&name.unwrap());
    }
    let mut form = DatabaseForm::of(address.as_str()).unwrap();
    form.password =
        percent_encoding::percent_decode_str(address.password().unwrap()).decode_utf8().unwrap().into();
    serde_json::to_value(form).unwrap()
}

fn name_of_database(db: &Db) -> &'static str {
    match db.kind() {
        crate::db::Kind::Postgres => "SELECT current_database()::text AS name",
        crate::db::Kind::MariaDb => "SELECT database() AS name",
        crate::db::Kind::Mssql => "SELECT db_name() AS name",
        crate::db::Kind::Oracle => "SELECT user AS name FROM dual",
    }
}

fn free_port() -> String {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string()
}

async fn entra() -> Value {
    let url = format!("{}/tenant-id/v2.0", fake_entra().await);
    json!({ "id": "entra", "url": url, "client_id": "id", "client_secret": "entra-secret" })
}

fn installation(database: &Value, folder: &str, providers: Value) -> Value {
    json!({ "database": database, "existing": null, "folder": folder, "replace": false, "listen": free_port(),
            "public_url": "https://persuader.example.com", "name": "One", "providers": providers })
}

fn issue_of(answer: &(StatusCode, Value)) -> (&str, &str) {
    let issue = &answer.1["issues"][0];
    (issue["path"].as_str().unwrap_or_default(), issue["message"].as_str().unwrap_or_default())
}

#[tokio::test]
async fn nobody_without_the_key_of_the_page_is_answered() {
    let page = Page::new();
    for key in ["", "wrong"] {
        let request =
            Request::builder().uri("/api/setup").header(KEY_HEADER, key).body(Body::empty()).unwrap();
        let answer = router(page.setup.clone()).oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    }
    let (status, start) = page.call("/api/setup", Value::Null).await;
    assert_eq!((status, &start["existing"]), (StatusCode::OK, &Value::Null));
}

#[tokio::test]
async fn a_second_server_takes_over_the_settings_of_the_first() {
    let (page, database) = (Page::new(), form().await);
    let (_, found) = page.call("/api/setup/database", database.clone()).await;
    assert_eq!(found["state"], "empty");

    let install = installation(&database, "", json!([]));
    assert_eq!(issue_of(&page.call("/api/setup/install", install).await), ("folder", "required"));
    let install = installation(&database, "one", json!([]));
    assert_eq!(issue_of(&page.call("/api/setup/install", install).await), ("providers", "required"));
    // Nothing has happened until now.
    assert_eq!(page.call("/api/setup/database", database.clone()).await.1["state"], "empty");

    let (status, done) =
        page.call("/api/setup/install", installation(&database, "one", json!([entra().await]))).await;
    assert_eq!((status, &done["needs_admin"]), (StatusCode::OK, &json!(true)));
    let url = Url::parse(done["url"].as_str().unwrap()).unwrap();
    assert_eq!((url.path(), url.fragment().unwrap().len()), ("/claim-admin", 43));
    let first = page.values("one");
    assert!(!first.contains_key("PERSUADER_SERVER_PUBLIC_URL"));

    let (_, found) = page.call("/api/setup/database", database.clone()).await;
    let shared = &found["installation"]["shared"];
    assert_eq!((&found["state"], &found["installation"]["key_known"]), (&json!("installed"), &json!(false)));
    assert_eq!(shared["providers"][0]["client_id"], "id");
    assert!(!found.to_string().contains("secret"), "{found}");

    // Only on purpose, only with the key of the first server, and never over another one.
    let mut second = installation(&database, "two", json!([]));
    assert_eq!(page.call("/api/setup/install", second.clone()).await.1["error"], "outdated");
    second["existing"] = json!({ "key": SecretKey::generate().unwrap(), "change": false });
    assert_eq!(issue_of(&page.call("/api/setup/install", second.clone()).await), ("key", "wrong_key"));
    second["existing"]["key"] = json!(first["PERSUADER_SERVER_SECRET_KEY"]);
    second["folder"] = json!("one");
    assert_eq!(issue_of(&page.call("/api/setup/install", second.clone()).await), ("folder", "folder_in_use"));
    second["folder"] = json!("two");
    second["public_url"] = json!("http://localhost:8421");
    let (status, answer) = page.call("/api/setup/install", second).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let values = page.values("two");
    assert_eq!(values["PERSUADER_SERVER_PUBLIC_URL"], "http://localhost:8421/");
    assert_eq!(values["PERSUADER_SERVER_DATABASE_URL"], first["PERSUADER_SERVER_DATABASE_URL"]);

    // What the program does with it at the start.
    let db = Db::connect(&values["PERSUADER_SERVER_DATABASE_URL"]).await.unwrap();
    let settings = Store::new(db).settings().await.unwrap().unwrap();
    let (mut options, matches) = crate::config::Options::matches_for_test(&[]);
    options.secret_key = values["PERSUADER_SERVER_SECRET_KEY"].clone();
    options.complete(&matches, &settings).unwrap();
    assert_eq!(options.entra.client_secret, "entra-secret");
    let providers = options.providers().unwrap();
    assert_eq!(providers.iter().map(|provider| provider.id).collect::<Vec<_>>(), ["entra"]);
}

#[tokio::test]
async fn a_missing_database_is_created() {
    let (page, mut database) = (Page::new(), form().await);
    if database["kind"] == "oracle" {
        return;
    }
    let name = format!("{}_new", database["name"].as_str().unwrap());
    database["name"] = json!(name);
    assert_eq!(page.call("/api/setup/database", database.clone()).await.1["state"], "missing");
    let (status, answer) =
        page.call("/api/setup/install", installation(&database, "one", json!([entra().await]))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(page.call("/api/setup/database", database.clone()).await.1["state"], "installed");

    database["password"] = json!("wrong");
    let wrong = page.call("/api/setup/database", database).await;
    assert_eq!((wrong.0, issue_of(&wrong).0), (StatusCode::UNPROCESSABLE_ENTITY, "database"));
}

#[tokio::test]
async fn providers_are_asked_before_they_are_saved() {
    let page = Page::new();
    let entra = fake_entra().await;
    let check = async |id: &str, url: String, secret: &str| {
        let body = json!({ "id": id, "url": url, "client_id": "id", "client_secret": secret,
                           "public_url": "http://localhost:8420" });
        page.call("/api/setup/provider", body).await
    };
    // Whatever was entered, the id of the tenant is saved: the tokens name it.
    let (_, right) = check("entra", format!("{entra}/contoso/v2.0"), "entra-secret").await;
    assert_eq!(right["url"], format!("{entra}/tenant-id/v2.0"));
    let wrong = check("entra", format!("{entra}/contoso/v2.0"), "wrong").await;
    assert_eq!(issue_of(&wrong), ("client_secret", "wrong_client"));
    assert_eq!(issue_of(&check("entra", "common".into(), "x").await), ("url", "wrong_tenant"));
    assert_eq!(issue_of(&check("entra", "a/b".into(), "x").await), ("url", "wrong_tenant"));
    assert_eq!(issue_of(&check("keycloak", format!("{entra}/none"), "x").await), ("url", "no_provider"));
    assert_eq!(issue_of(&check("keycloak", "http://127.0.0.1:1".into(), "x").await), ("url", "unreachable"));
    // Another provider has to be exactly where it says.
    let other = check("keycloak", format!("{entra}/contoso/v2.0"), "entra-secret").await;
    assert_eq!(issue_of(&other).0, "url");
}
