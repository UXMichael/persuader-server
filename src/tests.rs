//! Whole requests against a database of their own. They need PostgreSQL (`docker compose up -d --wait`) and
//! DATABASE_URL, see `.env.example`.

use crate::{
    App,
    config::Options,
    db::{Db, tests::ready},
    router,
    secret::challenge,
    store::{Account, Role, SessionKind, State, Store},
    values,
};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Method, Request, StatusCode, header},
    routing::{get, post},
};
use serde_json::{Value, json};

use tower::ServiceExt;
use uuid::Uuid;

fn app(db: &Db, arguments: &[&str]) -> App {
    let mut options = Options::for_test(&[&["--admins", "admin@example.com"], arguments].concat());
    options.github.client_secret = "github-secret".into();
    options.keycloak.client_secret = "persuader-dev-secret".into();
    App::new(Store::new(db.clone()), options).unwrap()
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Answer {
    fn location(&self) -> &str {
        self.headers[header::LOCATION].to_str().unwrap()
    }

    /// The cookies as the browser sends them back.
    fn cookies(&self) -> String {
        let values = self.headers.get_all(header::SET_COOKIE).iter();
        let pairs: Vec<_> = values.map(|value| value.to_str().unwrap().split(';').next().unwrap()).collect();
        pairs.join("; ")
    }
}

/// `credential` is a cookie or `Bearer <token>`.
async fn send(app: &App, method: Method, path: &str, credential: &str, body: Value) -> Answer {
    let name = if credential.starts_with("Bearer ") { header::AUTHORIZATION } else { header::COOKIE };
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(name, credential)
        .header("x-persuader-request", "1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    call(app, request).await
}

async fn call(app: &App, request: Request<Body>) -> Answer {
    let response = router(app.clone()).oneshot(request).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    Answer { status, headers, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

async fn read(app: &App, path: &str, credential: &str) -> Answer {
    send(app, Method::GET, path, credential, Value::Null).await
}

fn account(name: &str) -> Account {
    Account {
        provider: "github",
        issuer: "https://github.com".into(),
        subject: name.into(),
        login: name.into(),
        name: name.into(),
        email: Some(format!("{name}@example.com")),
    }
}

/// An active user with the cookie of a session.
async fn user(app: &App, name: &str, role: Role) -> (Uuid, String) {
    let user = app.store.sign_in(&account(name), false).await.unwrap();
    app.store.update_user(user.id, Some(role), Some(State::Active)).await.unwrap();
    let (token, _) = app.store.create_session(user.id, SessionKind::Web, "Test").await.unwrap();
    (user.id, format!("persuader_session={token}"))
}

#[tokio::test]
async fn providers_are_listed_and_nothing_else_without_sign_in() {
    let db = ready().await;
    let app = app(&db, &["--github-client-id", "id"]);
    let info = read(&app, "/api/v1/info", "").await;
    let ready: Vec<_> =
        info.body["providers"].as_array().unwrap().iter().map(|p| (&p["id"], &p["ready"])).collect();
    assert_eq!(json!(ready), json!([["github", true], ["gitlab", false], ["google", false]]));
    assert_eq!(info.headers[header::CACHE_CONTROL], "no-store");

    for path in ["/api/v1/me", "/api/v1/users", "/api/v1/providers", "/api/v1/users/me/profiles"] {
        assert_eq!(read(&app, path, "").await.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(read(&app, path, "Bearer wrong").await.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    assert_eq!(read(&app, "/api/v1/nothing", "").await.status, StatusCode::NOT_FOUND);
    assert_eq!(read(&app, "/health", "").await.status, StatusCode::OK);
}

#[tokio::test]
async fn a_new_user_waits_for_an_administrator() {
    let db = ready().await;
    let app = app(&db, &[]);
    let new = app.store.sign_in(&account("eve"), false).await.unwrap();
    let (token, _) = app.store.create_session(new.id, SessionKind::Web, "Test").await.unwrap();
    let eve = format!("persuader_session={token}");
    assert_eq!(read(&app, "/api/v1/me", &eve).await.body["state"], "pending");
    assert_eq!(read(&app, "/api/v1/users/me/profiles", &eve).await.status, StatusCode::FORBIDDEN);

    let (admin_id, admin) = user(&app, "ada", Role::Admin).await;
    let path = format!("/api/v1/users/{}", new.id);
    assert_eq!(
        send(&app, Method::PATCH, &path, &eve, json!({ "state": "active" })).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&app, Method::PATCH, &path, &admin, json!({ "state": "active" })).await.status,
        StatusCode::OK
    );
    assert_eq!(read(&app, "/api/v1/users/me/profiles", &eve).await.status, StatusCode::OK);

    // Blocking ends the sessions, and nobody locks themselves out.
    send(&app, Method::PATCH, &path, &admin, json!({ "state": "blocked" })).await;
    assert_eq!(read(&app, "/api/v1/me", &eve).await.status, StatusCode::UNAUTHORIZED);
    let own = format!("/api/v1/users/{admin_id}");
    assert_eq!(
        send(&app, Method::PATCH, &own, &admin, json!({ "role": "user" })).await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn profiles_belong_to_their_user() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, ann) = user(&app, "ann", Role::User).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let (_, admin) = user(&app, "ada", Role::Admin).await;

    let new = json!({ "name": " Planning ", "config": { "model": "opus", "chat-mode": "ask" } });
    let created = send(&app, Method::POST, "/api/v1/users/me/profiles", &bob, new.clone()).await;
    assert_eq!((created.status, &created.body["name"]), (StatusCode::CREATED, &json!("Planning")));
    // The order of the keys is that of the user.
    assert_eq!(created.body["config"].to_string(), r#"{"model":"opus","chat-mode":"ask"}"#);
    assert_eq!(
        send(&app, Method::POST, "/api/v1/users/me/profiles", &bob, new).await.body["error"],
        "name_taken"
    );

    let path = format!("/api/v1/profiles/{}", created.body["id"].as_str().unwrap());
    let list = format!("/api/v1/users/{bob_id}/profiles");
    assert_eq!(read(&app, &path, &ann).await.status, StatusCode::NOT_FOUND);
    assert_eq!(send(&app, Method::DELETE, &path, &ann, Value::Null).await.status, StatusCode::NOT_FOUND);
    assert_eq!(read(&app, &list, &ann).await.status, StatusCode::FORBIDDEN);
    assert_eq!(read(&app, &list, &admin).await.body.as_array().unwrap().len(), 1);

    let change =
        |config: Value, version: i64| json!({ "name": "Planning", "config": config, "version": version });
    let saved = send(&app, Method::PUT, &path, &admin, change(json!({}), 1)).await;
    assert_eq!((saved.status, &saved.body["version"]), (StatusCode::OK, &json!(2)));
    let outdated = send(&app, Method::PUT, &path, &bob, change(json!({}), 1)).await;
    assert_eq!((outdated.status, &outdated.body["error"]), (StatusCode::CONFLICT, &json!("outdated")));
    let invalid = send(&app, Method::PUT, &path, &bob, change(json!({ "chat-mode": 1 }), 2)).await;
    assert_eq!(invalid.body["issues"][0]["path"], "/chat-mode");
    assert_eq!(send(&app, Method::DELETE, &path, &bob, Value::Null).await.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn other_sites_cannot_use_the_cookie() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, ann) = user(&app, "ann", Role::User).await;
    let request = Request::builder()
        .method(Method::DELETE)
        .uri("/api/v1/session")
        .header(header::COOKIE, &ann)
        .body(Body::empty())
        .unwrap();
    assert_eq!(call(&app, request).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        send(&app, Method::DELETE, "/api/v1/session", &ann, Value::Null).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(read(&app, "/api/v1/me", &ann).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_tool_exchanges_a_code_for_a_token_on_another_server() {
    let db = ready().await;
    let (first, second) = (app(&db, &[]), app(&db, &[]));
    let (_, ann) = user(&first, "ann", Role::User).await;
    let verifier = "v".repeat(43);
    let grant = json!({ "name": "persuader CLI", "challenge": challenge(&verifier) });
    let code =
        send(&first, Method::POST, "/api/v1/device/grants", &ann, grant.clone()).await.body["code"].clone();

    let exchange = json!({ "code": code, "verifier": verifier });
    let token = send(&second, Method::POST, "/api/v1/device/token", "", exchange.clone()).await;
    let bearer = format!("Bearer {}", token.body["token"].as_str().unwrap());
    assert_eq!(read(&first, "/api/v1/me", &bearer).await.body["name"], "ann");
    let names: Vec<_> = read(&first, "/api/v1/me/sessions", &ann)
        .await
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].clone())
        .collect();
    assert_eq!(names, ["persuader CLI", "Test"]);

    // A code works once, and never with another verifier.
    assert_eq!(
        send(&first, Method::POST, "/api/v1/device/token", "", exchange).await.status,
        StatusCode::UNAUTHORIZED
    );
    let code = send(&first, Method::POST, "/api/v1/device/grants", &ann, grant).await.body["code"].clone();
    let wrong = json!({ "code": code, "verifier": "w".repeat(43) });
    assert_eq!(
        send(&first, Method::POST, "/api/v1/device/token", "", wrong).await.status,
        StatusCode::UNAUTHORIZED
    );
    // The token of a tool is no cookie of a browser.
    let cookie = bearer.replace("Bearer ", "persuader_session=");
    assert_eq!(read(&first, "/api/v1/me", &cookie).await.status, StatusCode::UNAUTHORIZED);
}

/// Stands in for GitHub: gives a token for the code `good` and an unconfirmed second address.
async fn fake_github(verified: bool) -> String {
    let token = post(|body: String| async move {
        let good = body.contains("code=good")
            && body.contains("client_secret=github-secret")
            && body.contains("code_verifier=");
        Json(if good { json!({ "access_token": "gh" }) } else { json!({ "error": "bad_verification_code" }) })
    });
    let emails = get(move || async move {
        Json(json!([
            { "email": "other@example.com", "primary": false, "verified": true },
            { "email": "admin@example.com", "primary": true, "verified": verified },
        ]))
    });
    let github = Router::new()
        .route("/login/oauth/access_token", token)
        .route("/api/v3/user", get(|| async { Json(json!({ "id": 7, "login": "octo", "name": null })) }))
        .route("/api/v3/user/emails", emails);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, github).await });
    format!("http://{address}")
}

/// Starts a sign-in and returns its state and cookie.
async fn start(app: &App, path: &str) -> (String, String) {
    let answer = read(app, path, "").await;
    let url = url::Url::parse(answer.location()).unwrap();
    let state = url.query_pairs().find(|(key, _)| key == "state").unwrap().1.into_owned();
    (state, answer.cookies())
}

#[tokio::test]
async fn github_signs_in_and_makes_the_configured_admin_one() {
    let db = ready().await;
    let url = fake_github(true).await;
    let arguments = ["--github-url", &url, "--github-client-id", "id"];
    let (first, second) = (app(&db, &arguments), app(&db, &arguments));
    let (state, cookie) = start(&first, "/auth/login/github?return_to=/users").await;
    let callback = format!("/auth/callback/github?code=good&state={state}");

    // Not in another browser. That leaves the sign-in alone.
    assert_eq!(read(&first, &callback, "").await.location(), "/?login_error=login_expired");
    // On the other server, once.
    let done = read(&second, &callback, &cookie).await;
    assert_eq!(done.location(), "/users");
    assert_eq!(read(&second, &callback, &cookie).await.location(), "/?login_error=login_expired");
    let me = read(&first, "/api/v1/me", &done.cookies()).await.body;
    assert_eq!((&me["role"], &me["state"], &me["name"]), (&json!("admin"), &json!("active"), &json!("octo")));

    let (state, cookie) = start(&first, "/auth/login/github?return_to=//evil.example").await;
    assert_eq!(
        read(&first, &format!("/auth/callback/github?code=bad&state={state}"), &cookie).await.location(),
        "/?login_error=login_failed"
    );
    let (state, cookie) = start(&first, "/auth/login/github?return_to=//evil.example").await;
    assert_eq!(
        read(&first, &format!("/auth/callback/github?code=good&state={state}"), &cookie).await.location(),
        "/"
    );
    assert_eq!(first.store.users().await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_unconfirmed_address_makes_nobody_an_admin() {
    let db = ready().await;
    let url = fake_github(false).await;
    let app = app(&db, &["--github-url", &url, "--github-client-id", "id"]);
    let (state, cookie) = start(&app, "/auth/login/github").await;
    let done = read(&app, &format!("/auth/callback/github?code=good&state={state}"), &cookie).await;
    let me = read(&app, "/api/v1/me", &done.cookies()).await.body;
    assert_eq!((&me["role"], &me["state"], &me["email"]), (&json!("user"), &json!("pending"), &Value::Null));
}

#[tokio::test]
async fn another_account_is_connected_to_the_signed_in_user() {
    let db = ready().await;
    let url = fake_github(true).await;
    let app = app(&db, &["--github-url", &url, "--github-client-id", "id"]);
    let link = async |session: &str| {
        let answer = send(&app, Method::POST, "/api/v1/me/identities/github", session, Value::Null).await;
        let url = url::Url::parse(answer.body["url"].as_str().unwrap()).unwrap();
        let state = url.query_pairs().find(|(key, _)| key == "state").unwrap().1.into_owned();
        (format!("/auth/callback/github?code=good&state={state}"), answer.cookies())
    };
    let (_, ann) = user(&app, "ann", Role::User).await;
    let (_, bob) = user(&app, "bob", Role::User).await;

    let (callback, cookie) = link(&ann).await;
    // Bob has signed in in this browser before the provider came back.
    assert_eq!(
        read(&app, &callback, &format!("{cookie}; {bob}")).await.location(),
        "/?login_error=login_expired"
    );
    let (callback, cookie) = link(&ann).await;
    assert_eq!(read(&app, &callback, &format!("{cookie}; {ann}")).await.location(), "/account");
    let me = read(&app, "/api/v1/me", &ann).await.body;
    assert_eq!(me["identities"][1], json!({ "provider": "github", "login": "octo" }));
    // Connecting gives no rights, whatever the address of the account is.
    assert_eq!(me["role"], "user");

    let (callback, cookie) = link(&bob).await;
    assert_eq!(
        read(&app, &callback, &format!("{cookie}; {bob}")).await.location(),
        "/?login_error=account_taken"
    );
}

/// The whole way through the Keycloak of compose.yaml: `cargo test -- --ignored live_keycloak`.
#[tokio::test]
#[ignore = "needs the Keycloak of compose.yaml"]
async fn live_keycloak_signs_in() {
    let db = ready().await;
    let app = app(&db, &["--keycloak", "true", "--keycloak-client-id", "persuader-server"]);
    let browser = reqwest::Client::builder()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let answer = read(&app, "/auth/login/keycloak", "").await;
    let page = browser.get(answer.location()).send().await.unwrap().text().await.unwrap();
    let action = page.split("action=\"").nth(1).unwrap().split('"').next().unwrap().replace("&amp;", "&");
    let form = [("username", "admin"), ("password", "admin")];
    let back = browser.post(action).form(&form).send().await.unwrap();
    let back = back.headers()[header::LOCATION].to_str().unwrap().to_owned();
    let path = back.strip_prefix("http://localhost:8420").unwrap();
    let done = read(&app, path, &answer.cookies()).await;
    assert_eq!(done.location(), "/");
    let me = read(&app, "/api/v1/me", &done.cookies()).await.body;
    assert_eq!((&me["role"], &me["name"]), (&json!("admin"), &json!("Ada Admin")));
}

/// Stands in for an embedding model: the vector says whether a text is about money, animals or neither.
async fn fake_model() -> String {
    let embeddings = post(|Json(body): Json<Value>| async move {
        let vector = |text: &str| {
            let has = |words: &[&str]| f32::from(words.iter().any(|word| text.to_lowercase().contains(word)));
            json!([has(&["tax", "money"]), has(&["cat", "pet"]), 0.1])
        };
        let texts = body["input"].as_array().unwrap().iter().enumerate();
        let data: Vec<_> = texts
            .map(|(index, text)| json!({ "index": index, "embedding": vector(text.as_str().unwrap()) }))
            .collect();
        Json(json!({ "data": data }))
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let model = Router::new().route("/v1/embeddings", embeddings);
    tokio::spawn(async move { axum::serve(listener, model).await });
    format!("http://{address}/v1")
}

const TOPICS: &str = "/api/v1/knowledge/topics";

async fn new_topic(app: &App, admin: &str, name: &str, everyone: bool) -> String {
    let body = json!({ "name": name, "language": "english", "everyone": everyone });
    let created = send(app, Method::POST, TOPICS, admin, body).await;
    assert_eq!(created.status, StatusCode::CREATED);
    created.body["key"].as_str().unwrap().to_owned()
}

async fn upload(app: &App, credential: &str, topic: &str, name: &str, text: &str) -> Answer {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let body = json!({ "name": name, "content": STANDARD.encode(text) });
    send(app, Method::POST, &format!("{TOPICS}/{topic}/documents"), credential, body).await
}

/// The names of the documents that a search finds.
async fn search(app: &App, credential: &str, topics: Value, query: &str) -> Vec<String> {
    let body = json!({ "topics": topics, "query": query });
    let answer = send(app, Method::POST, "/api/v1/knowledge/search", credential, body).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    let passages = answer.body["passages"].as_array().unwrap();
    passages.iter().map(|passage| passage["document"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn topics_are_searched_separately_and_by_those_who_may() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (ann_id, ann) = user(&app, "ann", Role::User).await;
    let (_, bob) = user(&app, "bob", Role::User).await;

    let refused = send(&app, Method::POST, TOPICS, &ann, json!({ "name": "x", "language": "other" })).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let tax = new_topic(&app, &admin, "Tax rules in Europe", false).await;
    let spend = new_topic(&app, &admin, "Spend categories", true).await;
    assert_eq!((tax.as_str(), spend.as_str()), ("tax-rules-in-europe", "spend-categories"));
    let again = json!({ "name": "tax rules in europe", "language": "other" });
    assert_eq!(send(&app, Method::POST, TOPICS, &admin, again).await.body["error"], "name_taken");

    assert_eq!(
        upload(&app, &admin, &tax, "vat.md", "# VAT\nThe rate is 19 %.").await.status,
        StatusCode::CREATED
    );
    upload(&app, &admin, &spend, "travel.md", "Hotels and trains, rate them.").await;
    let invalid = upload(&app, &admin, &tax, "empty.md", " ").await;
    assert_eq!(invalid.body["issues"][0]["path"], "content");

    // Each topic by itself, or both together; names work like keys.
    assert_eq!(search(&app, &admin, json!([tax]), "rates").await, ["vat.md"]);
    assert_eq!(search(&app, &admin, json!(["Spend categories"]), "rates").await, ["travel.md"]);
    assert_eq!(search(&app, &admin, json!([tax, spend]), "rates").await.len(), 2);

    // Bob sees only what is for everyone and learns nothing about the rest.
    let list = read(&app, "/api/v1/knowledge", &bob).await.body;
    assert_eq!((&list["topics"][0]["key"], list["topics"].as_array().unwrap().len()), (&json!(spend), 1));
    assert_eq!(list["semantic"], false);
    let hidden = json!({ "topics": [spend, tax], "query": "rate" });
    let hidden = send(&app, Method::POST, "/api/v1/knowledge/search", &bob, hidden).await;
    assert_eq!(hidden.body["issues"][0]["path"], "topics");
    let documents = format!("{TOPICS}/{tax}/documents");
    assert_eq!(read(&app, &documents, &bob).await.status, StatusCode::NOT_FOUND);
    assert_eq!(upload(&app, &bob, &spend, "x.md", "x").await.status, StatusCode::FORBIDDEN);

    // Ann may read, then also edit, then neither.
    let member = format!("{TOPICS}/{tax}/members/{ann_id}");
    send(&app, Method::PUT, &member, &admin, json!({ "can_edit": false })).await;
    assert_eq!(search(&app, &ann, json!([tax]), "vat").await, ["vat.md"]);
    assert_eq!(upload(&app, &ann, &tax, "x.md", "x").await.status, StatusCode::FORBIDDEN);
    send(&app, Method::PUT, &member, &admin, json!({ "can_edit": true })).await;
    assert_eq!(read(&app, &format!("{TOPICS}/{tax}/members"), &admin).await.body[0]["can_edit"], true);
    assert_eq!(read(&app, &format!("{TOPICS}/{tax}/members"), &ann).await.status, StatusCode::FORBIDDEN);

    // The same name replaces the document.
    assert_eq!(upload(&app, &ann, &tax, "vat.md", "Reduced: 7 %").await.status, StatusCode::CREATED);
    assert!(search(&app, &ann, json!([tax]), "rate").await.is_empty());
    let found = read(&app, &documents, &ann).await.body;
    assert_eq!((found.as_array().unwrap().len(), &found[0]["bytes"]), (1, &json!(12)));
    let document = format!("{documents}/{}", found[0]["id"].as_str().unwrap());
    let file = read(&app, &document, &ann).await;
    assert_eq!(file.headers[header::CONTENT_DISPOSITION], "attachment; filename*=UTF-8''vat.md");
    // Not through a topic it does not belong to.
    let elsewhere = document.replace(&tax, &spend);
    assert_eq!(read(&app, &elsewhere, &ann).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        send(&app, Method::DELETE, &elsewhere, &admin, Value::Null).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(send(&app, Method::DELETE, &document, &ann, Value::Null).await.status, StatusCode::NO_CONTENT);
    assert!(search(&app, &ann, json!([tax]), "reduced").await.is_empty());
    send(&app, Method::DELETE, &member, &admin, Value::Null).await;
    assert_eq!(read(&app, &documents, &ann).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_teams_of_a_project_read_its_topics() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (lea_id, lea) = user(&app, "lea", Role::User).await;
    let team = create(&app, "/api/v1/teams", &admin, json!({ "name": "Web" })).await;
    let member = format!("/api/v1/teams/{team}/members/{lea_id}");
    send(&app, Method::PUT, &member, &admin, json!({ "role": "lead" })).await;
    let project = create(&app, "/api/v1/projects", &admin, json!({ "name": "A", "teams": [team] })).await;
    let project = format!("/api/v1/projects/{project}");
    let tax = new_topic(&app, &admin, "Tax", false).await;
    let documents = format!("{TOPICS}/{tax}/documents");
    let link = format!("{project}/topics/{tax}");

    // Not even a lead can give a team the knowledge of others.
    assert_eq!(status(&app, Method::PUT, &link, &lea, Value::Null).await, 403);
    assert_eq!(status(&app, Method::GET, &documents, &lea, Value::Null).await, 404);
    assert_eq!(status(&app, Method::PUT, &link, &admin, Value::Null).await, 204);
    assert_eq!(status(&app, Method::PUT, &link, &admin, Value::Null).await, 204);
    assert_eq!(read(&app, &project, &lea).await.body["topics"], json!([{ "key": "tax", "name": "Tax" }]));
    assert_eq!(status(&app, Method::GET, &documents, &lea, Value::Null).await, 200);
    assert_eq!(upload(&app, &lea, &tax, "x.md", "x").await.status, StatusCode::FORBIDDEN);
    assert_eq!(status(&app, Method::DELETE, &link, &admin, Value::Null).await, 204);
    assert_eq!(status(&app, Method::GET, &documents, &lea, Value::Null).await, 404);
}

#[tokio::test]
async fn a_topic_is_saved_over_the_version_it_was_opened_with() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let path = format!("{TOPICS}/{}", new_topic(&app, &admin, "Tax", false).await);
    let change = |version: i64| json!({ "name": "Taxes", "everyone": true, "version": version });
    let saved = send(&app, Method::PUT, &path, &admin, change(1)).await.body;
    assert_eq!(
        (&saved["name"], &saved["key"], &saved["everyone"]),
        (&json!("Taxes"), &json!("tax"), &json!(true))
    );
    assert_eq!(send(&app, Method::PUT, &path, &admin, change(1)).await.body["error"], "outdated");
    assert_eq!(send(&app, Method::DELETE, &path, &admin, Value::Null).await.status, StatusCode::NO_CONTENT);
    assert_eq!(read(&app, &path, &admin).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn servers_share_vectors_and_find_by_meaning() {
    let db = ready().await;
    let url = fake_model().await;
    let (dir, other_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let arguments = |url: &str, dir: &tempfile::TempDir| {
        ["--embedding-url", url, "--embedding-model", "m", "--data-dir", dir.path().to_str().unwrap()]
            .map(str::to_owned)
    };
    let first = arguments(&url, &dir);
    let first = app(&db, &first.each_ref().map(String::as_str));
    // The second one cannot reach the model, so it can only have the vectors from the first.
    let second = arguments("http://127.0.0.1:1/v1", &other_dir);
    let second = app(&db, &second.each_ref().map(String::as_str));

    let (_, admin) = user(&first, "ada", Role::Admin).await;
    let tax = new_topic(&first, &admin, "Tax", true).await;
    let pets = new_topic(&first, &admin, "Pets", true).await;
    upload(&first, &admin, &tax, "vat.md", "A tax on goods").await;
    upload(&first, &admin, &pets, "cats.md", "A cat sleeps").await;
    assert!(second.knowledge.update().await.is_err());
    let state = async |topic: &str| {
        read(&first, &format!("{TOPICS}/{topic}/documents"), &admin).await.body[0].clone()
    };
    assert_eq!(
        (state(&tax).await["failed"].clone(), state(&tax).await["embedded"].clone()),
        (json!(true), json!(false))
    );
    db.execute("UPDATE embeddings SET claimed_until = {now}", vec![]).await.unwrap();

    first.knowledge.update().await.unwrap();
    assert_eq!(state(&tax).await["embedded"], true);
    // No word in common.
    assert_eq!(search(&first, &admin, json!([tax, pets]), "money").await[0], "vat.md");
    assert_eq!(search(&first, &admin, json!([pets]), "money").await, ["cats.md"]);
    second.knowledge.update().await.unwrap();
    let copied = |dir: &tempfile::TempDir| std::fs::read_dir(dir.path().join("knowledge")).unwrap().count();
    assert_eq!((copied(&dir), copied(&other_dir)), (2, 2));
    // Without the model the search still finds words.
    assert!(search(&second, &admin, json!([tax]), "money").await.is_empty());
    assert_eq!(search(&second, &admin, json!([tax]), "goods").await, ["vat.md"]);

    // Deleted documents and topics disappear at once, also from servers that have not noticed yet.
    let document = format!("{TOPICS}/{pets}/documents/{}", state(&pets).await["id"].as_str().unwrap());
    send(&second, Method::DELETE, &document, &admin, Value::Null).await;
    assert!(search(&first, &admin, json!([pets]), "money").await.is_empty());
    send(&second, Method::DELETE, &format!("{TOPICS}/{tax}"), &admin, Value::Null).await;
    first.knowledge.update().await.unwrap();
    assert_eq!(copied(&dir), 1);

    // A damaged database is built again.
    upload(&first, &admin, &pets, "dogs.md", "Another pet").await;
    first.knowledge.update().await.unwrap();
    std::fs::remove_dir_all(dir.path().join("knowledge")).unwrap();
    first.knowledge.update().await.unwrap();
    assert_eq!(search(&first, &admin, json!([pets]), "cat").await, ["dogs.md"]);
}

#[tokio::test]
async fn administrators_see_the_servers_and_updates() {
    let db = ready().await;
    let releases = json!([
        { "tag_name": "99.1.0", "html_url": "https://example.com/99.1.0", "assets": [] },
        { "tag_name": "0.1.0", "html_url": "https://example.com/0.1.0", "assets": [] },
    ]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/releases", listener.local_addr().unwrap());
    let list = Router::new().route("/releases", get(|| async { Json(releases) }));
    tokio::spawn(async move { axum::serve(listener, list).await });

    let app = app(&db, &["--update-url", &url]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (_, eve) = user(&app, "eve", Role::User).await;
    for path in ["/api/v1/system", "/api/v1/system/updates"] {
        assert_eq!(read(&app, path, &eve).await.status, StatusCode::FORBIDDEN);
    }

    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    app.store.report_server(first, "one", "0.6.0").await.unwrap();
    app.store.report_server(second, "two", "0.5.0").await.unwrap();
    app.store.report_server(first, "one", "0.6.0").await.unwrap();
    let system = read(&app, "/api/v1/system", &admin).await.body;
    assert_eq!(system["database"], db.kind().label());
    assert_eq!(system["tables"]["pending"], json!([]));
    let servers: Vec<_> = system["servers"].as_array().unwrap().iter().map(|s| &s["name"]).collect();
    assert_eq!(servers, ["one", "two"]);

    let updates = read(&app, "/api/v1/system/updates", &admin).await.body;
    assert_eq!(updates["available"], json!({ "version": "99.1.0", "url": "https://example.com/99.1.0" }));

    app.store.remove_server(second).await.unwrap();
    db.execute("UPDATE servers SET seen_at = $1", values![chrono::Utc::now() - chrono::Duration::hours(1)])
        .await
        .unwrap();
    app.store.delete_expired().await.unwrap();
    assert!(app.store.servers().await.unwrap().is_empty());
}

/// A new entry; returns its id.
async fn create(app: &App, path: &str, credential: &str, body: Value) -> String {
    let answer = send(app, Method::POST, path, credential, body).await;
    assert_eq!(answer.status, StatusCode::CREATED, "{path}: {}", answer.body);
    answer.body["id"].as_str().unwrap_or_default().to_owned()
}

async fn status(app: &App, method: Method, path: &str, credential: &str, body: Value) -> u16 {
    send(app, method, path, credential, body).await.status.as_u16()
}

#[tokio::test]
async fn teams_decide_who_sees_and_manages_a_project() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (lea_id, lea) = user(&app, "lea", Role::User).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let (_, eve) = user(&app, "eve", Role::User).await;

    // Only administrators create teams, and a lead takes over from there.
    let new = json!({ "name": "Web" });
    assert_eq!(status(&app, Method::POST, "/api/v1/teams", &lea, new.clone()).await, 403);
    assert_eq!(status(&app, Method::GET, "/api/v1/directory", &lea, Value::Null).await, 403);
    let web = create(&app, "/api/v1/teams", &admin, new).await;
    let other = create(&app, "/api/v1/teams", &admin, json!({ "name": "Other" })).await;
    let member = |user: Uuid| format!("/api/v1/teams/{web}/members/{user}");
    assert_eq!(status(&app, Method::PUT, &member(lea_id), &admin, json!({ "role": "lead" })).await, 204);
    assert_eq!(status(&app, Method::PUT, &member(bob_id), &eve, json!({ "role": "lead" })).await, 404);
    assert_eq!(status(&app, Method::PUT, &member(bob_id), &lea, json!({ "role": "member" })).await, 204);
    assert_eq!(status(&app, Method::PUT, &member(bob_id), &bob, json!({ "role": "lead" })).await, 403);
    assert_eq!(status(&app, Method::GET, "/api/v1/directory", &lea, Value::Null).await, 200);
    let waiting = app.store.sign_in(&account("new"), false).await.unwrap().id;
    assert_eq!(status(&app, Method::PUT, &member(waiting), &lea, json!({ "role": "member" })).await, 404);
    let teams = read(&app, "/api/v1/teams", &bob).await.body;
    assert_eq!((teams.as_array().unwrap().len(), &teams[0]["manage"]), (1, &json!(false)));
    assert_eq!(teams[0]["members"][0]["name"], "lea");

    // A lead cannot create a project without the own team.
    let project = |teams: &[&String]| json!({ "name": "Shop", "teams": teams });
    assert_eq!(status(&app, Method::POST, "/api/v1/projects", &bob, project(&[&web])).await, 403);
    assert_eq!(status(&app, Method::POST, "/api/v1/projects", &lea, project(&[&other])).await, 422);
    let shop = create(&app, "/api/v1/projects", &lea, project(&[&web, &other])).await;
    let path = format!("/api/v1/projects/{shop}");
    assert_eq!(status(&app, Method::GET, &path, &eve, Value::Null).await, 404);
    assert_eq!(read(&app, "/api/v1/projects", &eve).await.body, json!([]));
    let seen = read(&app, &path, &bob).await.body;
    assert_eq!((&seen["manage"], seen["teams"].as_array().unwrap().len()), (&json!(false), 2));

    let boards = format!("{path}/boards");
    let new = json!({ "name": "Sprint", "team_id": other });
    assert_eq!(status(&app, Method::POST, &boards, &bob, new.clone()).await, 403);
    let board = format!("/api/v1/boards/{}", create(&app, &boards, &lea, new).await);
    assert_eq!(status(&app, Method::GET, &board, &eve, Value::Null).await, 404);
    assert_eq!(status(&app, Method::DELETE, &board, &bob, Value::Null).await, 403);

    // A team that leaves the project leaves its boards, too.
    let change = |version: i64| json!({ "name": "Shop", "teams": [web], "version": version });
    assert_eq!(status(&app, Method::PUT, &path, &lea, change(1)).await, 204);
    assert_eq!(status(&app, Method::PUT, &path, &lea, change(1)).await, 409);
    assert_eq!(read(&app, &board, &bob).await.body["team_id"], Value::Null);
    let foreign = json!({ "name": "Sprint", "team_id": other, "version": 1 });
    assert_eq!(status(&app, Method::PUT, &board, &lea, foreign).await, 422);

    assert_eq!(status(&app, Method::DELETE, &path, &lea, Value::Null).await, 403);
    assert_eq!(status(&app, Method::DELETE, &format!("/api/v1/teams/{web}"), &admin, Value::Null).await, 204);
    assert_eq!(status(&app, Method::GET, &board, &bob, Value::Null).await, 404);
    assert_eq!(status(&app, Method::DELETE, &path, &admin, Value::Null).await, 204);
    assert_eq!(status(&app, Method::GET, &board, &admin, Value::Null).await, 404);
}

#[tokio::test]
async fn members_work_on_a_board() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let (eve_id, eve) = user(&app, "eve", Role::User).await;
    let team = create(&app, "/api/v1/teams", &admin, json!({ "name": "Web" })).await;
    let member = format!("/api/v1/teams/{team}/members/{bob_id}");
    send(&app, Method::PUT, &member, &admin, json!({ "role": "member" })).await;
    let project = create(&app, "/api/v1/projects", &admin, json!({ "name": "Shop", "teams": [team] })).await;
    let new = json!({ "name": "Sprint", "team_id": team });
    let board = create(&app, &format!("/api/v1/projects/{project}/boards"), &admin, new).await;
    let board = format!("/api/v1/boards/{board}");
    let items = format!("{board}/items");

    let draft = |title: &str| json!({ "kind": "task", "title": title, "lane": "backlog" });
    for title in ["one", "two", "three"] {
        create(&app, &items, &bob, draft(title)).await;
    }
    assert_eq!(status(&app, Method::POST, &items, &bob, draft(" ")).await, 422);
    assert_eq!(status(&app, Method::POST, &items, &eve, draft("four")).await, 404);

    let lanes = async || {
        let items = read(&app, &board, &bob).await.body["items"].take();
        let of = |lane: &str| {
            let items = items.as_array().unwrap().iter().filter(|item| item["lane"] == lane);
            items.map(|item| item["number"].as_i64().unwrap()).collect::<Vec<_>>()
        };
        (of("backlog"), of("ready"))
    };
    let shift = async |number: i32, lane: &str, before: Option<i32>| {
        let to = json!({ "lane": lane, "before": before });
        status(&app, Method::POST, &format!("{items}/{number}/move"), &bob, to).await
    };
    assert_eq!(shift(3, "backlog", Some(1)).await, 204);
    assert_eq!(lanes().await, (vec![3, 1, 2], vec![]));
    assert_eq!(shift(3, "backlog", Some(2)).await, 204);
    assert_eq!(lanes().await, (vec![1, 3, 2], vec![]));
    // An item that is not in the lane is no place.
    assert_eq!((shift(2, "ready", None).await, shift(1, "ready", Some(3)).await), (204, 204));
    assert_eq!(shift(3, "ready", Some(1)).await, 204);
    assert_eq!(lanes().await, (vec![], vec![2, 3, 1]));
    assert_eq!(shift(9, "ready", None).await, 404);

    let first = format!("{items}/1");
    let change = |assignee: Uuid, version: i64| json!({ "kind": "bug", "title": "one", "assignee_id": assignee, "version": version });
    assert_eq!(status(&app, Method::PUT, &first, &bob, change(eve_id, 1)).await, 422);
    assert_eq!(status(&app, Method::PUT, &first, &bob, change(bob_id, 1)).await, 204);
    assert_eq!(status(&app, Method::PUT, &first, &bob, change(bob_id, 1)).await, 409);
    let comments = format!("{first}/comments");
    assert_eq!(status(&app, Method::POST, &comments, &bob, json!({ "text": " " })).await, 400);
    assert_eq!(status(&app, Method::POST, &comments, &eve, json!({ "text": "hi" })).await, 404);
    assert_eq!(status(&app, Method::POST, &comments, &bob, json!({ "text": "hi" })).await, 201);

    // Numbers are not used again.
    assert_eq!(status(&app, Method::DELETE, &format!("{items}/3"), &bob, Value::Null).await, 204);
    assert_eq!(send(&app, Method::POST, &items, &bob, draft("four")).await.body["number"], 4);

    // Whoever leaves the team keeps their work until somebody else takes it.
    send(&app, Method::DELETE, &member, &admin, Value::Null).await;
    assert_eq!(status(&app, Method::GET, &board, &bob, Value::Null).await, 404);
    assert_eq!(status(&app, Method::PUT, &first, &admin, change(bob_id, 2)).await, 204);
    // The work of a deleted user stays.
    app.store.delete_user(bob_id).await.unwrap();
    let left = read(&app, &board, &admin).await.body["items"].take();
    let left = left.as_array().unwrap().iter().find(|item| item["number"] == 1).unwrap();
    assert_eq!((&left["assignee"], &left["comments"]), (&Value::Null, &json!(1)));
    assert_eq!(read(&app, &comments, &admin).await.body[0]["author"], Value::Null);
}

#[tokio::test]
async fn items_created_at_the_same_time_get_their_own_numbers() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let project = create(&app, "/api/v1/projects", &admin, json!({ "name": "Shop", "teams": [] })).await;
    let new = json!({ "name": "Sprint" });
    let board = create(&app, &format!("/api/v1/projects/{project}/boards"), &admin, new).await;
    let items = format!("/api/v1/boards/{board}/items");
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let (app, items, admin) = (app.clone(), items.clone(), admin.clone());
            let draft = json!({ "kind": "task", "title": "x", "lane": "ready" });
            tokio::spawn(async move { send(&app, Method::POST, &items, &admin, draft).await.body })
        })
        .collect();
    let mut numbers = Vec::new();
    for task in tasks {
        numbers.push(task.await.unwrap()["number"].as_i64().unwrap());
    }
    numbers.sort();
    assert_eq!(numbers, (1..=8).collect::<Vec<_>>());
}

const EXTENSIONS: &str = "/api/v1/extensions";

/// The files of an extension `kit` with one command.
fn kit(version: &str, command: &str) -> Value {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let manifest =
        json!({ "name": "kit", "version": version, "mcp_servers": { "db": { "command": "node" } } });
    let file = |path: &str, text: &str| json!({ "path": path, "content": STANDARD.encode(text) });
    json!([file("extension.json", &manifest.to_string()), file(&format!("commands/{command}.md"), "Go.")])
}

#[tokio::test]
async fn extensions_reach_those_they_are_offered_to_as_they_were_uploaded() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "admin", Role::Admin).await;
    let (anna_id, anna) = user(&app, "anna", Role::User).await;
    let names = async |credential: &str| {
        let list = read(&app, EXTENSIONS, credential).await.body;
        list.as_array().unwrap().iter().map(|it| it["name"].clone()).collect::<Vec<_>>()
    };

    let new = json!({ "files": kit("1.0.0", "go") });
    let refused = send(&app, Method::POST, EXTENSIONS, &anna, new.clone()).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let made = send(&app, Method::POST, EXTENSIONS, &admin, new.clone()).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    assert_eq!(made.body["contents"]["commands"], json!(["go"]));
    assert_eq!(made.body["contents"]["mcp_servers"]["db"]["command"], "node");
    assert!(made.body["contents"].get("dir").is_none());
    let taken = send(&app, Method::POST, EXTENSIONS, &admin, new).await;
    assert_eq!((taken.status, &taken.body["error"]), (StatusCode::CONFLICT, &json!("name_taken")));

    // Nobody else sees it before it is offered, also not by its address.
    let (one, files) = (format!("{EXTENSIONS}/kit"), format!("{EXTENSIONS}/kit/files"));
    assert_eq!((names(&anna).await.len(), names(&admin).await), (0, vec![json!("kit")]));
    assert_eq!(read(&app, &files, &anna).await.status, StatusCode::NOT_FOUND);
    let team =
        send(&app, Method::POST, "/api/v1/teams", &admin, json!({ "name": "A", "description": "" })).await;
    let team = team.body["id"].as_str().unwrap().to_owned();
    let offer = |version: i64, everyone: bool, teams: Value| json!({ "version": version, "everyone": everyone, "teams": teams });
    let unknown = send(&app, Method::PUT, &one, &admin, offer(1, false, json!([Uuid::new_v4()]))).await;
    assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);
    let offered = send(&app, Method::PUT, &one, &admin, offer(1, false, json!([team]))).await;
    assert_eq!((offered.status, &offered.body["teams"]), (StatusCode::OK, &json!([team])));
    assert_eq!(names(&anna).await.len(), 0);
    let member = format!("/api/v1/teams/{team}/members/{anna_id}");
    let joined = send(&app, Method::PUT, &member, &admin, json!({ "role": "member" })).await;
    assert!(joined.status.is_success());
    assert_eq!(names(&anna).await, [json!("kit")]);
    assert_eq!(read(&app, EXTENSIONS, &anna).await.body[0]["teams"], json!([]));

    // What arrives has the fingerprint that the tools compute.
    let sent = read(&app, &files, &anna).await.body;
    let arrived: Vec<persuader_package::File> = serde_json::from_value(sent["files"].clone()).unwrap();
    let temp = tempfile::tempdir().unwrap();
    persuader_package::write(&arrived, &temp.path().join("kit")).unwrap();
    let scope = persuader_extensions::Scope::User;
    let installed = persuader_extensions::Extensions::read(&[(temp.path().to_owned(), scope)], None);
    assert_eq!(json!(installed.find("kit").unwrap().fingerprint), sent["fingerprint"]);

    // A new version replaces the files; whoever gets it stays.
    let next = |version: i64| json!({ "version": version, "files": kit("1.1.0", "stay") });
    let outdated = send(&app, Method::PUT, &files, &admin, next(1)).await;
    assert_eq!((outdated.status, &outdated.body["error"]), (StatusCode::CONFLICT, &json!("outdated")));
    let replaced = send(&app, Method::PUT, &files, &admin, next(2)).await;
    assert_eq!((replaced.status, &replaced.body["contents"]["version"]), (StatusCode::OK, &json!("1.1.0")));
    assert_ne!(read(&app, &files, &anna).await.body["fingerprint"], sent["fingerprint"]);
    let everyone = send(&app, Method::PUT, &one, &admin, offer(3, true, json!([]))).await;
    assert_eq!(everyone.status, StatusCode::OK);
    let (_, ben) = user(&app, "ben", Role::User).await;
    assert_eq!(names(&ben).await, [json!("kit")]);

    assert_eq!(send(&app, Method::DELETE, &one, &ben, Value::Null).await.status, StatusCode::FORBIDDEN);
    assert_eq!(send(&app, Method::DELETE, &one, &admin, Value::Null).await.status, StatusCode::NO_CONTENT);
    assert!(names(&admin).await.is_empty());
}

#[tokio::test]
async fn files_that_are_no_extension_are_refused_with_the_reason() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "admin", Role::Admin).await;
    let cases = [
        (json!([]), "extension.json"),
        (json!([{ "path": "extension.json", "content": "e30=" }]), "name"),
        (json!([{ "path": "../extension.json", "content": "e30=" }]), "leads elsewhere"),
    ];
    for (files, reason) in cases {
        let answer = send(&app, Method::POST, EXTENSIONS, &admin, json!({ "files": files })).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY, "{files}");
        let message = answer.body["issues"][0]["message"].as_str().unwrap();
        assert!(message.contains(reason) && !message.contains("/tmp"), "{message}");
    }
}
