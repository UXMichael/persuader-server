//! Whole requests against a database of their own. They need PostgreSQL (`docker compose up -d --wait`) and
//! DATABASE_URL, see `.env.example`.

use crate::{
    App,
    config::Options,
    db::{Db, tests::ready},
    router,
    secret::challenge,
    store::{Account, Role, SessionKind, State, Store},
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
