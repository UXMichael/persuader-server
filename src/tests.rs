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
