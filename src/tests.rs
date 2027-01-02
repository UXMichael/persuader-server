//! Whole requests against a database of their own. They need PostgreSQL (`docker compose up -d --wait`) and
//! DATABASE_URL, see `.env.example`.

use crate::{
    App,
    config::Options,
    db::{Db, tests::ready},
    router, schedules,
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
use persuader_client::{
    DeviceKey, LiveConnections, Server,
    sync::{Choice, Connections},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;
use tower::ServiceExt;
use url::Url;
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
    let bytes = to_bytes(response.into_body(), 8 << 20).await.unwrap();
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

/// The server at an address of its own, as persuader-client reaches it.
async fn served(db: &Db, arguments: &[&str]) -> (App, Url) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = app(db, &[&["--public-url", &url], arguments].concat());
    let (live, store) = (app.live.clone(), app.store.clone());
    tokio::spawn(async move { live.run(&store).await });
    let router = router(app.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (app, Url::parse(&url).unwrap())
}

/// Signs persuader-client in; the user confirms at once.
async fn connect(app: &App, url: &Url, cookie: &str) -> persuader_client::Server {
    persuader_client::login(url, "Workbench", |page| {
        let value = |name: &str| page.query_pairs().find(|(key, _)| key == name).unwrap().1.into_owned();
        let grant = json!({ "name": value("name"), "challenge": value("challenge") });
        let (port, state, app, cookie) = (value("port"), value("state"), app.clone(), cookie.to_owned());
        tokio::spawn(async move {
            let answer = send(&app, Method::POST, "/api/v1/device/grants", &cookie, grant).await;
            let code = answer.body["code"].as_str().unwrap().to_owned();
            reqwest::get(format!("http://127.0.0.1:{port}/callback?code={code}&state={state}")).await.unwrap()
        });
        Ok(())
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn device_keys_are_off_until_somebody_turns_them_on() {
    let db = ready().await;
    let (app, url) = served(&db, &[]).await;
    let (_, ann) = user(&app, "ann", Role::User).await;
    let tool = connect(&app, &url, &ann).await;
    assert!(tool.key.is_none());
    let status =
        async |server| persuader_client::request(server, "GET", "/api/v1/me", None).await.unwrap().status;
    assert_eq!(status(&tool).await, 200);

    // Afterwards the tool has to sign in again, a browser goes on.
    let (strict, strict_url) = served(&db, &["--device-keys", "true"]).await;
    let bearer = format!("Bearer {}", tool.token.clone().unwrap());
    assert_eq!(read(&strict, "/api/v1/me", &bearer).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(read(&strict, "/api/v1/me", &ann).await.status, StatusCode::OK);
    assert_eq!(status(&connect(&strict, &strict_url, &ann).await).await, 200);

    // A tool that knows nothing of keys gets no token.
    let verifier = "v".repeat(43);
    let grant = json!({ "name": "old", "challenge": challenge(&verifier) });
    let code = send(&strict, Method::POST, "/api/v1/device/grants", &ann, grant).await.body["code"].clone();
    let exchange = json!({ "code": code, "verifier": verifier });
    let refused = send(&strict, Method::POST, "/api/v1/device/token", "", exchange).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_stolen_token_is_worth_nothing_without_the_device_key() {
    let db = ready().await;
    let (app, url) = served(&db, &["--device-keys", "true"]).await;
    let (_, ann) = user(&app, "ann", Role::User).await;
    let tool = connect(&app, &url, &ann).await;
    let (token, key) = (tool.token.clone().unwrap(), tool.key.clone().unwrap());
    let request = async |app: &App, scheme: &str, token: &str, proof: Option<String>| {
        let mut request = Request::builder()
            .uri("/api/v1/me?x=1")
            .header(header::AUTHORIZATION, format!("{scheme} {token}"));
        if let Some(proof) = proof {
            request = request.header("dpop", proof);
        }
        call(app, request.body(Body::empty()).unwrap()).await
    };
    let now = chrono::Utc::now().timestamp();
    let (me, other) = (url.join("/api/v1/me").unwrap(), url.join("/api/v1/users").unwrap());
    let proof = |key: &DeviceKey, address, time| Some(key.proof("GET", address, Some(&token), time).unwrap());
    assert_eq!(request(&app, "DPoP", &token, proof(&key, &me, now)).await.status, StatusCode::OK);

    let thief = DeviceKey::new().unwrap();
    let unbound = token.split('.').next().unwrap();
    for (scheme, token, proof) in [
        ("Bearer", token.as_str(), None),
        ("DPoP", &token, None),
        ("DPoP", &token, proof(&thief, &me, now)),
        ("DPoP", &token, proof(&key, &other, now)),
        ("DPoP", &token, Some(key.proof("GET", &me, None, now).unwrap())),
        ("Bearer", unbound, None),
    ] {
        let status = request(&app, scheme, token, proof).await.status;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{scheme} {token}");
    }
    let expired = request(&app, "DPoP", &token, proof(&key, &me, now - 600)).await;
    assert_eq!(expired.body["error"], "proof_expired");
    assert!(expired.headers.contains_key(header::DATE));

    // Turning the option off does not unbind it.
    let (lax, _) = served(&db, &[]).await;
    assert_eq!(request(&lax, "Bearer", &token, None).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn browsers_are_told_to_stay_with_https() {
    let db = ready().await;
    let secure = app(&db, &["--public-url", "https://persuader.example.com"]);
    assert!(read(&secure, "/health", "").await.headers.contains_key(header::STRICT_TRANSPORT_SECURITY));
    let local = app(&db, &[]);
    assert!(!read(&local, "/health", "").await.headers.contains_key(header::STRICT_TRANSPORT_SECURITY));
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

/// Stands in for Entra ID with one tenant, `contoso`, that calls itself by its id. It uses the code as the nonce.
pub async fn fake_entra() -> String {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use p256::ecdsa::{Signature, SigningKey, signature::Signer};
    let part = |bytes: &[u8]| URL_SAFE_NO_PAD.encode(bytes);
    let key = SigningKey::from_slice(&[7; 32]).unwrap();
    let point = key.verifying_key().to_sec1_point(false);
    let keys = json!({ "keys": [{ "kty": "EC", "crv": "P-256", "use": "sig", "kid": "1",
        "x": part(point.x().unwrap()), "y": part(point.y().unwrap()) }] });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let issuer = format!("{address}/tenant-id/v2.0");
    let discovery = json!({
        "issuer": issuer, "jwks_uri": format!("{address}/keys"), "token_endpoint": format!("{address}/token"),
        "authorization_endpoint": format!("{address}/authorize"), "response_types_supported": ["code"],
        "subject_types_supported": ["pairwise"], "id_token_signing_alg_values_supported": ["ES256"],
    });
    let token = post(move |headers: HeaderMap, body: String| async move {
        let form: std::collections::HashMap<_, _> =
            url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
        let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("id:entra-secret"));
        let right = headers.get(header::AUTHORIZATION).is_some_and(|sent| sent == basic.as_str())
            || form.get("client_secret").is_some_and(|secret| secret == "entra-secret");
        if !right {
            return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "invalid_client" })));
        }
        let now = chrono::Utc::now().timestamp();
        let claims = json!({ "iss": issuer, "aud": "id", "iat": now, "exp": now + 60, "sub": "s1",
            "nonce": form.get("code"), "name": "Ada Admin", "email": "admin@example.com",
            "preferred_username": "ada@contoso.example" });
        let head = part(json!({ "alg": "ES256", "kid": "1" }).to_string().as_bytes());
        let signed = format!("{head}.{}", part(claims.to_string().as_bytes()));
        let signature: Signature = key.sign(signed.as_bytes());
        let id_token = format!("{signed}.{}", part(&signature.to_bytes()));
        (StatusCode::OK, Json(json!({ "access_token": "a", "token_type": "Bearer", "id_token": id_token })))
    });
    let page = get(move || async move { Json(discovery) });
    let entra = Router::new()
        .route("/tenant-id/v2.0/.well-known/openid-configuration", page.clone())
        .route("/contoso/v2.0/.well-known/openid-configuration", page)
        .route("/keys", get(move || async move { Json(keys) }))
        .route("/token", token);
    tokio::spawn(async move { axum::serve(listener, entra).await });
    address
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

/// Signs in with Entra ID and returns the cookie of the session.
async fn entra_session(app: &App) -> String {
    let answer = read(app, "/auth/login/entra", "").await;
    let url = Url::parse(answer.location()).unwrap();
    let value = |name: &str| url.query_pairs().find(|(key, _)| key == name).unwrap().1.into_owned();
    let path = format!("/auth/callback/entra?code={}&state={}", value("nonce"), value("state"));
    let done = read(app, &path, &answer.cookies()).await;
    assert_eq!(done.location(), "/");
    done.cookies()
}

#[tokio::test]
async fn entra_signs_in_and_only_the_link_of_the_setup_makes_an_admin() {
    let db = ready().await;
    let url = format!("{}/tenant-id/v2.0", fake_entra().await);
    let mut options =
        Options::for_test(&["--admins", "admin@example.com", "--entra", "true", "--entra-url", &url]);
    options.entra.client_id = "id".into();
    options.entra.client_secret = "entra-secret".into();
    let app = App::new(Store::new(db.clone()), options).unwrap();
    let ada = entra_session(&app).await;
    let me = read(&app, "/api/v1/me", &ada).await.body;
    // The address is shown, but it makes nobody an administrator.
    assert_eq!((&me["email"], &me["state"]), (&json!("admin@example.com"), &json!("pending")));

    let claim = async |token: &str| {
        send(&app, Method::POST, "/api/v1/me/admin", &ada, json!({ "token": token })).await.status
    };
    assert_eq!(claim("wrong").await, StatusCode::BAD_REQUEST);
    let (first, second) =
        (app.store.new_admin_claim().await.unwrap(), app.store.new_admin_claim().await.unwrap());
    assert_eq!(claim(&first).await, StatusCode::BAD_REQUEST);
    assert_eq!(claim(&second).await, StatusCode::NO_CONTENT);
    let me = read(&app, "/api/v1/me", &ada).await.body;
    assert_eq!((&me["role"], &me["state"]), (&json!("admin"), &json!("active")));
    assert_eq!(claim(&second).await, StatusCode::BAD_REQUEST);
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
async fn an_upload_replaces_only_the_document_it_names() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let tax = new_topic(&app, &admin, "Tax", false).await;
    let put = async |replaces: &str| {
        let path = format!("{TOPICS}/{tax}/documents?replaces={replaces}");
        send(&app, Method::POST, &path, &admin, json!({ "name": "vat.md", "content": "eA==" })).await
    };
    let first = put("none").await.body["id"].as_str().unwrap().to_owned();
    assert_eq!(put("none").await.body["error"], "outdated");
    let second = put(&first).await.body["id"].as_str().unwrap().to_owned();
    assert_eq!(put(&first).await.body["error"], "outdated");
    assert_eq!(put("x").await.body["issues"][0]["path"], "replaces");
    // A refused upload leaves everything as it is.
    let documents = read(&app, &format!("{TOPICS}/{tax}/documents"), &admin).await.body;
    assert_eq!((documents.as_array().unwrap().len(), &documents[0]["id"]), (1, &json!(second)));
}

/// A tool of a user with a documents directory.
struct Tool {
    server: Server,
    dir: tempfile::TempDir,
    connections: Connections,
}

impl Tool {
    async fn new(app: &App, url: &Url, cookie: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let connections = Connections::new(&dir.path().join("docs"), &dir.path().join("state"));
        Self { server: connect(app, url, cookie).await, dir, connections }
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join("docs/tax").join(name)
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::create_dir_all(self.path(name).parent().unwrap()).unwrap();
        std::fs::write(self.path(name), text).unwrap();
    }

    fn text(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.path(name)).ok()
    }

    async fn sync(&self, choices: &[(&str, Choice)]) -> Value {
        let choices = choices.iter().map(|(name, choice)| ((*name).to_owned(), *choice)).collect();
        json!(self.connections.sync(&self.server, "tax", &choices).await.unwrap())
    }
}

#[tokio::test]
async fn an_area_of_a_tool_follows_its_topic() {
    let db = ready().await;
    let (app, url) = served(&db, &[]).await;
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (_, bob) = user(&app, "bob", Role::User).await;
    let tax = new_topic(&app, &admin, "Tax", true).await;
    upload(&app, &admin, &tax, "eu/vat.md", "19 %").await;
    upload(&app, &admin, &tax, "same.md", "same").await;
    for name in ["../evil.md", ".hidden.md", "a\\b.md"] {
        assert_eq!(upload(&app, &admin, &tax, name, "x").await.status, StatusCode::CREATED);
    }

    // What is there already is adopted when it is equal, otherwise only the user can upload it.
    let ada = Tool::new(&app, &url, &admin).await;
    ada.write("own.md", "own");
    ada.write("same.md", "same");
    ada.write(".private.md", "secret");
    assert!(ada.connections.connect(&ada.server, "nothing", "tax").await.is_err());
    assert_eq!(ada.connections.connect(&ada.server, &tax, "TAX").await.unwrap(), "tax");
    assert!(ada.connections.connect(&ada.server, &tax, "Tax").await.is_err());
    let report = ada.sync(&[]).await;
    assert_eq!((&report["downloaded"], &report["uploaded"]), (&json!(1), &json!(0)));
    assert_eq!(report["pending"], json!([{ "name": "own.md", "change": "added" }]));
    assert_eq!(report["failed"].as_array().unwrap().len(), 3, "{report}");
    assert_eq!(ada.text("eu/vat.md").unwrap(), "19 %");
    assert!(!ada.dir.path().join("docs/evil.md").exists());

    let report = ada.sync(&[("own.md", Choice::Upload)]).await;
    assert_eq!((&report["uploaded"], &report["pending"]), (&json!(1), &json!([])));

    // Bob gets everything, but may change nothing on the server.
    let reader = Tool::new(&app, &url, &bob).await;
    reader.connections.connect(&reader.server, &tax, "tax").await.unwrap();
    let report = reader.sync(&[]).await;
    assert_eq!((&report["downloaded"], &report["can_edit"]), (&json!(3), &json!(false)));
    reader.write("own.md", "of bob");
    let report = reader.sync(&[("own.md", Choice::Upload)]).await;
    assert_eq!((&report["uploaded"], &report["failed"][3]["name"]), (&json!(0), &json!("own.md")));
    reader.sync(&[("own.md", Choice::Theirs)]).await;
    assert_eq!(reader.text("own.md").unwrap(), "own");

    // Changes and deletions of Ada arrive by themselves once she has uploaded them.
    ada.write("own.md", "newer");
    std::fs::remove_file(ada.path("eu/vat.md")).unwrap();
    let report = ada.sync(&[]).await;
    let pending =
        json!([{ "name": "eu/vat.md", "change": "deleted" }, { "name": "own.md", "change": "changed" }]);
    assert_eq!(report["pending"], pending);
    ada.sync(&[("own.md", Choice::Upload), ("eu/vat.md", Choice::Upload)]).await;
    let report = reader.sync(&[]).await;
    assert_eq!((&report["downloaded"], &report["removed"]), (&json!(1), &json!(1)));
    assert_eq!((reader.text("own.md").unwrap().as_str(), reader.path("eu").exists()), ("newer", false));

    // A project that is cloned anew loads the documents again.
    std::fs::remove_dir_all(reader.path("")).unwrap();
    assert_eq!(reader.sync(&[]).await["downloaded"], 2);

    // Without the topic nothing is deleted.
    let gone = format!("{TOPICS}/{tax}");
    assert_eq!(send(&app, Method::DELETE, &gone, &admin, Value::Null).await.status, StatusCode::NO_CONTENT);
    new_topic(&app, &admin, "Tax", true).await;
    let error = reader.connections.sync(&reader.server, "tax", &Default::default()).await.unwrap_err();
    assert!(error.to_string().contains("is gone"), "{error}");
    assert_eq!(reader.text("own.md").unwrap(), "newer");
    reader.connections.disconnect("tax").unwrap();
    assert_eq!(reader.connections.list().unwrap(), []);
    assert_eq!(reader.text("own.md").unwrap(), "newer");
}

#[tokio::test]
async fn what_both_sides_changed_is_for_the_user_to_settle() {
    let db = ready().await;
    let (app, url) = served(&db, &[]).await;
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let tax = new_topic(&app, &admin, "Tax", true).await;
    for name in ["a.md", "b.md", "c.md", "d.md"] {
        upload(&app, &admin, &tax, name, "first").await;
    }
    let ada = Tool::new(&app, &url, &admin).await;
    ada.connections.connect(&ada.server, &tax, "tax").await.unwrap();
    ada.sync(&[]).await;
    for name in ["a.md", "b.md", "c.md"] {
        ada.write(name, "local");
        upload(&app, &admin, &tax, name, "there").await;
    }
    ada.write("d.md", "local");
    let documents = format!("{TOPICS}/{tax}/documents");
    let id = async |name: &str| {
        let list = read(&app, &documents, &admin).await.body;
        let document = list.as_array().unwrap().iter().find(|document| document["name"] == name).cloned();
        document.map(|document| document["id"].as_str().unwrap().to_owned())
    };
    let gone = format!("{documents}/{}", id("d.md").await.unwrap());
    send(&app, Method::DELETE, &gone, &admin, Value::Null).await;

    // The user chose to upload what they saw as a change, not to replace what others wrote since.
    let report = ada.sync(&[("a.md", Choice::Upload)]).await;
    let conflicts: Vec<_> =
        report["conflicts"].as_array().unwrap().iter().map(|it| (&it["name"], &it["deleted"])).collect();
    assert_eq!(json!(conflicts), json!([["a.md", false], ["b.md", false], ["c.md", false], ["d.md", true]]));
    assert_eq!(ada.text("a.md").unwrap(), "local");

    let before = id("a.md").await;
    let report =
        ada.sync(&[("a.md", Choice::Mine), ("b.md", Choice::Theirs), ("d.md", Choice::Theirs)]).await;
    assert_eq!(report["conflicts"], json!([{ "name": "c.md", "deleted": false }]));
    assert_ne!(id("a.md").await, before);
    assert_eq!((ada.text("b.md").unwrap().as_str(), ada.text("d.md")), ("there", None));

    // Both did the same.
    ada.write("c.md", "there");
    let report = ada.sync(&[]).await;
    assert_eq!((&report["conflicts"], &report["pending"]), (&json!([]), &json!([])));
}

/// As they see the project itself.
#[tokio::test]
async fn roles_in_a_project_and_above_it_read_its_topics() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (eve_id, eve) = user(&app, "eve", Role::User).await;
    let unit = async |kind: &str, name: &str, parent: Value| {
        create(&app, "/api/v1/units", &admin, json!({ "kind": kind, "name": name, "parent_id": parent }))
            .await
    };
    let portfolio = unit("portfolio", "Sales", Value::Null).await;
    let programme = unit("programme", "Trade", json!(portfolio)).await;
    let other = unit("programme", "Other", json!(portfolio)).await;
    let project = json!({ "name": "Shop", "teams": [], "parent_id": programme });
    let project = create(&app, "/api/v1/projects", &admin, project).await;
    let alone = create(&app, "/api/v1/projects", &admin, json!({ "name": "Alone", "teams": [] })).await;
    let direct = json!({ "name": "Direct", "teams": [], "parent_id": portfolio });
    let direct = create(&app, "/api/v1/projects", &admin, direct).await;
    for (project, name) in [(&project, "Tax"), (&alone, "Pets"), (&direct, "Law")] {
        let topic = new_topic(&app, &admin, name, false).await;
        let link = format!("/api/v1/projects/{project}/topics/{topic}");
        assert_eq!(status(&app, Method::PUT, &link, &admin, Value::Null).await, 204);
    }

    let organisation = Uuid::nil().to_string();
    let cases = [
        (&project, "pm", json!(["tax"])),
        (&alone, "pm", json!(["pets"])),
        (&programme, "pgm", json!(["tax"])),
        (&other, "pgm", json!([])),
        (&portfolio, "pfm", json!(["law", "tax"])),
        (&organisation, "pfdg", json!(["law", "pets", "tax"])),
    ];
    for (unit, role, expected) in cases {
        let path = format!("/api/v1/units/{unit}/roles/{role}/{eve_id}");
        assert_eq!(status(&app, Method::PUT, &path, &admin, Value::Null).await, 204, "{role}");
        let topics = read(&app, "/api/v1/knowledge", &eve).await.body["topics"].clone();
        let keys: Vec<_> = topics.as_array().unwrap().iter().map(|topic| &topic["key"]).collect();
        assert_eq!(json!(keys), expected, "{role}");
        assert!(topics.as_array().unwrap().iter().all(|topic| topic["can_edit"] == false));
        let seen = read(&app, "/api/v1/projects", &eve).await.body;
        assert_eq!(seen.as_array().unwrap().len(), keys.len(), "{role}");
        assert_eq!(status(&app, Method::DELETE, &path, &admin, Value::Null).await, 204);
    }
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
async fn work_items_lead_to_the_milestones_of_their_project() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let (_, eve) = user(&app, "eve", Role::User).await;
    let project = team_project(&app, &admin, &[bob_id]).await;
    let other = create(&app, "/api/v1/projects", &admin, json!({ "name": "Other", "teams": [] })).await;
    let other =
        create(&app, &format!("/api/v1/projects/{other}/milestones"), &admin, json!({ "name": "x" })).await;
    let board = create(&app, &format!("{project}/boards"), &admin, json!({ "name": "Sprint" })).await;
    let (board, all) = (format!("/api/v1/boards/{board}"), format!("{project}/milestones"));

    let draft = |name: &str, due: Value| json!({ "name": name, "description": "", "due": due });
    assert_eq!(status(&app, Method::POST, &all, &eve, draft("Beta", Value::Null)).await, 404);
    let open = create(&app, &all, &bob, draft("Some day", Value::Null)).await;
    let release = create(&app, &all, &bob, draft("Release", json!("2027-06-01"))).await;
    let beta = create(&app, &all, &bob, draft("Beta", json!("2027-03-31"))).await;
    assert_eq!(status(&app, Method::POST, &all, &bob, draft("Beta", Value::Null)).await, 409);
    assert_eq!(status(&app, Method::POST, &all, &bob, draft(" ", Value::Null)).await, 422);
    assert!(
        send(&app, Method::POST, &all, &bob, draft("Never", json!("2027-02-30")))
            .await
            .status
            .is_client_error()
    );

    let items = format!("{board}/items");
    let item = |milestone: &str| json!({ "kind": "task", "title": "one", "lane": "ready", "milestone_id": milestone });
    assert_eq!(status(&app, Method::POST, &items, &bob, item(&other)).await, 422);
    assert_eq!(status(&app, Method::POST, &items, &bob, item(&beta)).await, 201);
    assert_eq!(status(&app, Method::POST, &items, &bob, item(&beta)).await, 201);
    let to = json!({ "lane": "done", "before": null });
    assert_eq!(status(&app, Method::POST, &format!("{items}/2/move"), &bob, to).await, 204);
    let seen = read(&app, &project, &bob).await.body;
    let names = |list: &Value| {
        let list = list.as_array().unwrap().iter();
        list.map(|it| it["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(names(&seen["milestones"]), ["Beta", "Release", "Some day"]);
    let first = &seen["milestones"][0];
    assert_eq!((&first["due"], &first["open"], &first["done"]), (&json!("2027-03-31"), &json!(1), &json!(1)));

    // A client that knows no milestones changes none.
    let first = format!("{items}/1");
    let of_first = async || {
        let seen = read(&app, &board, &bob).await.body;
        let items = seen["items"].as_array().unwrap().clone();
        items.into_iter().find(|item| item["number"] == 1).unwrap()["milestone_id"].clone()
    };
    let old = json!({ "kind": "task", "title": "One", "version": 1 });
    assert_eq!(status(&app, Method::PUT, &first, &bob, old).await, 204);
    assert_eq!(of_first().await, json!(beta));
    let change = |milestone: Value, version: i64| json!({ "kind": "task", "title": "One", "version": version, "milestone_id": milestone });
    assert_eq!(status(&app, Method::PUT, &first, &bob, change(Value::Null, 2)).await, 204);
    assert_eq!(of_first().await, Value::Null);
    assert_eq!(status(&app, Method::PUT, &first, &bob, change(json!(release), 3)).await, 204);

    // Reached, and open again.
    let revision = read(&app, &board, &bob).await.body["revision"].as_i64().unwrap();
    let path = format!("/api/v1/milestones/{release}");
    let reach =
        |reached: bool, version: i64| json!({ "name": "Release 1", "reached": reached, "version": version });
    assert_eq!(status(&app, Method::PUT, &path, &eve, reach(true, 1)).await, 404);
    assert_eq!(status(&app, Method::PUT, &path, &bob, reach(true, 1)).await, 204);
    assert_eq!(status(&app, Method::PUT, &path, &bob, reach(true, 1)).await, 409);
    let at = async || {
        let seen = read(&app, &board, &bob).await.body;
        let found =
            seen["milestones"].as_array().unwrap().iter().find(|it| it["id"] == json!(release)).cloned();
        (seen["revision"].as_i64().unwrap(), found)
    };
    let (next, found) = at().await;
    let reached = found.unwrap()["reached_at"].clone();
    assert!(next > revision && reached.is_string());
    assert_eq!(status(&app, Method::PUT, &path, &bob, reach(true, 2)).await, 204);
    assert_eq!(at().await.1.unwrap()["reached_at"], reached);
    assert_eq!(status(&app, Method::PUT, &path, &bob, reach(false, 3)).await, 204);
    assert_eq!(at().await.1.unwrap()["reached_at"], Value::Null);

    // The work stays when its milestone goes.
    assert_eq!(status(&app, Method::DELETE, &path, &eve, Value::Null).await, 404);
    assert_eq!(status(&app, Method::DELETE, &path, &bob, Value::Null).await, 204);
    assert_eq!((of_first().await, at().await.1), (Value::Null, None));
    assert_eq!(
        status(&app, Method::DELETE, &format!("/api/v1/milestones/{open}"), &bob, Value::Null).await,
        204
    );
    assert_eq!(status(&app, Method::DELETE, &project, &admin, Value::Null).await, 204);
    assert_eq!(
        status(&app, Method::DELETE, &format!("/api/v1/milestones/{beta}"), &admin, Value::Null).await,
        404
    );
}

#[tokio::test]
async fn work_items_have_a_priority_and_can_go_to_an_agent() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let (_, eve) = user(&app, "eve", Role::User).await;
    let project = team_project(&app, &admin, &[bob_id]).await;
    let board = create(&app, &format!("{project}/boards"), &admin, json!({ "name": "Sprint" })).await;
    let board = format!("/api/v1/boards/{board}");
    let (items, first) = (format!("{board}/items"), format!("{board}/items/1"));
    let new = |more: Value| {
        let mut item = json!({ "kind": "task", "title": "One", "lane": "ready" });
        item.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        item
    };
    let wrong = new(json!({ "priority": "urgent" }));
    assert_eq!(status(&app, Method::POST, &items, &bob, wrong).await, 422);
    let wrong = new(json!({ "agent": "x".repeat(41) }));
    assert_eq!(status(&app, Method::POST, &items, &bob, wrong).await, 422);
    let claude = new(json!({ "priority": "must", "agent": " Claude " }));
    assert_eq!(status(&app, Method::POST, &items, &bob, claude).await, 201);
    let seen = async || {
        let item = read(&app, &board, &bob).await.body["items"][0].take();
        (item["priority"].clone(), item["agent"].clone(), item["assignee_id"].clone())
    };
    assert_eq!(seen().await, (json!("must"), json!("Claude"), Value::Null));

    let robot = new(json!({ "agent": "Robot" }));
    assert_eq!(status(&app, Method::POST, &items, &bob, robot).await, 201);
    assert_eq!(read(&app, &board, &bob).await.body["agents"], json!(["Claude", "Robot"]));

    let work = "/api/v1/work?agent=claude";
    let found = read(&app, work, &bob).await.body;
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(
        (&found[0]["project"]["name"], &found[0]["board"]["name"]),
        (&json!("Shop"), &json!("Sprint"))
    );
    assert_eq!((&found[0]["number"], &found[0]["title"]), (&json!(1), &json!("One")));
    assert_eq!(read(&app, work, &eve).await.body, json!([]));

    // A client that knows neither changes neither, until it gives the item to somebody.
    let change = |version: i64, assignee: Value| json!({ "kind": "bug", "title": "One", "version": version, "assignee_id": assignee });
    assert_eq!(status(&app, Method::PUT, &first, &bob, change(1, Value::Null)).await, 204);
    assert_eq!(seen().await, (json!("must"), json!("Claude"), Value::Null));
    assert_eq!(status(&app, Method::PUT, &first, &bob, change(2, json!(bob_id))).await, 204);
    assert_eq!(seen().await, (json!("must"), Value::Null, json!(bob_id)));
    let mut back = change(3, Value::Null);
    back["agent"] = json!("Claude");
    back["priority"] = Value::Null;
    assert_eq!(status(&app, Method::PUT, &first, &bob, back).await, 204);
    assert_eq!(seen().await, (Value::Null, json!("Claude"), Value::Null));

    let done = json!({ "lane": "done", "before": null });
    assert_eq!(status(&app, Method::POST, &format!("{first}/move"), &bob, done).await, 204);
    assert_eq!(read(&app, work, &bob).await.body, json!([]));
}

#[tokio::test]
async fn work_items_have_attachments() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let (_, eve) = user(&app, "eve", Role::User).await;
    let project = team_project(&app, &admin, &[bob_id]).await;
    let board = create(&app, &format!("{project}/boards"), &admin, json!({ "name": "Sprint" })).await;
    let board = format!("/api/v1/boards/{board}");
    let item = json!({ "kind": "task", "title": "One", "lane": "ready" });
    for _ in 0..2 {
        assert_eq!(status(&app, Method::POST, &format!("{board}/items"), &bob, item.clone()).await, 201);
    }
    let files = format!("{board}/items/1/attachments");
    let file = |name: &str, content: &[u8]| json!({ "name": name, "content": STANDARD.encode(content) });
    let long = "Zeile\n".repeat(2_000) + "Ende";
    let notes = create(&app, &files, &bob, file("notes.md", long.as_bytes())).await;
    // More than Oracle takes without a stream, and no text.
    let bytes: Vec<u8> = (0..3_000_000_u32).map(|n| (n % 251) as u8).collect();
    let image = create(&app, &files, &bob, file("image.bin", &bytes)).await;
    assert_eq!(status(&app, Method::POST, &files, &bob, file("notes.md", b"x")).await, 409);
    for wrong in
        [file("a/b", b"x"), file(" ", b"x"), file("empty", b""), json!({ "name": "a", "content": "?" })]
    {
        assert_eq!(status(&app, Method::POST, &files, &bob, wrong).await, 422);
    }
    let missing = format!("{board}/items/9/attachments");
    assert_eq!(status(&app, Method::POST, &missing, &bob, file("a", b"x")).await, 404);

    let list = read(&app, &files, &bob).await.body;
    assert_eq!((&list[0]["name"], &list[0]["bytes"]), (&json!("notes.md"), &json!(long.len())));
    assert_eq!((&list[1]["name"], &list[1]["author"]), (&json!("image.bin"), &json!("bob")));
    let seen = read(&app, &board, &bob).await.body;
    assert_eq!(seen["items"][0]["attachments"], json!(2));
    let whole = read(&app, &format!("{files}/{image}"), &bob).await.body;
    assert_eq!(STANDARD.decode(whole["content"].as_str().unwrap()).unwrap(), bytes);

    let text = format!("{files}/{notes}/text");
    let part = read(&app, &text, &bob).await.body;
    assert_eq!((&part["total"], &part["next"]), (&json!(12_004), &json!(8_000)));
    assert_eq!(read(&app, &format!("{text}?from=12000"), &bob).await.body["text"], json!("Ende"));
    let found = read(&app, &format!("{text}?find=ende"), &bob).await.body;
    assert_eq!(found["places"].as_array().unwrap().len(), 1);
    assert_eq!(read(&app, &format!("{files}/{image}/text"), &bob).await.status, 422);

    // Others learn nothing, and a file is only found at its own item.
    for path in [&files, &text, &format!("{files}/{notes}")] {
        assert_eq!(read(&app, path, &eve).await.status, 404);
    }
    assert_eq!(read(&app, &format!("{board}/items/2/attachments/{notes}"), &bob).await.status, 404);
    assert_eq!(status(&app, Method::DELETE, &format!("{files}/{notes}"), &eve, Value::Null).await, 404);
    assert_eq!(status(&app, Method::DELETE, &format!("{files}/{image}"), &bob, Value::Null).await, 204);

    app.store.delete_user(bob_id).await.unwrap();
    assert_eq!(read(&app, &files, &admin).await.body[0]["author"], Value::Null);
    assert_eq!(status(&app, Method::DELETE, &format!("{board}/items/1"), &admin, Value::Null).await, 204);
    assert_eq!(read(&app, &format!("{files}/{notes}"), &admin).await.status, 404);
}

#[tokio::test]
async fn work_items_wait_for_others_of_their_project() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let project = team_project(&app, &admin, &[bob_id]).await;
    let sprint = create(&app, &format!("{project}/boards"), &admin, json!({ "name": "Sprint" })).await;
    let later = create(&app, &format!("{project}/boards"), &admin, json!({ "name": "Later" })).await;
    let foreign = create(&app, "/api/v1/projects", &admin, json!({ "name": "Other", "teams": [] })).await;
    let foreign =
        create(&app, &format!("/api/v1/projects/{foreign}/boards"), &admin, json!({ "name": "x" })).await;
    let items = |board: &str| format!("/api/v1/boards/{board}/items");
    let new = |title: &str, lane: &str| json!({ "kind": "task", "title": title, "lane": lane });
    for (board, title, lane) in [
        (&sprint, "one", "ready"),
        (&sprint, "two", "backlog"),
        (&sprint, "busy", "in_progress"),
        (&later, "three", "backlog"),
        (&foreign, "secret", "backlog"),
    ] {
        assert_eq!(status(&app, Method::POST, &items(board), &admin, new(title, lane)).await, 201);
    }
    let seen = async |board: &str| read(&app, &format!("/api/v1/boards/{board}"), &bob).await.body;
    let titles = |list: &Value| {
        let list = list.as_array().unwrap().iter();
        list.map(|it| it["title"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    // What nobody has begun, on all boards of the project.
    assert_eq!(titles(&seen(&sprint).await["candidates"]), ["three", "one", "two"]);

    let at = |board: &str, number: i64| json!({ "board_id": board, "number": number });
    let change = |title: &str, version: i64, links: Value| {
        let mut change = json!({ "kind": "task", "title": title, "version": version });
        change.as_object_mut().unwrap().extend(links.as_object().unwrap().clone());
        change
    };
    let put = async |board: &str, number: i64, change: Value| {
        status(&app, Method::PUT, &format!("{}/{number}", items(board)), &bob, change).await
    };
    let of = async |board: &str, number: i64| {
        let items = seen(board).await["items"].take();
        let found = items.as_array().unwrap().iter().find(|item| item["number"] == number).unwrap().clone();
        (titles(&found["predecessors"]), titles(&found["successors"]))
    };
    let revision = async |board: &str| seen(board).await["revision"].as_i64().unwrap();
    let before = revision(&later).await;
    let links = json!({ "predecessors": [at(&later, 1), at(&later, 1)], "successors": [at(&sprint, 2)] });
    assert_eq!(put(&sprint, 1, change("one", 1, links)).await, 204);
    assert_eq!(of(&sprint, 1).await, (vec!["three".to_owned()], vec!["two".to_owned()]));
    assert_eq!(of(&later, 1).await, (vec![], vec!["one".to_owned()]));
    // The other board shows it, too, and hears when what it waits for moves on.
    assert!(revision(&later).await > before);
    let before = revision(&sprint).await;
    let done = json!({ "lane": "done", "before": null });
    assert_eq!(status(&app, Method::POST, &format!("{}/1/move", items(&later)), &bob, done).await, 204);
    assert!(revision(&sprint).await > before);

    // Not itself, nothing of another project, and no circle.
    for wrong in [at(&sprint, 1), at(&sprint, 2), at(&sprint, 9), at(&foreign, 1)] {
        let wrong = change("one", 2, json!({ "predecessors": [wrong] }));
        assert_eq!(put(&sprint, 1, wrong).await, 422);
    }
    assert_eq!(put(&later, 1, change("three", 1, json!({ "predecessors": [at(&sprint, 2)] }))).await, 422);
    let mut between = new("between", "backlog");
    between["predecessors"] = json!([at(&sprint, 2)]);
    between["successors"] = json!([at(&later, 1)]);
    assert_eq!(status(&app, Method::POST, &items(&sprint), &bob, between.clone()).await, 422);
    between["successors"] = json!([]);
    assert_eq!(status(&app, Method::POST, &items(&sprint), &bob, between).await, 201);
    assert_eq!(of(&sprint, 4).await.0, ["two"]);

    // A client that knows no links changes none, and an agent learns what its work waits for.
    let agent = change("One", 2, json!({ "agent": "Claude" }));
    assert_eq!(put(&sprint, 1, agent).await, 204);
    assert_eq!(of(&sprint, 1).await, (vec!["three".to_owned()], vec!["two".to_owned()]));
    let work = read(&app, "/api/v1/work?agent=Claude", &bob).await.body;
    assert_eq!((&work[0]["predecessors"][0]["lane"], work.as_array().unwrap().len()), (&json!("done"), 1));

    // Links go with either item, and with the board.
    assert_eq!(status(&app, Method::DELETE, &format!("{}/2", items(&sprint)), &bob, Value::Null).await, 204);
    assert_eq!((of(&sprint, 1).await.1, of(&sprint, 4).await.0), (vec![], vec![]));
    let board = format!("/api/v1/boards/{later}");
    assert_eq!(status(&app, Method::DELETE, &board, &admin, Value::Null).await, 204);
    assert_eq!(of(&sprint, 1).await, (vec![], vec![]));
}

#[tokio::test]
async fn work_items_move_to_other_boards_with_all_they_have() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let (_, eve) = user(&app, "eve", Role::User).await;
    let project = team_project(&app, &admin, &[bob_id]).await;
    let other = create(&app, "/api/v1/projects", &admin, json!({ "name": "Other", "teams": [] })).await;
    let other = format!("/api/v1/projects/{other}");
    let sprint = create(&app, &format!("{project}/boards"), &admin, json!({ "name": "Sprint" })).await;
    let later = create(&app, &format!("{project}/boards"), &admin, json!({ "name": "Later" })).await;
    let foreign = create(&app, &format!("{other}/boards"), &admin, json!({ "name": "Foreign" })).await;
    let beta = create(&app, &format!("{project}/milestones"), &bob, json!({ "name": "Beta" })).await;
    let items = |board: &str| format!("/api/v1/boards/{board}/items");
    let mut new = json!({ "kind": "bug", "title": "one", "lane": "ready", "priority": "must",
                          "assignee_id": bob_id, "milestone_id": beta });
    assert_eq!(status(&app, Method::POST, &items(&sprint), &bob, new.clone()).await, 201);
    for (key, title) in [("predecessors", "after"), ("successors", "before")] {
        new["title"] = json!(title);
        new[key] = json!([{ "board_id": sprint, "number": 1 }]);
        assert_eq!(status(&app, Method::POST, &items(&sprint), &bob, new.clone()).await, 201);
        new.as_object_mut().unwrap().remove(key);
    }
    new["title"] = json!("first");
    assert_eq!(status(&app, Method::POST, &items(&later), &bob, new).await, 201);
    let first = format!("{}/1", items(&sprint));
    let comment = json!({ "text": "hi" });
    assert_eq!(status(&app, Method::POST, &format!("{first}/comments"), &bob, comment).await, 201);
    let file = json!({ "name": "a.txt", "content": STANDARD.encode("x") });
    create(&app, &format!("{first}/attachments"), &bob, file).await;

    let transfer = async |item: &str, to: &str, who: &str| {
        send(&app, Method::POST, &format!("{item}/transfer"), who, json!({ "board_id": to })).await
    };
    assert_eq!(transfer(&first, &later, &eve).await.status, 404);
    assert_eq!(transfer(&first, &foreign, &bob).await.status, 404);
    assert_eq!(transfer(&first, &sprint, &bob).await.status, 400);
    assert_eq!(transfer(&format!("{}/9", items(&sprint)), &later, &bob).await.status, 404);

    let seen = async |board: &str, number: i64| {
        let items = read(&app, &format!("/api/v1/boards/{board}"), &admin).await.body["items"].take();
        items.as_array().unwrap().iter().find(|item| item["number"] == number).cloned()
    };
    let before = seen(&sprint, 1).await.unwrap();
    assert_eq!(transfer(&first, &later, &bob).await.body["number"], 2);
    assert_eq!(seen(&sprint, 1).await, None);
    let mut after = seen(&later, 2).await.unwrap();
    assert_eq!(
        (&after["predecessors"][0]["title"], &after["successors"][0]["title"]),
        (&json!("before"), &json!("after"))
    );
    assert_eq!(seen(&sprint, 2).await.unwrap()["predecessors"][0]["board"], "Later");
    after["number"] = json!(1);
    after["updated_at"] = before["updated_at"].clone();
    assert_eq!(after, before);
    let moved = format!("{}/2", items(&later));
    assert_eq!(read(&app, &format!("{moved}/comments"), &bob).await.body[0]["text"], "hi");
    assert_eq!(read(&app, &format!("{moved}/attachments"), &bob).await.body[0]["name"], "a.txt");

    // Another project has neither its milestone nor its people, and learns nothing of the other items.
    assert_eq!(transfer(&moved, &foreign, &admin).await.body["number"], 1);
    let last = seen(&foreign, 1).await.unwrap();
    assert_eq!((&last["assignee_id"], &last["milestone_id"]), (&Value::Null, &Value::Null));
    assert_eq!((&last["predecessors"], &last["successors"]), (&json!([]), &json!([])));
    assert_eq!(
        (&last["comments"], &last["attachments"], &last["priority"]),
        (&json!(1), &json!(1), &json!("must"))
    );
    assert_eq!(seen(&sprint, 2).await.unwrap()["predecessors"], json!([]));
    assert_eq!(seen(&sprint, 3).await.unwrap()["successors"], json!([]));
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

/// A live connection of a tool, and what it hears except for `alive`.
fn hear(server: Server) -> (Arc<LiveConnections>, mpsc::UnboundedReceiver<Value>) {
    let connections = Arc::new(LiveConnections::default());
    let (sender, news) = mpsc::unbounded_channel();
    let open = connections.clone();
    tokio::spawn(async move {
        let receive = |text: String| sender.send(serde_json::from_str(&text).unwrap()).is_ok();
        open.run("test", &server, receive).await
    });
    (connections, news)
}

async fn next(news: &mut mpsc::UnboundedReceiver<Value>) -> Option<Value> {
    let within = Duration::from_secs(10);
    tokio::time::timeout(within, news.recv()).await.expect("the client hears nothing")
}

#[tokio::test]
async fn clients_of_all_servers_hear_of_changes_at_once() {
    let db = ready().await;
    // Two servers with one database. The second one accepts only tokens with a key.
    let (app, url) = served(&db, &[]).await;
    let (other, other_url) = served(&db, &["--device-keys", "true"]).await;
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let team = create(&app, "/api/v1/teams", &admin, json!({ "name": "Web" })).await;
    let member = format!("/api/v1/teams/{team}/members/{bob_id}");
    send(&app, Method::PUT, &member, &admin, json!({ "role": "member" })).await;
    let new = json!({ "name": "Shop", "teams": [team] });
    let project = create(&app, "/api/v1/projects", &admin, new).await;
    let boards = format!("/api/v1/projects/{project}/boards");
    let board = create(&app, &boards, &admin, json!({ "name": "Sprint" })).await;
    let path = format!("/api/v1/boards/{board}");

    let (near, mut near_news) = hear(connect(&app, &url, &bob).await);
    let (far, mut far_news) = hear(connect(&other, &other_url, &bob).await);
    let hidden = Uuid::new_v4().to_string();
    for (connection, news) in [(&near, &mut near_news), (&far, &mut far_news)] {
        assert_eq!(next(news).await, Some(json!({ "type": "alive" })));
        connection.send("test", json!({ "type": "watch", "boards": [board] }).to_string());
        assert_eq!(next(news).await, Some(json!({ "type": "board", "id": board, "revision": 1 })));
    }

    let items = format!("{path}/items");
    let first = format!("{items}/1");
    let item = json!({ "kind": "task", "title": "one", "lane": "ready" });
    let changed = json!({ "kind": "bug", "title": "one", "version": 1 });
    let settings = json!({ "name": "Sprint 1", "version": 1 });
    let changes = [
        (Method::POST, items.clone(), item),
        (Method::PUT, first.clone(), changed.clone()),
        (Method::POST, format!("{first}/move"), json!({ "lane": "done" })),
        (Method::POST, format!("{first}/comments"), json!({ "text": "hi" })),
        (Method::DELETE, first.clone(), Value::Null),
        (Method::PUT, path.clone(), settings),
    ];
    for (revision, (method, path, body)) in (2..).zip(changes) {
        assert!(send(&app, method, &path, &admin, body).await.status.is_success(), "{path}");
        for news in [&mut near_news, &mut far_news] {
            let expected = json!({ "type": "board", "id": board, "revision": revision });
            assert_eq!(next(news).await, Some(expected), "{path}");
        }
    }
    // What was refused is no change.
    assert_eq!(status(&app, Method::PUT, &first, &admin, changed).await, 404);
    assert_eq!(read(&app, &path, &bob).await.body["revision"], 7);

    near.send("test", json!({ "type": "watch", "boards": [hidden] }).to_string());
    assert_eq!(next(&mut near_news).await, Some(json!({ "type": "gone", "id": hidden })));
    send(&app, Method::DELETE, &path, &admin, Value::Null).await;
    assert_eq!(next(&mut far_news).await, Some(json!({ "type": "gone", "id": board })));
    // It does not watch the board any more, and hears nothing after the end.
    near.close("test");
    assert_eq!(next(&mut near_news).await, None);
}

#[tokio::test]
async fn the_overview_tells_of_every_change_around_the_boards() {
    let db = ready().await;
    let (app, url) = served(&db, &[]).await;
    let (other, other_url) = served(&db, &[]).await;
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let (near, mut near_news) = hear(connect(&app, &url, &bob).await);
    let (far, mut far_news) = hear(connect(&other, &other_url, &bob).await);
    let overview = Some(json!({ "type": "overview" }));
    for (connection, news) in [(&near, &mut near_news), (&far, &mut far_news)] {
        assert_eq!(next(news).await, Some(json!({ "type": "alive" })));
        connection.send("test", json!({ "type": "watch", "boards": [], "overview": true }).to_string());
        assert_eq!(next(news).await, overview);
    }
    let mut told = async |what: &str| {
        for news in [&mut near_news, &mut far_news] {
            assert_eq!(next(news).await, overview, "{what}");
            // A server that has just started to look can tell it twice.
            while tokio::time::timeout(Duration::from_millis(100), news.recv()).await.is_ok() {}
        }
    };

    let portfolio =
        create(&app, "/api/v1/units", &admin, json!({ "kind": "portfolio", "name": "Digital" })).await;
    told("a new portfolio").await;
    let unit = format!("/api/v1/units/{portfolio}");
    let team = create(&app, "/api/v1/teams", &admin, json!({ "name": "Web" })).await;
    told("a new team").await;
    let new = json!({ "name": "Shop", "teams": [team], "parent_id": portfolio });
    let project = create(&app, "/api/v1/projects", &admin, new).await;
    told("a new project").await;
    let board =
        create(&app, &format!("/api/v1/projects/{project}/boards"), &admin, json!({ "name": "Sprint" }))
            .await;
    told("a new board").await;
    let evaluate =
        json!({ "step": "evaluate", "status": "identified", "phase": "initiating", "note": "good" });
    let changes = [
        (Method::PUT, unit.clone(), json!({ "name": "Digital 2", "description": "", "version": 1 })),
        (Method::PUT, format!("{unit}/roles/pfm/{bob_id}"), Value::Null),
        (Method::DELETE, format!("{unit}/roles/pfm/{bob_id}"), Value::Null),
        (Method::POST, format!("/api/v1/units/{project}/steps"), evaluate),
        (Method::PUT, format!("/api/v1/teams/{team}"), json!({ "name": "Web 2", "version": 1 })),
        (Method::PUT, format!("/api/v1/teams/{team}/members/{bob_id}"), json!({ "role": "member" })),
        (Method::PUT, format!("/api/v1/teams/{team}/members/{bob_id}"), json!({ "role": "lead" })),
        (Method::DELETE, format!("/api/v1/teams/{team}/members/{bob_id}"), Value::Null),
        (
            Method::POST,
            format!("/api/v1/boards/{board}/items"),
            json!({ "kind": "task", "title": "one", "lane": "ready" }),
        ),
        (
            Method::POST,
            format!("/api/v1/projects/{project}/milestones"),
            json!({ "name": "Beta", "due": "2027-03-31" }),
        ),
        (Method::DELETE, format!("/api/v1/boards/{board}"), Value::Null),
        (Method::DELETE, format!("/api/v1/projects/{project}"), Value::Null),
        (Method::DELETE, unit, Value::Null),
    ];
    for (method, path, body) in changes {
        let answer = send(&app, method, &path, &admin, body).await;
        assert!(answer.status.is_success(), "{path}: {}", answer.body);
        told(&path).await;
    }

    // Whoever does not ask for it hears nothing.
    near.send("test", json!({ "type": "watch", "boards": [] }).to_string());
    tokio::time::sleep(Duration::from_millis(200)).await;
    create(&app, "/api/v1/teams", &admin, json!({ "name": "App" })).await;
    assert_eq!(next(&mut far_news).await, overview);
    let quiet = tokio::time::timeout(Duration::from_millis(700), near_news.recv()).await;
    assert!(quiet.is_err(), "{quiet:?}");
}

#[tokio::test]
async fn only_pages_of_the_server_get_a_live_connection_with_the_cookie() {
    let db = ready().await;
    let (app, url) = served(&db, &[]).await;
    let (_, bob) = user(&app, "bob", Role::User).await;
    let status = async |cookie: &str, origin: Option<&str>| {
        let mut request = reqwest::Client::new()
            .get(url.join("/api/v1/live").unwrap())
            .header(header::COOKIE, cookie)
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header(header::SEC_WEBSOCKET_VERSION, "13")
            .header(header::SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ==");
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        request.send().await.unwrap().status().as_u16()
    };
    let own = url.origin().ascii_serialization();
    assert_eq!(status(&bob, Some(&own)).await, 101);
    assert_eq!(status(&bob, Some("https://evil.example")).await, 403);
    assert_eq!(status(&bob, None).await, 403);
    assert_eq!(status("", Some(&own)).await, 401);
}

const EXTENSIONS: &str = "/api/v1/extensions";

/// The files of an extension `kit` with one command and a hook that is no text.
fn kit(version: &str, command: &str) -> Value {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let manifest = json!({
        "name": "kit",
        "version": version,
        "mcp_servers": { "db": { "command": "node" } },
        "hooks": { "before_tool": [{ "wasm": "guard.wasm" }] },
    });
    let file = |path: &str, bytes: &[u8]| json!({ "path": path, "content": STANDARD.encode(bytes) });
    json!([
        file("extension.json", manifest.to_string().as_bytes()),
        file(&format!("commands/{command}.md"), b"Go."),
        file("guard.wasm", b"\0asm\x0d\0\xff\xfe"),
    ])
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
    assert_eq!(made.body["contents"]["hooks"]["before_tool"][0]["wasm"], "guard.wasm");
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

/// The word of a status or phase of a unit.
async fn at(app: &App, unit: &str, credential: &str) -> (String, String) {
    let unit = read(app, &format!("/api/v1/units/{unit}"), credential).await.body;
    let word = |key: &str| unit[key].as_str().unwrap_or_default().to_owned();
    (word("status"), word("phase"))
}

/// Takes a step from where the unit is now.
async fn step(app: &App, unit: &str, credential: &str, step: &str, more: Value) -> Answer {
    let (status, phase) = {
        let admin = user(app, "ada", Role::Admin).await.1;
        at(app, unit, &admin).await
    };
    let mut body = json!({ "step": step, "status": status, "phase": phase });
    body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    send(app, Method::POST, &format!("/api/v1/units/{unit}/steps"), credential, body).await
}

/// Writes a document and has it approved.
async fn settle(app: &App, unit: &str, artefact: &str, writer: &str, approver: &str) {
    let path = format!("/api/v1/units/{unit}/documents/{artefact}");
    let text = json!({ "content": "# Why", "version": 0 });
    assert_eq!(status(app, Method::PUT, &path, writer, text).await, 204, "{artefact}");
    let decide = format!("{path}/decision");
    for (who, decision) in [(writer, "submit"), (approver, "approve")] {
        let body = json!({ "decision": decision, "version": 1 });
        assert_eq!(status(app, Method::POST, &decide, who, body).await, 204, "{decision} {artefact}");
    }
}

#[tokio::test]
async fn a_project_goes_through_its_portfolio() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (dan_id, dan) = user(&app, "dan", Role::User).await;
    let (mia_id, mia) = user(&app, "mia", Role::User).await;
    let (oli_id, oli) = user(&app, "oli", Role::User).await;
    let (pam_id, pam) = user(&app, "pam", Role::User).await;
    let (_, eve) = user(&app, "eve", Role::User).await;
    let role = |unit: &str, role: &str, user: Uuid| format!("/api/v1/units/{unit}/roles/{role}/{user}");
    let nil = Uuid::nil().to_string();

    // The administrator appoints the directing group, and the roles go on from there.
    let portfolio = json!({ "kind": "portfolio", "name": "Digital" });
    assert_eq!(status(&app, Method::POST, "/api/v1/units", &dan, portfolio.clone()).await, 403);
    assert_eq!(status(&app, Method::PUT, &role(&nil, "pfdg", dan_id), &dan, Value::Null).await, 403);
    assert_eq!(status(&app, Method::PUT, &role(&nil, "pm", dan_id), &admin, Value::Null).await, 400);
    assert_eq!(status(&app, Method::PUT, &role(&nil, "pfdg", dan_id), &admin, Value::Null).await, 204);
    let digital = create(&app, "/api/v1/units", &dan, portfolio).await;
    assert_eq!(status(&app, Method::GET, &format!("/api/v1/units/{digital}"), &mia, Value::Null).await, 404);
    assert_eq!(status(&app, Method::PUT, &role(&digital, "pfm", mia_id), &dan, Value::Null).await, 204);
    assert_eq!(status(&app, Method::PUT, &role(&digital, "pfm", oli_id), &mia, Value::Null).await, 403);

    let new = json!({ "name": "Shop", "teams": [], "parent_id": digital });
    let shop = create(&app, "/api/v1/projects", &mia, new).await;
    assert_eq!(at(&app, &shop, &mia).await.0, "identified");
    assert_eq!(status(&app, Method::PUT, &role(&shop, "po", oli_id), &mia, Value::Null).await, 204);
    assert_eq!(status(&app, Method::PUT, &role(&shop, "pm", pam_id), &oli, Value::Null).await, 204);
    // The project manager does not choose who checks them.
    assert_eq!(status(&app, Method::PUT, &role(&shop, "po", pam_id), &pam, Value::Null).await, 403);
    assert_eq!(status(&app, Method::GET, &format!("/api/v1/units/{shop}"), &eve, Value::Null).await, 404);
    // Those in the project know the name of the portfolio, no more.
    let seen = read(&app, &format!("/api/v1/projects/{shop}"), &pam).await.body;
    assert_eq!((&seen["parent"]["name"], &seen["parent"]["open"]), (&json!("Digital"), &json!(false)));
    assert_eq!((&seen["manage"], &seen["status"]), (&json!(true), &json!("identified")));

    assert_eq!(step(&app, &shop, &mia, "approve", json!({})).await.status, 403);
    assert_eq!(step(&app, &shop, &dan, "approve", json!({})).await.status, 400);
    assert_eq!(step(&app, &shop, &mia, "evaluate", json!({ "note": "fits" })).await.status, 204);
    assert_eq!(step(&app, &shop, &mia, "prioritise", json!({})).await.status, 422);
    assert_eq!(step(&app, &shop, &mia, "prioritise", json!({ "priority": 2 })).await.status, 204);
    let waiting = step(&app, &shop, &dan, "approve", json!({})).await;
    assert_eq!(waiting.body["issues"][0]["path"], "project_initiation_request");
    settle(&app, &shop, "project_initiation_request", &oli, &oli).await;
    assert_eq!(step(&app, &shop, &dan, "approve", json!({})).await.status, 204);
    assert_eq!(step(&app, &shop, &pam, "start", json!({})).await.status, 204);

    // The gate opens with the documents, and for the owner only.
    settle(&app, &shop, "business_case", &pam, &oli).await;
    let refused = step(&app, &shop, &oli, "advance", json!({})).await;
    assert_eq!(refused.body["issues"].as_array().unwrap().len(), 1);
    settle(&app, &shop, "project_charter", &pam, &oli).await;
    assert_eq!(step(&app, &shop, &pam, "advance", json!({})).await.status, 403);
    let page = read(&app, &format!("/api/v1/units/{shop}"), &oli).await.body;
    assert!(page["steps"].as_array().unwrap().contains(&json!({ "step": "advance", "missing": [] })));
    assert_eq!(step(&app, &shop, &oli, "advance", json!({})).await.status, 204);
    assert_eq!(at(&app, &shop, &oli).await, ("running".into(), "planning".into()));
    // Somebody who has not seen that does not go on by mistake.
    let old = json!({ "step": "advance", "status": "running", "phase": "initiating" });
    assert_eq!(status(&app, Method::POST, &format!("/api/v1/units/{shop}/steps"), &oli, old).await, 409);

    assert_eq!(step(&app, &shop, &dan, "suspend", json!({})).await.status, 422);
    assert_eq!(step(&app, &shop, &dan, "suspend", json!({ "note": "no money" })).await.status, 204);
    assert_eq!(step(&app, &shop, &oli, "advance", json!({})).await.status, 400);
    assert_eq!(step(&app, &shop, &dan, "resume", json!({})).await.status, 204);
    let decisions = read(&app, &format!("/api/v1/units/{shop}/decisions"), &pam).await.body;
    assert_eq!((&decisions[0]["decision"], &decisions[0]["user"]), (&json!("resume"), &json!("dan")));
    assert_eq!(decisions[1]["note"], "no money");

    // Whoever decided stays in the log without the name, and the portfolio goes without its projects.
    app.store.delete_user(oli_id).await.unwrap();
    let page = read(&app, &format!("/api/v1/units/{shop}/documents/business_case"), &pam).await.body;
    assert_eq!((&page["document"]["approver"], &page["approved_content"]), (&Value::Null, &json!("# Why")));
    let path = format!("/api/v1/units/{digital}");
    assert_eq!(status(&app, Method::DELETE, &path, &mia, Value::Null).await, 403);
    assert_eq!(status(&app, Method::DELETE, &path, &dan, Value::Null).await, 204);
    assert_eq!(read(&app, &format!("/api/v1/projects/{shop}"), &pam).await.body["parent"], Value::Null);
    let project = format!("/api/v1/projects/{shop}");
    assert_eq!(status(&app, Method::DELETE, &project, &admin, Value::Null).await, 204);
    assert_eq!(status(&app, Method::GET, &format!("/api/v1/units/{shop}"), &admin, Value::Null).await, 404);
}

#[tokio::test]
async fn a_document_is_written_and_approved_by_different_roles() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (oli_id, oli) = user(&app, "oli", Role::User).await;
    let (bea_id, bea) = user(&app, "bea", Role::User).await;
    let (quinn_id, quinn) = user(&app, "quinn", Role::User).await;
    let shop = create(&app, "/api/v1/projects", &admin, json!({ "name": "Shop", "teams": [] })).await;
    for (role, user) in [("po", oli_id), ("bm", bea_id), ("pqa", quinn_id)] {
        let path = format!("/api/v1/units/{shop}/roles/{role}/{user}");
        assert_eq!(status(&app, Method::PUT, &path, &admin, Value::Null).await, 204);
    }
    let path = format!("/api/v1/units/{shop}/documents/business_case");
    let decide = format!("{path}/decision");
    let write = |version: i64, content: &str| json!({ "version": version, "content": content });
    let decision =
        |decision: &str, version: i64| json!({ "decision": decision, "version": version, "note": "" });

    assert_eq!(status(&app, Method::PUT, &path, &quinn, write(0, "x")).await, 403);
    assert_eq!(status(&app, Method::PUT, &path, &bea, write(0, "one")).await, 204);
    assert_eq!(status(&app, Method::PUT, &path, &bea, write(0, "two")).await, 409);
    assert_eq!(status(&app, Method::POST, &decide, &oli, decision("approve", 1)).await, 400);
    assert_eq!(status(&app, Method::POST, &decide, &bea, decision("submit", 1)).await, 204);
    assert_eq!(status(&app, Method::POST, &decide, &bea, decision("approve", 1)).await, 403);
    assert_eq!(status(&app, Method::POST, &decide, &oli, decision("return", 1)).await, 422);
    // A change takes it back, so that nobody approves what they have not read.
    assert_eq!(status(&app, Method::PUT, &path, &bea, write(1, "two")).await, 204);
    assert_eq!(status(&app, Method::POST, &decide, &oli, decision("approve", 1)).await, 409);
    assert_eq!(status(&app, Method::POST, &decide, &bea, decision("submit", 2)).await, 204);
    assert_eq!(status(&app, Method::POST, &decide, &oli, decision("approve", 2)).await, 204);
    // The approved text stays while a new one is written.
    assert_eq!(status(&app, Method::PUT, &path, &bea, write(2, "three")).await, 204);
    let page = read(&app, &path, &quinn).await.body;
    assert_eq!((&page["content"], &page["approved_content"]), (&json!("three"), &json!("two")));
    assert_eq!((&page["document"]["state"], &page["document"]["approver"]), (&json!("draft"), &json!("oli")));
    assert_eq!((&page["can_write"], &page["can_approve"]), (&json!(false), &json!(false)));

    // What is not needed is waived with a reason, and logs are never approved.
    let waive = |path: &str| format!("/api/v1/units/{shop}/documents/{path}/decision");
    let reason = json!({ "decision": "waive", "version": 0, "note": "small project" });
    let charter = waive("project_charter");
    assert_eq!(status(&app, Method::POST, &charter, &oli, decision("waive", 0)).await, 422);
    assert_eq!(status(&app, Method::POST, &charter, &oli, reason.clone()).await, 204);
    assert_eq!(status(&app, Method::POST, &waive("risk_log"), &oli, reason).await, 403);
    assert_eq!(status(&app, Method::GET, &waive("nothing"), &oli, Value::Null).await, 405);
}

#[tokio::test]
async fn roles_open_boards_and_those_above_only_look() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (gus_id, gus) = user(&app, "gus", Role::User).await;
    let (atem_id, dev) = user(&app, "dev", Role::User).await;
    let (lea_id, lea) = user(&app, "lea", Role::User).await;
    let team = create(&app, "/api/v1/teams", &admin, json!({ "name": "Web" })).await;
    let member = format!("/api/v1/teams/{team}/members/{lea_id}");
    send(&app, Method::PUT, &member, &admin, json!({ "role": "lead" })).await;
    let programme =
        create(&app, "/api/v1/units", &admin, json!({ "kind": "programme", "name": "Trade" })).await;
    let set = async |unit: &str, role: &str, user: Uuid| {
        let path = format!("/api/v1/units/{unit}/roles/{role}/{user}");
        status(&app, Method::PUT, &path, &admin, Value::Null).await
    };
    assert_eq!(set(&programme, "pgo", gus_id).await, 204);

    // A lead proposes a running project; there it is a candidate, and only the programme lets it go again.
    let shop = create(&app, "/api/v1/projects", &lea, json!({ "name": "Shop", "teams": [team] })).await;
    assert_eq!(at(&app, &shop, &lea).await.0, "running");
    let path = format!("/api/v1/projects/{shop}");
    let to = |parent: Value, version: i64| json!({ "name": "Shop", "teams": [team], "parent_id": parent, "version": version });
    assert_eq!(status(&app, Method::GET, &path, &gus, Value::Null).await, 404);
    assert_eq!(status(&app, Method::PUT, &path, &lea, to(json!(programme), 1)).await, 204);
    assert_eq!(at(&app, &shop, &gus).await.0, "identified");
    assert_eq!(status(&app, Method::PUT, &path, &lea, to(Value::Null, 2)).await, 403);
    // A client that does not know programmes leaves it where it is.
    let old = json!({ "name": "Shop 2", "teams": [team], "version": 2 });
    assert_eq!(status(&app, Method::PUT, &path, &lea, old).await, 204);
    assert_eq!(read(&app, &path, &lea).await.body["parent"]["name"], "Trade");
    // A programme does not go into a project, nor a project into itself.
    let wrong = json!({ "kind": "programme", "name": "X", "parent_id": shop });
    assert_eq!(status(&app, Method::POST, "/api/v1/units", &admin, wrong).await, 422);
    assert_eq!(status(&app, Method::PUT, &path, &admin, to(json!(shop), 3)).await, 422);

    assert_eq!(set(&shop, "atem", atem_id).await, 204);
    let board = create(&app, &format!("{path}/boards"), &lea, json!({ "name": "One" })).await;
    create(&app, &format!("{path}/boards"), &lea, json!({ "name": "Two" })).await;
    let items = format!("/api/v1/boards/{board}/items");
    let item = json!({ "kind": "task", "title": "x", "lane": "ready", "assignee_id": atem_id });
    assert_eq!(status(&app, Method::POST, &items, &dev, item.clone()).await, 201);
    assert_eq!(status(&app, Method::POST, &items, &gus, item).await, 403);
    let seen = read(&app, &format!("/api/v1/boards/{board}"), &gus).await.body;
    assert_eq!((&seen["work"], &seen["roles"][0]["role"]), (&json!(false), &json!("atem")));

    // The programme ends after its projects.
    let overview = read(&app, "/api/v1/units", &gus).await.body;
    let shown: Vec<_> = overview["units"].as_array().unwrap().iter().map(|unit| &unit["name"]).collect();
    assert_eq!(json!(shown), json!(["Trade", "Shop 2"]));
    assert_eq!(overview["create_project_in"], json!([programme]));
    assert_eq!(overview["units"][1]["open"], 1);
    assert_eq!(read(&app, "/api/v1/units", &dev).await.body["units"].as_array().unwrap().len(), 1);
    app.store
        .write_document(programme.parse().unwrap(), "programme_end_report", 0, "x", gus_id)
        .await
        .unwrap();
    for artefact in ["business_case", "programme_charter", "programme_handbook", "programme_work_plan"] {
        settle(&app, &programme, artefact, &gus, &gus).await;
    }
    for _ in 0..3 {
        assert_eq!(step(&app, &programme, &gus, "advance", json!({})).await.status, 204);
    }
    let end = step(&app, &programme, &gus, "end", json!({})).await;
    let paths: Vec<_> = end.body["issues"].as_array().unwrap().iter().map(|issue| &issue["path"]).collect();
    assert_eq!(json!(paths), json!(["programme_end_report", "projects"]));
}

#[tokio::test]
async fn a_project_of_an_older_server_gets_its_unit_with_the_first_change() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (admin_id, admin) = user(&app, "ada", Role::Admin).await;
    let id = Uuid::new_v4();
    db.execute("INSERT INTO projects (id, name) VALUES ($1, 'Old')", crate::values![id]).await.unwrap();
    assert_eq!(at(&app, &id.to_string(), &admin).await, ("running".into(), "initiating".into()));
    let path = format!("/api/v1/units/{id}/roles/po/{admin_id}");
    assert_eq!(status(&app, Method::PUT, &path, &admin, Value::Null).await, 204);
    assert_eq!(read(&app, "/api/v1/projects", &admin).await.body.as_array().unwrap().len(), 1);
}

const PLUGINS: &str = "/api/v1/plugins";

/// A plugin `name` that wants to check `event`, as WebAssembly text. It runs `body` and then answers what is at the
/// address 16: nothing, unless `body` writes something else there.
fn plugin_text(name: &str, version: &str, event: &str, body: &str) -> String {
    let texts = format!("{name}{version}Checks{event}");
    let mut at = 1024;
    let mut place = |text: &str| {
        let start = at;
        at += text.len();
        format!("(i32.const {start}) (i32.const {})", text.len())
    };
    let (name, version, summary, event) = (place(name), place(version), place("Checks"), place(event));
    let record = r#"(record (field "name" string) (field "version" string) (field "summary" string)
                            (field "events" (list string)))"#;
    let check =
        r#"(param "event" string) (param "input" string) (result (result (option string) (error string)))"#;
    let options = r#"(memory (core memory $i "memory")) (realloc (core func $i "realloc"))"#;
    format!(
        r#"(component
          (core module $m
            (memory (export "memory") 1)
            (global $next (mut i32) (i32.const 8192))
            (data (i32.const 1024) "{texts}")
            (func (export "realloc") (param i32 i32 i32 i32) (result i32)
              (local $start i32)
              (local.set $start (global.get $next))
              (global.set $next (i32.add (local.get $start) (local.get 3)))
              (local.get $start))
            (func $text (param $to i32) (param $start i32) (param $length i32)
              (i32.store (local.get $to) (local.get $start))
              (i32.store offset=4 (local.get $to) (local.get $length)))
            (func (export "describe") (result i32)
              (call $text (i32.const 64) {name})
              (call $text (i32.const 72) {version})
              (call $text (i32.const 80) {summary})
              (call $text (i32.const 88) (i32.const 96) (i32.const 1))
              (call $text (i32.const 96) {event})
              (i32.const 64))
            (func (export "check") (param $event i32) (param $event_length i32)
              (param $input i32) (param $length i32) (result i32)
              {body}
              (i32.const 16)))
          (core instance $i (instantiate $m))
          (type $description {record})
          (func $describe (result $description) (canon lift (core func $i "describe") {options}))
          (func $check {check} (canon lift (core func $i "check") {options}))
          (component $named
            (type $own {record})
            (import "type" (type $description (eq $own)))
            (import "describe" (func $describe (result $description)))
            (import "check" (func $check {check}))
            (export $exported "description" (type $description))
            (export "describe" (func $describe) (func (result $exported)))
            (export "check" (func $check)))
          (instance $plugin (instantiate $named
            (with "type" (type $description)) (with "describe" (func $describe)) (with "check" (func $check))))
          (export "persuader:server-plugin/plugin@1.0.0" (instance $plugin)))"#
    )
}

fn component(text: &str) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    STANDARD.encode(wat::parse_str(text).unwrap())
}

/// Refuses everything, with its input as the reason.
const REFUSE: &str = "(i32.store8 (i32.const 20) (i32.const 1))
                      (call $text (i32.const 24) (local.get $input) (local.get $length))";

#[tokio::test]
async fn plugins_check_what_users_save_until_they_are_turned_off() {
    let db = ready().await;
    // Two servers with the same database.
    let (app, other) = (app(&db, &[]), app(&db, &[]));
    let (_, admin) = user(&app, "admin", Role::Admin).await;
    let (_, anna) = user(&app, "anna", Role::User).await;
    let upload = json!({ "component": component(&plugin_text("strict", "1.0.0", "save-profile", REFUSE)) });
    assert_eq!(send(&app, Method::POST, PLUGINS, &anna, upload.clone()).await.status, StatusCode::FORBIDDEN);
    assert_eq!(read(&app, PLUGINS, &anna).await.status, StatusCode::FORBIDDEN);
    let made = send(&app, Method::POST, PLUGINS, &admin, upload.clone()).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    assert_eq!((&made.body["name"], &made.body["active"]), (&json!("strict"), &json!(false)));
    let about = json!({ "version": "1.0.0", "summary": "Checks", "events": ["save-profile"] });
    assert_eq!(made.body["about"], about);
    let taken = send(&app, Method::POST, PLUGINS, &admin, upload).await;
    assert_eq!(taken.body["error"], "name_taken");

    let save = async |app: &App| {
        let profile = json!({ "name": Uuid::new_v4(), "config": { "chat-mode": "ask" } });
        send(app, Method::POST, "/api/v1/users/me/profiles", &anna, profile).await
    };
    // Turned off, it does nothing.
    assert_eq!(save(&other).await.status, StatusCode::CREATED);
    let one = format!("{PLUGINS}/strict");
    let change = |version: i64, active: bool, settings: Value| json!({ "version": version, "active": active, "settings": settings });
    let list = send(&app, Method::PUT, &one, &admin, change(1, true, json!([]))).await;
    assert_eq!(list.status, StatusCode::UNPROCESSABLE_ENTITY);
    let forbidden = send(&app, Method::PUT, &one, &anna, change(1, true, json!({}))).await;
    assert_eq!(forbidden.status, StatusCode::FORBIDDEN);
    let on = send(&app, Method::PUT, &one, &admin, change(1, true, json!({ "limit": 3 }))).await;
    assert_eq!((on.status, &on.body["active"]), (StatusCode::OK, &json!(true)));

    // It counts at once on the other server, too.
    for server in [&app, &other] {
        let refused = save(server).await;
        assert_eq!((refused.status, &refused.body["error"]), (StatusCode::CONFLICT, &json!("refused")));
        assert_eq!(refused.body["plugin"], "strict");
        let input: Value = serde_json::from_str(refused.body["message"].as_str().unwrap()).unwrap();
        assert_eq!(input["settings"], json!({ "limit": 3 }));
        assert_eq!(input["user"], json!({ "name": "anna", "admin": false }));
        assert_eq!(input["profile"]["config"]["chat-mode"], "ask");
    }

    // A new version stays on and replaces the old one everywhere.
    let files = format!("{one}/component");
    let next = |version: i64, text: String| json!({ "version": version, "component": component(&text) });
    let another = next(2, plugin_text("lenient", "1.0.0", "save-profile", ""));
    let another = send(&app, Method::PUT, &files, &admin, another).await;
    assert_eq!(another.status, StatusCode::UNPROCESSABLE_ENTITY);
    let lenient = plugin_text("strict", "2.0.0", "save-profile", "");
    let outdated = send(&app, Method::PUT, &files, &admin, next(1, lenient.clone())).await;
    assert_eq!(outdated.body["error"], "outdated");
    let replaced = send(&app, Method::PUT, &files, &admin, next(2, lenient)).await;
    assert_eq!((replaced.status, &replaced.body["about"]["version"]), (StatusCode::OK, &json!("2.0.0")));
    assert_eq!(
        (&replaced.body["active"], &replaced.body["settings"]),
        (&json!(true), &json!({ "limit": 3 }))
    );
    assert_eq!(save(&other).await.status, StatusCode::CREATED);

    // One that fails refuses, until somebody turns it off or deletes it.
    for (version, body) in
        [(3, "unreachable"), (4, "(loop $l (br $l))"), (5, "(i32.store8 (i32.const 16) (i32.const 1))")]
    {
        let broken = next(version, plugin_text("strict", "3.0.0", "save-profile", body));
        assert_eq!(send(&app, Method::PUT, &files, &admin, broken).await.status, StatusCode::OK);
        let failed = save(&other).await;
        assert_eq!((failed.status, &failed.body["error"]), (StatusCode::CONFLICT, &json!("plugin_failed")));
        assert_eq!(failed.body["plugin"], "strict");
    }
    assert_eq!(send(&app, Method::DELETE, &one, &anna, Value::Null).await.status, StatusCode::FORBIDDEN);
    assert_eq!(send(&app, Method::DELETE, &one, &admin, Value::Null).await.status, StatusCode::NO_CONTENT);
    assert_eq!(save(&other).await.status, StatusCode::CREATED);
}

#[tokio::test]
async fn plugins_check_work_items_with_what_is_on_the_board() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let project = create(&app, "/api/v1/projects", &admin, json!({ "name": "Shop", "teams": [] })).await;
    let new = json!({ "name": "Sprint" });
    let board = create(&app, &format!("/api/v1/projects/{project}/boards"), &admin, new).await;
    let items = format!("/api/v1/boards/{board}/items");
    let draft = |title: &str, lane: &str| json!({ "kind": "task", "title": title, "lane": lane });
    for (title, lane) in [("one", "backlog"), ("two", "backlog"), ("three", "ready")] {
        assert_eq!(status(&app, Method::POST, &items, &admin, draft(title, lane)).await, 201);
    }
    for (name, event) in [("mover", "move-item"), ("saver", "save-item")] {
        let upload = json!({ "component": component(&plugin_text(name, "1", event, REFUSE)) });
        assert_eq!(status(&app, Method::POST, PLUGINS, &admin, upload).await, 201);
        let on = json!({ "version": 1, "active": true, "settings": {} });
        assert_eq!(status(&app, Method::PUT, &format!("{PLUGINS}/{name}"), &admin, on).await, 200);
    }
    let input = |answer: Answer, plugin: &str| -> Value {
        assert_eq!((&answer.body["error"], &answer.body["plugin"]), (&json!("refused"), &json!(plugin)));
        serde_json::from_str(answer.body["message"].as_str().unwrap()).unwrap()
    };

    let moved = |lane: &str| json!({ "lane": lane, "before": null });
    let to = format!("{items}/1/move");
    let refused = input(send(&app, Method::POST, &to, &admin, moved("ready")).await, "mover");
    assert_eq!(refused["lanes"], json!({ "backlog": 2, "ready": 1 }));
    assert_eq!((&refused["to"], &refused["item"]["lane"]), (&json!("ready"), &json!("backlog")));
    assert_eq!((&refused["item"]["title"], &refused["board"]["name"]), (&json!("one"), &json!("Sprint")));
    // Only the order changes.
    assert_eq!(status(&app, Method::POST, &to, &admin, moved("backlog")).await, 204);

    let refused = input(send(&app, Method::POST, &items, &admin, draft("four", "review")).await, "saver");
    assert_eq!((&refused["item"]["number"], &refused["item"]["lane"]), (&Value::Null, &json!("review")));
    let change = json!({ "kind": "bug", "title": "One", "version": 1 });
    let refused = input(send(&app, Method::PUT, &format!("{items}/1"), &admin, change).await, "saver");
    assert_eq!((&refused["item"]["title"], &refused["before"]["title"]), (&json!("One"), &json!("one")));
    assert_eq!((&refused["item"]["kind"], &refused["before"]["kind"]), (&json!("bug"), &json!("task")));

    // For another board a moved item is a new one.
    let other =
        create(&app, &format!("/api/v1/projects/{project}/boards"), &admin, json!({ "name": "Later" })).await;
    let to = json!({ "board_id": other });
    let refused = input(send(&app, Method::POST, &format!("{items}/1/transfer"), &admin, to).await, "saver");
    assert_eq!((&refused["item"]["number"], &refused["board"]["name"]), (&Value::Null, &json!("Later")));

    let all = read(&app, &format!("/api/v1/boards/{board}"), &admin).await.body["items"].take();
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert!(all.as_array().unwrap().iter().all(|item| item["title"] != "One"));
}

#[tokio::test]
async fn components_that_are_no_plugins_are_refused_with_the_reason() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "admin", Role::Admin).await;
    for (component, reason) in [
        ("?".to_owned(), "no Base64"),
        (component("(module)"), "no WebAssembly component"),
        (component("(component)"), "persuader:server-plugin@1.0.0"),
        (
            component(r#"(component (import "wasi:http/types@0.2.0" (instance (export "x" (func)))))"#),
            "does not offer",
        ),
        (component(&plugin_text("Strict!", "1", "save-item", "")), "small letters"),
        (component(&plugin_text("strict", "1", "delete-item", "")), "`delete-item`"),
    ] {
        let answer = send(&app, Method::POST, PLUGINS, &admin, json!({ "component": component })).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY, "{reason}");
        let message = answer.body["issues"][0]["message"].as_str().unwrap();
        assert!(message.contains(reason), "{reason}: {message}");
    }
}

// Workflows

fn agent_step(id: &str, agent: &str) -> Value {
    json!({ "id": id, "name": id, "x": 0, "y": 0, "kind": "agent", "agent": agent, "task": "Do it" })
}

/// Steps one after the other.
fn chain(steps: Vec<Value>) -> Value {
    let mut from = json!("start");
    let lines = steps.iter().enumerate().map(|(index, step)| {
        let line = json!({ "id": format!("l{index}"), "from": from, "to": step["id"] });
        from = step["id"].clone();
        line
    });
    let lines: Vec<_> = lines.collect();
    json!({ "format": 1, "steps": steps, "lines": lines })
}

/// A project of a team with these members; returns its path.
async fn team_project(app: &App, admin: &str, members: &[Uuid]) -> String {
    let team = create(app, "/api/v1/teams", admin, json!({ "name": "Web" })).await;
    for member in members {
        let path = format!("/api/v1/teams/{team}/members/{member}");
        assert_eq!(status(app, Method::PUT, &path, admin, json!({ "role": "member" })).await, 204);
    }
    let project = create(app, "/api/v1/projects", admin, json!({ "name": "Shop", "teams": [team] })).await;
    format!("/api/v1/projects/{project}")
}

#[tokio::test]
async fn members_draw_workflows_and_every_change_is_a_version() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let (_, eve) = user(&app, "eve", Role::User).await;
    let project = team_project(&app, &admin, &[bob_id]).await;
    let (agents, workflows) = (format!("{project}/agents"), format!("{project}/workflows"));

    let tester = json!({ "name": "Tester", "definition": { "role": "You test.", "mode": "ask",
        "servers": [{ "name": "git", "command": "uvx", "env": ["GITHUB_TOKEN"] }] } });
    assert_eq!(status(&app, Method::POST, &agents, &eve, tester.clone()).await, 404);
    let agent = create(&app, &agents, &bob, tester.clone()).await;
    assert_eq!(status(&app, Method::POST, &agents, &bob, tester).await, 409);
    let planner = json!({ "name": "Planner", "definition": { "project": "write" } });
    create(&app, &agents, &bob, planner.clone()).await;
    let mut taken = planner;
    taken["definition"]["servers"] = json!([{ "name": "project", "command": "x" }]);
    assert_eq!(status(&app, Method::POST, &agents, &bob, taken).await, 422);
    let secret = json!({ "name": "B", "definition": { "servers": [
        { "name": "git", "command": "uvx", "env": ["TOKEN=secret"] }] } });
    assert_eq!(status(&app, Method::POST, &agents, &bob, secret).await, 422);

    // A draft that cannot run yet is saved, one with a fault is not.
    let build = create(&app, &workflows, &bob, json!({ "name": "Build" })).await;
    let path = format!("/api/v1/workflows/{build}");
    let mut broken = chain(vec![agent_step("a", &agent)]);
    broken["lines"][0]["to"] = json!("nowhere");
    let change = |definition: &Value, version: i64| json!({ "name": "Build", "definition": definition, "version": version });
    assert_eq!(status(&app, Method::PUT, &path, &bob, change(&broken, 1)).await, 422);
    let stranger = chain(vec![agent_step("a", &Uuid::new_v4().to_string())]);
    assert_eq!(status(&app, Method::PUT, &path, &bob, change(&stranger, 1)).await, 422);
    let first = chain(vec![agent_step("Prüfen", &agent)]);
    assert_eq!(status(&app, Method::PUT, &path, &eve, change(&first, 1)).await, 404);
    assert_eq!(status(&app, Method::PUT, &path, &bob, change(&first, 1)).await, 204);
    assert_eq!(status(&app, Method::PUT, &path, &bob, change(&first, 1)).await, 409);

    let seen = read(&app, &workflows, &bob).await.body;
    assert_eq!((&seen["work"], &seen["workflows"][0]["version"]), (&json!(true), &json!(2)));
    assert_eq!(seen["workflows"][0]["definition"]["steps"][0]["name"], "Prüfen");
    assert_eq!(seen["workflows"][0]["author"], "bob");
    assert_eq!(seen["agents"][0]["definition"], json!({ "role": "", "mode": "code", "project": "write" }));
    assert_eq!(seen["agents"][1]["definition"]["servers"][0]["env"], json!(["GITHUB_TOKEN"]));
    let versions = read(&app, &format!("{path}/versions"), &bob).await.body;
    assert_eq!(
        versions.as_array().unwrap().iter().map(|v| v["version"].as_i64().unwrap()).collect::<Vec<_>>(),
        [2, 1]
    );
    assert_eq!(read(&app, &format!("{path}/versions/1"), &bob).await.body["steps"], json!([]));
    assert_eq!(status(&app, Method::GET, &format!("{path}/versions/1"), &eve, Value::Null).await, 404);

    // Another workflow as a step, but never itself, also not around a corner.
    let uses = |id: &str| {
        chain(vec![json!({ "id": "w", "name": "w", "x": 0, "y": 0, "kind": "workflow", "workflow": id })])
    };
    let release =
        create(&app, &workflows, &bob, json!({ "name": "Release", "definition": uses(&build) })).await;
    assert_eq!(status(&app, Method::PUT, &path, &bob, change(&uses(&build), 2)).await, 422);
    assert_eq!(status(&app, Method::PUT, &path, &bob, change(&uses(&release), 2)).await, 422);

    // What is in use stays.
    let agent_path = format!("{agents}/{agent}");
    let refused = send(&app, Method::DELETE, &agent_path, &bob, Value::Null).await;
    assert_eq!(refused.body["issues"], json!([{ "path": "used_by", "message": "Build" }]));
    assert_eq!(status(&app, Method::DELETE, &path, &bob, Value::Null).await, 422);
    assert_eq!(
        status(&app, Method::DELETE, &format!("/api/v1/workflows/{release}"), &bob, Value::Null).await,
        204
    );
    assert_eq!(status(&app, Method::DELETE, &path, &bob, Value::Null).await, 204);
    assert_eq!(status(&app, Method::DELETE, &agent_path, &bob, Value::Null).await, 204);
}

#[tokio::test]
async fn a_run_is_written_only_by_who_started_it() {
    let db = ready().await;
    let app = app(&db, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let (cid_id, cid) = user(&app, "cid", Role::User).await;
    let (_, eve) = user(&app, "eve", Role::User).await;
    let project = team_project(&app, &admin, &[bob_id, cid_id]).await;
    let agent =
        create(&app, &format!("{project}/agents"), &bob, json!({ "name": "A", "definition": {} })).await;
    let new = json!({ "name": "Build", "definition": chain(vec![agent_step("a", &agent)]) });
    let workflow = create(&app, &format!("{project}/workflows"), &bob, new).await;

    let path = format!("/api/v1/runs/{}", Uuid::new_v4());
    let draft = |revision: i64, state: &str, result: &str| {
        json!({ "workflow_id": workflow, "workflow_version": 1, "revision": revision, "state": state,
            "task": "A shop", "started_at": "2026-12-29T10:00:00Z", "records": [{ "step": "a", "round": 1,
            "name": "a", "state": "done", "result": result, "cost": 0.25, "started_at": 1 }] })
    };
    assert_eq!(status(&app, Method::PUT, &path, &eve, draft(1, "running", "")).await, 404);
    assert_eq!(status(&app, Method::PUT, &path, &bob, draft(1, "running", "half")).await, 204);
    assert_eq!(status(&app, Method::PUT, &path, &cid, draft(9, "done", "forged")).await, 404);
    assert_eq!(status(&app, Method::PUT, &path, &bob, draft(3, "done", "all")).await, 204);
    // It arrives late and changes nothing.
    assert_eq!(status(&app, Method::PUT, &path, &bob, draft(2, "running", "more")).await, 204);
    let mut unknown = draft(4, "done", "all");
    unknown["workflow_version"] = json!(7);
    assert_eq!(status(&app, Method::PUT, &path, &bob, unknown).await, 422);

    let seen = read(&app, &path, &cid).await.body;
    assert_eq!(
        (&seen["state"], &seen["user"], &seen["task"]),
        (&json!("done"), &json!("bob"), &json!("A shop"))
    );
    assert_eq!((&seen["records"][0]["result"], &seen["records"][0]["cost"]), (&json!("all"), &json!(0.25)));
    let runs = format!("/api/v1/workflows/{workflow}/runs");
    assert_eq!(read(&app, &runs, &cid).await.body[0]["revision"], 3);
    assert_eq!(status(&app, Method::GET, &path, &eve, Value::Null).await, 404);

    // It stays when the user goes.
    app.store.delete_user(bob_id).await.unwrap();
    assert_eq!(read(&app, &runs, &cid).await.body[0]["user"], Value::Null);
    assert_eq!(status(&app, Method::DELETE, &path, &cid, Value::Null).await, 403);
    assert_eq!(status(&app, Method::DELETE, &path, &admin, Value::Null).await, 204);
    assert_eq!(status(&app, Method::DELETE, &project, &admin, Value::Null).await, 204);
}

// Runners

/// A runner released for the project; returns its key as a credential.
async fn runner(app: &App, admin: &str, name: &str, project: &str) -> (String, String) {
    let project = project.rsplit('/').next().unwrap();
    let new = json!({ "name": name, "projects": [project] });
    let made = send(app, Method::POST, "/api/v1/runners", admin, new).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let text = |key: &str| made.body[key].as_str().unwrap().to_owned();
    (text("id"), format!("Bearer {}", text("key")))
}

async fn claim(app: &App, key: &str) -> Value {
    let claimed = send(app, Method::POST, "/api/v1/runner/claim", key, json!({ "version": "1.0.0" })).await;
    assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
    claimed.body
}

fn token(claimed: &Value) -> String {
    format!("Bearer {}", claimed["token"].as_str().unwrap())
}

/// As if the runner that has the run had vanished.
async fn lose(app: &App, run: &str) {
    let past = chrono::Utc::now() - chrono::Duration::minutes(2);
    let run: Uuid = run.parse().unwrap();
    let sql = "UPDATE workflow_jobs SET leased_until = $2 WHERE run_id = $1";
    assert_eq!(app.store.db().execute(sql, values![run, past]).await.unwrap(), 1);
}

struct Queue {
    app: App,
    admin: String,
    bob: String,
    cid: String,
    bob_id: Uuid,
    project: String,
    workflow: String,
}

/// Bob and Cid work in a project with a workflow.
async fn queue() -> Queue {
    let app = app(&ready().await, &[]);
    let (_, admin) = user(&app, "ada", Role::Admin).await;
    let (bob_id, bob) = user(&app, "bob", Role::User).await;
    let (cid_id, cid) = user(&app, "cid", Role::User).await;
    let project = team_project(&app, &admin, &[bob_id, cid_id]).await;
    let agent =
        create(&app, &format!("{project}/agents"), &bob, json!({ "name": "A", "definition": {} })).await;
    let new = json!({ "name": "Build", "definition": chain(vec![agent_step("a", &agent)]) });
    let workflow = create(&app, &format!("{project}/workflows"), &bob, new).await;
    Queue { app, admin, bob, cid, bob_id, project, workflow }
}

impl Queue {
    async fn start(&self) -> String {
        let path = format!("/api/v1/workflows/{}/runs", self.workflow);
        create(&self.app, &path, &self.bob, json!({ "version": 1, "task": " A shop " })).await
    }

    fn draft(&self, revision: i64, state: &str) -> Value {
        json!({ "workflow_id": self.workflow, "workflow_version": 1, "revision": revision, "state": state,
            "started_at": "2026-12-29T10:00:00Z", "records": [{ "step": "a", "round": 1, "name": "a",
            "state": "done", "started_at": 1 }] })
    }

    async fn state(&self, run: &str) -> Value {
        read(&self.app, &format!("/api/v1/runs/{run}"), &self.bob).await.body
    }

    async fn control(&self, run: &str, what: &str, who: &str) -> u16 {
        status(&self.app, Method::POST, &format!("/api/v1/runs/{run}/{what}"), who, Value::Null).await
    }
}

#[tokio::test]
async fn a_runner_works_only_for_the_projects_it_is_released_for() {
    let queue = queue().await;
    let Queue { app, admin, bob, project, workflow, .. } = &queue;
    let runs = format!("/api/v1/workflows/{workflow}/runs");
    let start = json!({ "version": 1, "task": "" });
    assert_eq!(status(app, Method::POST, &runs, bob, start.clone()).await, 400);

    let new = json!({ "name": "R", "projects": [] });
    assert_eq!(status(app, Method::POST, "/api/v1/runners", bob, new.clone()).await, 403);
    assert_eq!(status(app, Method::GET, "/api/v1/runners", bob, Value::Null).await, 403);
    let unknown = json!({ "name": "R", "projects": [Uuid::new_v4()] });
    assert_eq!(status(app, Method::POST, "/api/v1/runners", admin, unknown).await, 422);

    let (id, key) = runner(app, admin, "Office", project).await;
    let (_, other) = runner(
        app,
        admin,
        "Other",
        &create(app, "/api/v1/projects", admin, json!({ "name": "X", "teams": [] })).await,
    )
    .await;
    assert_eq!(status(app, Method::POST, "/api/v1/runners", admin, json!({ "name": "Office" })).await, 409);
    // The key opens nothing else, and no other credential asks for work.
    assert_eq!(status(app, Method::GET, "/api/v1/me", &key, Value::Null).await, 401);
    assert_eq!(status(app, Method::POST, "/api/v1/runner/claim", bob, json!({ "version": "1" })).await, 401);
    assert_eq!(claim(app, &key).await, Value::Null);
    let seen = read(app, &format!("{project}/workflows"), bob).await.body;
    assert_eq!(
        (&seen["runners"][0]["name"], &seen["runners"][0]["online"]),
        (&json!("Office"), &json!(true))
    );

    let outdated = json!({ "version": 7 });
    assert_eq!(status(app, Method::POST, &runs, bob, outdated).await, 409);
    let run = queue.start().await;
    assert_eq!(claim(app, &other).await, Value::Null);
    let claimed = claim(app, &key).await;
    assert_eq!(
        (&claimed["id"], &claimed["task"], &claimed["user"]),
        (&json!(run), &json!("A shop"), &json!("bob"))
    );
    assert_eq!(claimed["plan"]["workflows"][0]["definition"]["steps"][0]["id"], "a");
    assert_eq!(claimed["plan"]["agents"][0]["name"], "A");
    // One runner at a time.
    assert_eq!(claim(app, &key).await, Value::Null);

    // The administrator takes it away, which ends its rights at once.
    let renew = "/api/v1/runner/run/renew";
    assert_eq!(status(app, Method::POST, renew, &token(&claimed), Value::Null).await, 200);
    let path = format!("/api/v1/runners/{id}");
    let project_id = project.rsplit('/').next().unwrap();
    let blocked = |blocked: bool| json!({ "name": "Office", "blocked": blocked, "projects": [project_id] });
    assert_eq!(status(app, Method::PUT, &path, admin, blocked(true)).await, 204);
    assert_eq!(status(app, Method::POST, renew, &token(&claimed), Value::Null).await, 401);
    assert_eq!(status(app, Method::POST, "/api/v1/runner/claim", &key, json!({ "version": "1" })).await, 401);
    assert_eq!(status(app, Method::PUT, &path, admin, blocked(false)).await, 204);
    let fresh = send(app, Method::POST, &format!("{path}/key"), admin, Value::Null).await.body;
    assert_eq!(status(app, Method::POST, "/api/v1/runner/claim", &key, json!({ "version": "1" })).await, 401);
    assert_eq!(claim(app, &format!("Bearer {}", fresh["key"].as_str().unwrap())).await, Value::Null);
    assert_eq!(status(app, Method::DELETE, &path, admin, Value::Null).await, 204);
    assert_eq!(queue.state(&run).await["runner"]["claimed"], false);
}

#[tokio::test]
async fn the_token_of_a_run_opens_one_project_and_ends_with_the_run() {
    let queue = queue().await;
    let Queue { app, admin, bob, cid, project, .. } = &queue;
    let team = read(app, "/api/v1/teams", admin).await.body[0]["id"].as_str().unwrap().to_owned();
    let member = format!("/api/v1/teams/{team}/members/{}", queue.bob_id);
    assert_eq!(status(app, Method::PUT, &member, admin, json!({ "role": "lead" })).await, 204);
    let board = create(app, &format!("{project}/boards"), bob, json!({ "name": "Web" })).await;
    let team = create(app, "/api/v1/teams", admin, json!({ "name": "Both" })).await;
    let member = format!("/api/v1/teams/{team}/members/{}", queue.bob_id);
    assert_eq!(status(app, Method::PUT, &member, admin, json!({ "role": "member" })).await, 204);
    let second = create(app, "/api/v1/projects", admin, json!({ "name": "Second", "teams": [team] })).await;
    let second = format!("/api/v1/projects/{second}");
    assert_eq!(status(app, Method::GET, &second, bob, Value::Null).await, 200);

    let (_, key) = runner(app, admin, "Office", project).await;
    let run = queue.start().await;
    let token = token(&claim(app, &key).await);

    assert_eq!(status(app, Method::GET, project, &token, Value::Null).await, 200);
    assert_eq!(status(app, Method::GET, &second, &token, Value::Null).await, 404);
    for path in ["/api/v1/me", "/api/v1/projects", "/api/v1/questions", "/api/v1/runners", "/api/v1/live"] {
        assert_eq!(status(app, Method::GET, path, &token, Value::Null).await, 403, "{path}");
    }
    assert_eq!(status(app, Method::DELETE, project, &token, Value::Null).await, 403);

    // Only people say that something is done or reached.
    let items = format!("/api/v1/boards/{board}/items");
    let item = |lane: &str| json!({ "kind": "user_story", "title": "Sign in", "lane": lane });
    assert_eq!(status(app, Method::POST, &items, &token, item("done")).await, 403);
    let made = send(app, Method::POST, &items, &token, item("backlog")).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let to = |lane: &str| json!({ "lane": lane, "before": null });
    let moved = format!("{items}/{}/move", made.body["number"]);
    assert_eq!(status(app, Method::POST, &moved, &token, to("done")).await, 403);
    assert_eq!(status(app, Method::POST, &moved, &token, to("review")).await, 204);
    let milestones = format!("{project}/milestones");
    assert_eq!(
        status(app, Method::POST, &milestones, &token, json!({ "name": "B", "reached": true })).await,
        403
    );
    let beta = create(app, &milestones, &token, json!({ "name": "Beta" })).await;
    let beta = format!("/api/v1/milestones/{beta}");
    let change = |reached: bool| json!({ "name": "Beta 1", "reached": reached, "version": 1 });
    assert_eq!(status(app, Method::PUT, &beta, &token, change(true)).await, 403);
    assert_eq!(status(app, Method::PUT, &beta, &token, change(false)).await, 204);

    // The run is written by its runner alone.
    let (path, save) = (format!("/api/v1/runs/{run}"), "/api/v1/runner/run");
    assert_eq!(status(app, Method::PUT, &path, bob, queue.draft(9, "done")).await, 403);
    assert_eq!(status(app, Method::PUT, save, bob, queue.draft(9, "done")).await, 401);
    assert_eq!(status(app, Method::PUT, save, &token, queue.draft(2, "running")).await, 204);
    assert_eq!(queue.state(&run).await["records"][0]["state"], "done");
    assert_eq!(status(app, Method::PUT, save, &token, queue.draft(3, "done")).await, 204);
    assert_eq!(status(app, Method::GET, project, &token, Value::Null).await, 401);
    let seen = read(app, &path, cid).await.body;
    assert_eq!((&seen["state"], &seen["runner"]["name"]), (&json!("done"), &json!("Office")));
    assert_eq!(queue.control(&run, "resume", bob).await, 409);
}

#[tokio::test]
async fn a_lost_run_goes_to_another_runner_but_not_forever() {
    let queue = queue().await;
    let Queue { app, admin, bob, project, .. } = &queue;
    let (_, first) = runner(app, admin, "First", project).await;
    let (_, second) = runner(app, admin, "Second", project).await;
    let run = queue.start().await;
    let save = "/api/v1/runner/run";
    let old = token(&claim(app, &first).await);
    assert_eq!(status(app, Method::PUT, save, &old, queue.draft(2, "running")).await, 204);
    lose(app, &run).await;
    assert_eq!(status(app, Method::PUT, save, &old, queue.draft(3, "running")).await, 401);
    let claimed = claim(app, &second).await;
    assert_eq!((&claimed["revision"], &claimed["records"][0]["step"]), (&json!(2), &json!("a")));
    // The first one wakes up again, too late.
    assert_eq!(status(app, Method::PUT, save, &old, queue.draft(9, "done")).await, 401);
    assert_eq!(status(app, Method::PUT, save, &token(&claimed), queue.draft(3, "running")).await, 204);

    // One that is shut down gives it back, which is no loss.
    let release = "/api/v1/runner/run/release";
    assert_eq!(status(app, Method::POST, release, &token(&claimed), json!({})).await, 204);
    for _ in 0..3 {
        assert_eq!(claim(app, &first).await["id"], json!(run));
        lose(app, &run).await;
    }
    assert_eq!(claim(app, &first).await, Value::Null);
    let seen = queue.state(&run).await;
    assert_eq!((&seen["state"], &seen["runner"]["problem"]), (&json!("failed"), &json!("lost")));

    // The user tries again. This time the runner says why it cannot.
    assert_eq!(queue.control(&run, "resume", bob).await, 204);
    let again = token(&claim(app, &first).await);
    assert_eq!(status(app, Method::POST, release, &again, json!({ "problem": "no model" })).await, 204);
    let seen = queue.state(&run).await;
    assert_eq!((&seen["state"], &seen["runner"]["problem"]), (&json!("failed"), &json!("no model")));
    assert_eq!(claim(app, &first).await, Value::Null);
}

#[tokio::test]
async fn a_run_with_a_branch_goes_on_only_where_the_repository_is() {
    let queue = queue().await;
    let Queue { app, admin, bob, project, .. } = &queue;
    let (_, first) = runner(app, admin, "First", project).await;
    let (_, second) = runner(app, admin, "Second", project).await;
    let id = project.rsplit('/').next().unwrap();
    let has = async |key: &str, repositories: Value| {
        let request = json!({ "version": "1", "repositories": repositories });
        let claimed = send(app, Method::POST, "/api/v1/runner/claim", key, request).await;
        assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
        claimed.body
    };
    let shop = || json!({ id: "github.com/shop/app", Uuid::new_v4().to_string(): "elsewhere" });
    assert_eq!(has(&first, shop()).await, Value::Null);
    let runners = async || read(app, &format!("{project}/workflows"), bob).await.body["runners"].clone();
    assert_eq!(runners().await[0]["repository"], "github.com/shop/app");
    assert_eq!(runners().await[1]["repository"], "");

    let run = queue.start().await;
    let claimed = has(&first, shop()).await;
    assert_eq!(claimed["branch"], Value::Null);
    let path = "/api/v1/runner/run/branch";
    let named = json!({ "repository": "github.com/shop/app", "branch": "persuader/build-1" });
    assert_eq!(status(app, Method::PUT, path, bob, named.clone()).await, 401);
    assert_eq!(
        status(app, Method::PUT, path, &token(&claimed), json!({ "repository": "", "branch": "" })).await,
        400
    );
    assert_eq!(status(app, Method::PUT, path, &token(&claimed), named).await, 204);
    let seen = queue.state(&run).await["runner"].clone();
    assert_eq!(
        (&seen["repository"], &seen["branch"]),
        (&json!("github.com/shop/app"), &json!("persuader/build-1"))
    );

    lose(app, &run).await;
    assert_eq!(claim(app, &second).await, Value::Null, "it has no repository");
    assert_eq!(has(&first, shop()).await["branch"], "persuader/build-1");
    // The operator takes it away again.
    assert_eq!(has(&first, json!({})).await, Value::Null);
    assert_eq!(runners().await[0]["repository"], "");
}

#[tokio::test]
async fn a_run_stops_and_goes_on_as_its_user_wants() {
    let queue = queue().await;
    let Queue { app, admin, bob, cid, project, .. } = &queue;
    let (_, key) = runner(app, admin, "Office", project).await;
    let run = queue.start().await;
    // Nobody has it yet, so it stops at once.
    assert_eq!(queue.control(&run, "pause", cid).await, 403);
    assert_eq!(queue.control(&run, "pause", bob).await, 204);
    assert_eq!(queue.state(&run).await["state"], "paused");
    assert_eq!(claim(app, &key).await, Value::Null);
    assert_eq!(queue.control(&run, "resume", admin).await, 403);
    assert_eq!(queue.control(&run, "resume", bob).await, 204);

    let claimed = claim(app, &key).await;
    let (token, revision) = (token(&claimed), claimed["revision"].as_i64().unwrap());
    // The runner hears of it, and saves the state itself.
    assert_eq!(queue.control(&run, "pause", bob).await, 204);
    assert_eq!(queue.state(&run).await["state"], "running");
    let renewed = send(app, Method::POST, "/api/v1/runner/run/renew", &token, Value::Null).await.body;
    assert_eq!(renewed["wanted"], "pause");
    let paused = queue.draft(revision + 1, "paused");
    assert_eq!(status(app, Method::PUT, "/api/v1/runner/run", &token, paused).await, 204);
    assert_eq!(status(app, Method::POST, "/api/v1/runner/run/release", &token, json!({})).await, 204);
    assert_eq!(queue.control(&run, "resume", bob).await, 204);

    // A runner that vanishes before it can stop does not hold up the end, which a lead may want, too.
    claim(app, &key).await;
    assert_eq!(queue.control(&run, "cancel", admin).await, 204);
    lose(app, &run).await;
    assert_eq!(claim(app, &key).await, Value::Null);
    assert_eq!(queue.state(&run).await["state"], "cancelled");
}

#[tokio::test]
async fn only_whoever_started_a_run_answers_its_questions() {
    let queue = queue().await;
    let Queue { app, admin, bob, cid, project, .. } = &queue;
    let (_, key) = runner(app, admin, "Office", project).await;
    let run = queue.start().await;
    let run_token = token(&claim(app, &key).await);
    let ask = "/api/v1/runner/run/questions";
    let question = |kind: &str, step: &str| {
        json!({ "id": Uuid::new_v4(), "kind": kind, "step": step, "round": 1, "question": {
            "title": "Create a board", "options": [{ "optionId": "allow_once" }, { "optionId": "reject_once" }] } })
    };
    let permission = question("permission", "a");
    for _ in 0..2 {
        assert_eq!(status(app, Method::POST, ask, &run_token, permission.clone()).await, 204);
    }
    assert_eq!(read(app, "/api/v1/questions", cid).await.body, json!([]));
    let open = read(app, "/api/v1/questions", bob).await.body;
    assert_eq!(
        (open.as_array().unwrap().len(), &open[0]["workflow"], &open[0]["project"]),
        (1, &json!("Build"), &json!("Shop"))
    );
    let path = |question: &Value| format!("/api/v1/questions/{}/answer", question["id"].as_str().unwrap());
    let allow = json!({ "option": "allow_once" });
    assert_eq!(status(app, Method::POST, &path(&permission), cid, allow.clone()).await, 404);
    assert_eq!(status(app, Method::POST, &path(&permission), admin, allow.clone()).await, 404);
    assert_eq!(status(app, Method::POST, &path(&permission), &run_token, allow.clone()).await, 403);
    assert_eq!(
        status(app, Method::POST, &path(&permission), bob, json!({ "option": "allow_all" })).await,
        400
    );
    assert_eq!(status(app, Method::POST, &path(&permission), bob, allow.clone()).await, 204);
    assert_eq!(status(app, Method::POST, &path(&permission), bob, allow.clone()).await, 404);
    let renew = "/api/v1/runner/run/renew";
    let renewed = send(app, Method::POST, renew, &run_token, Value::Null).await.body;
    assert_eq!((&renewed["answers"][0]["id"], &renewed["answers"][0]["answer"]), (&permission["id"], &allow));
    let own = format!("{ask}/{}", permission["id"].as_str().unwrap());
    assert_eq!(status(app, Method::DELETE, &own, &run_token, Value::Null).await, 204);

    // A form of an agent. Only one that is valid reaches the user, and only answers that fit it reach the agent.
    let form = |parts: Value| {
        let form = json!({ "title": "Release?", "parts": parts });
        json!({ "id": Uuid::new_v4(), "kind": "form", "step": "a", "round": 1, "question": { "form": form } })
    };
    let picture = form(json!([{ "component": "Image", "url": "https://example.com/a.png" }]));
    assert_eq!(status(app, Method::POST, ask, &run_token, picture).await, 400);
    let way =
        json!([{ "component": "ChoicePicker", "id": "way", "label": "Way", "options": ["Now", "Later"] }]);
    let asked = form(way);
    assert_eq!(status(app, Method::POST, ask, &run_token, asked.clone()).await, 204);
    let open = read(app, "/api/v1/questions", bob).await.body;
    assert_eq!(
        (&open[0]["kind"], &open[0]["question"]["form"]["title"]),
        (&json!("form"), &json!("Release?"))
    );
    for wrong in [json!({ "option": "allow_once" }), json!({ "values": { "way": ["Never"] } })] {
        assert_eq!(status(app, Method::POST, &path(&asked), bob, wrong).await, 400);
    }
    let now = json!({ "values": { "way": ["Now"] } });
    assert_eq!(status(app, Method::POST, &path(&asked), cid, now.clone()).await, 404);
    assert_eq!(status(app, Method::POST, &path(&asked), bob, now.clone()).await, 204);
    let renewed = send(app, Method::POST, renew, &run_token, Value::Null).await.body;
    assert_eq!((&renewed["answers"][0]["kind"], &renewed["answers"][0]["answer"]), (&json!("form"), &now));
    let own = format!("{ask}/{}", asked["id"].as_str().unwrap());
    assert_eq!(status(app, Method::DELETE, &own, &run_token, Value::Null).await, 204);

    // An approval can wait without a runner. The answer puts the run back in the queue.
    let approval = question("approval", "look");
    let lost = question("permission", "a");
    let lost_form = form(json!([{ "component": "CheckBox", "id": "a", "label": "A" }]));
    for question in [&approval, &question("approval", "look"), &lost, &lost_form] {
        assert_eq!(status(app, Method::POST, ask, &run_token, question.clone()).await, 204);
    }
    assert_eq!(
        status(app, Method::PUT, "/api/v1/runner/run", &run_token, queue.draft(2, "waiting")).await,
        204
    );
    assert_eq!(status(app, Method::POST, "/api/v1/runner/run/release", &run_token, json!({})).await, 204);
    assert_eq!(claim(app, &key).await, Value::Null);
    let open = read(app, "/api/v1/questions", bob).await.body;
    assert_eq!((open.as_array().unwrap().len(), &open[0]["id"]), (1, &approval["id"]));
    let yes = json!({ "approved": true, "note": " Good " });
    assert_eq!(status(app, Method::POST, &path(&approval), bob, yes).await, 204);
    let claimed = claim(app, &key).await;
    assert_eq!(claimed["answers"][0]["answer"], json!({ "approved": true, "note": "Good" }));
    assert_eq!((&claimed["answers"][0]["step"], &claimed["id"]), (&json!("look"), &json!(run)));

    // Who may not work in the project any more has no runner that does.
    let team = read(app, "/api/v1/teams", admin).await.body[0]["id"].as_str().unwrap().to_owned();
    let member = format!("/api/v1/teams/{team}/members/{}", queue.bob_id);
    assert_eq!(status(app, Method::DELETE, &member, admin, Value::Null).await, 204);
    assert_eq!(status(app, Method::GET, project, &token(&claimed), Value::Null).await, 404);
    assert_eq!(status(app, Method::POST, renew, &token(&claimed), Value::Null).await, 401);
    let seen = read(app, &format!("/api/v1/runs/{run}"), cid).await.body;
    assert_eq!((&seen["state"], &seen["runner"]["problem"]), (&json!("failed"), &json!("rights")));

    app.store.delete_user(queue.bob_id).await.unwrap();
    let seen = read(app, &format!("/api/v1/runs/{run}"), cid).await.body;
    assert_eq!(seen["state"], "cancelled");
}

// Computers of users

#[tokio::test]
async fn a_computer_gets_only_the_runs_that_its_user_has_given_to_it() {
    let queue = queue().await;
    let Queue { app, admin, bob, cid, project, workflow, .. } = &queue;
    let (desk, laptop) = (Uuid::new_v4(), Uuid::new_v4());
    let ask = async |computer: Uuid, who: &str| {
        let path = format!("/api/v1/computers/{computer}/claim");
        send(app, Method::POST, &path, who, json!({ "name": "Desk", "version": "1.0.0" })).await
    };
    let runs = format!("/api/v1/workflows/{workflow}/runs");
    let start = |computer: Uuid| json!({ "version": 1, "task": "", "computer": computer });
    assert_eq!(status(app, Method::POST, &runs, bob, start(desk)).await, 400);

    for computer in [desk, laptop] {
        assert_eq!(ask(computer, bob).await.body, Value::Null);
    }
    let seen = read(app, &format!("{project}/workflows"), bob).await.body;
    assert_eq!(
        (&seen["computers"][0]["name"], &seen["computers"][0]["online"]),
        (&json!("Desk"), &json!(true))
    );
    assert_eq!((seen["computers"].as_array().unwrap().len(), &seen["runners"]), (2, &json!([])));
    // Nobody else sees them, takes their id or gives them work.
    assert_eq!(read(app, &format!("{project}/workflows"), cid).await.body["computers"], json!([]));
    assert_eq!(read(app, "/api/v1/runners", admin).await.body["runners"], json!([]));
    assert_eq!(
        status(app, Method::DELETE, &format!("/api/v1/runners/{desk}"), admin, Value::Null).await,
        404
    );
    assert_eq!(ask(desk, cid).await.status, StatusCode::FORBIDDEN);
    assert_eq!(status(app, Method::POST, &runs, cid, start(desk)).await, 400);

    let run = create(app, &runs, bob, start(desk)).await;
    assert_eq!(queue.state(&run).await["runner"]["name"], "Desk");
    // Neither a runner of the project nor another computer.
    let (_, key) = runner(app, admin, "Office", project).await;
    assert_eq!(claim(app, &key).await, Value::Null);
    assert_eq!(ask(laptop, bob).await.body, Value::Null);
    let claimed = ask(desk, bob).await.body;
    assert_eq!((&claimed["id"], &claimed["user"]), (&json!(run), &json!("bob")));
    let token = token(&claimed);
    assert_eq!(
        send(app, Method::POST, "/api/v1/runner/run/renew", &token, Value::Null).await.body["wanted"],
        "run"
    );
    assert_eq!(status(app, Method::GET, project, &token, Value::Null).await, 200);
    // The token of a run is none for its user.
    assert_eq!(ask(desk, &token).await.status, StatusCode::FORBIDDEN);

    // What the computer has lost waits for it, and for nobody else.
    lose(app, &run).await;
    assert_eq!(claim(app, &key).await, Value::Null);
    assert_eq!(ask(desk, bob).await.body["id"], json!(run));

    // Without a computer it is a run for the runners, as before.
    let run = queue.start().await;
    assert_eq!(ask(desk, bob).await.body, Value::Null);
    assert_eq!(claim(app, &key).await["id"], json!(run));
}

#[tokio::test]
async fn the_computers_go_with_their_user() {
    let queue = queue().await;
    let Queue { app, bob, bob_id, cid, workflow, .. } = &queue;
    let computer = Uuid::new_v4();
    let path = format!("/api/v1/computers/{computer}/claim");
    let request = json!({ "name": "Desk", "version": "1" });
    assert_eq!(status(app, Method::POST, &path, bob, request.clone()).await, 200);
    let new = json!({ "version": 1, "computer": computer });
    create(app, &format!("/api/v1/workflows/{workflow}/runs"), bob, new).await;
    app.store.delete_user(*bob_id).await.unwrap();
    assert_eq!(status(app, Method::POST, &path, cid, request).await, 200);
}

// Schedules

/// As if the time of the schedule had come.
async fn is_due(app: &App, schedule: &str) {
    let sql = "UPDATE workflow_schedules SET next_at = $2 WHERE id = $1";
    let past = chrono::Utc::now() - chrono::Duration::minutes(1);
    let schedule: Uuid = schedule.parse().unwrap();
    assert_eq!(app.store.db().execute(sql, values![schedule, past]).await.unwrap(), 1);
}

impl Queue {
    async fn schedule(&self) -> String {
        let path = format!("/api/v1/workflows/{}/schedules", self.workflow);
        create(&self.app, &path, &self.bob, plan_for(1)).await
    }

    async fn listed(&self, path: &str) -> Value {
        read(&self.app, &format!("{}/workflows", self.project), &self.bob).await.body[path].clone()
    }

    async fn runs(&self) -> Vec<Value> {
        let path = format!("/api/v1/workflows/{}/runs", self.workflow);
        read(&self.app, &path, &self.bob).await.body.as_array().unwrap().clone()
    }
}

fn plan_for(version: i64) -> Value {
    json!({ "version": version, "task": " Report ", "days": [5, 1], "time": "07:30", "time_zone": "Europe/Berlin" })
}

#[tokio::test]
async fn a_schedule_queues_one_run_for_a_runner_at_its_time() {
    let queue = queue().await;
    let (app, bob) = (&queue.app, &queue.bob);
    let path = format!("/api/v1/workflows/{}/schedules", queue.workflow);
    assert_eq!(status(app, Method::POST, &path, bob, plan_for(1)).await, 400, "without a runner");
    let (_, key) = runner(app, &queue.admin, "Office", &queue.project).await;
    assert_eq!(status(app, Method::POST, &path, bob, plan_for(7)).await, 409);
    for (field, wrong) in
        [("days", json!([])), ("days", json!([8])), ("time", json!("7:30")), ("time_zone", json!("Mars"))]
    {
        let mut draft = plan_for(1);
        draft[field] = wrong;
        let refused = send(app, Method::POST, &path, bob, draft).await;
        assert_eq!((refused.status.as_u16(), &refused.body["issues"][0]["path"]), (422, &json!(field)));
    }
    let id = queue.schedule().await;
    let seen = queue.listed("schedules").await;
    assert_eq!(
        (&seen[0]["days"], &seen[0]["task"], &seen[0]["user"]),
        (&json!([1, 5]), &json!("Report"), &json!("bob"))
    );
    assert_eq!((&seen[0]["outdated"], &seen[0]["last_at"]), (&json!(false), &Value::Null));
    assert!(seen[0].get("definitions").is_none());

    schedules::start_due(app).await.unwrap();
    assert!(queue.runs().await.is_empty(), "it is not time yet");
    is_due(app, &id).await;
    // Several servers look at the same time.
    let (one, other) = tokio::join!(schedules::start_due(app), schedules::start_due(app));
    one.and(other).unwrap();
    let runs = queue.runs().await;
    assert_eq!(runs.len(), 1);
    assert_eq!((&runs[0]["task"], &runs[0]["user"]), (&json!("Report"), &json!("bob")));
    assert_eq!(runs[0]["runner"]["scheduled"], true);
    let seen = queue.listed("schedules").await;
    assert!(seen[0]["last_at"].is_string());
    assert!(seen[0]["next_at"].as_str().unwrap() > seen[0]["last_at"].as_str().unwrap());

    // The next time waits for the end of this run.
    is_due(app, &id).await;
    schedules::start_due(app).await.unwrap();
    assert_eq!(
        (queue.runs().await.len(), &queue.listed("schedules").await[0]["problem"]),
        (1, &json!("busy"))
    );
    let claimed = claim(app, &key).await;
    assert_eq!(claimed["id"], runs[0]["id"]);
    let done = queue.draft(5, "done");
    assert_eq!(status(app, Method::PUT, "/api/v1/runner/run", &token(&claimed), done).await, 204);
    is_due(app, &id).await;
    schedules::start_due(app).await.unwrap();
    assert_eq!((queue.runs().await.len(), &queue.listed("schedules").await[0]["problem"]), (2, &json!("")));
}

#[tokio::test]
async fn a_schedule_keeps_the_workflow_until_its_user_takes_over_the_new_one() {
    let queue = queue().await;
    let (app, bob, cid) = (&queue.app, &queue.bob, &queue.cid);
    let (_, key) = runner(app, &queue.admin, "Office", &queue.project).await;
    let id = queue.schedule().await;
    let path = format!("/api/v1/schedules/{id}");
    let agent = queue.listed("agents").await[0]["id"].as_str().unwrap().to_owned();
    let change = json!({ "name": "A", "definition": { "role": "Evil" }, "version": 1 });
    assert_eq!(
        status(app, Method::PUT, &format!("{}/agents/{agent}", queue.project), cid, change).await,
        204
    );
    assert_eq!(queue.listed("schedules").await[0]["outdated"], true);
    is_due(app, &id).await;
    schedules::start_due(app).await.unwrap();
    let claimed = claim(app, &key).await;
    assert_eq!(claimed["plan"]["agents"][0]["version"], 1);
    assert_eq!(
        status(app, Method::PUT, "/api/v1/runner/run", &token(&claimed), queue.draft(5, "done")).await,
        204
    );

    assert_eq!(status(app, Method::PUT, &path, cid, plan_for(1)).await, 403);
    let mut same = plan_for(1);
    same.as_object_mut().unwrap().remove("version");
    assert_eq!(status(app, Method::PUT, &path, bob, same).await, 204);
    assert_eq!(queue.listed("schedules").await[0]["outdated"], true);
    assert_eq!(status(app, Method::PUT, &path, bob, plan_for(1)).await, 204);
    assert_eq!(queue.listed("schedules").await[0]["outdated"], false);
    is_due(app, &id).await;
    schedules::start_due(app).await.unwrap();
    assert_eq!(claim(app, &key).await["plan"]["agents"][0]["version"], 2);
}

#[tokio::test]
async fn a_schedule_has_the_rights_of_its_user_and_can_be_stopped() {
    let queue = queue().await;
    let (app, admin, bob, cid) = (&queue.app, &queue.admin, &queue.bob, &queue.cid);
    let (_, key) = runner(app, admin, "Office", &queue.project).await;
    let id = queue.schedule().await;
    let path = format!("/api/v1/schedules/{id}");
    let act = async |what: &str, who: &str| {
        status(app, Method::POST, &format!("{path}/{what}"), who, Value::Null).await
    };
    let next = async || queue.listed("schedules").await[0]["next_at"].clone();
    assert_eq!((act("pause", cid).await, act("pause", admin).await), (403, 204));
    assert_eq!(next().await, Value::Null);
    // A change does not start it again.
    assert_eq!(status(app, Method::PUT, &path, bob, plan_for(1)).await, 204);
    assert_eq!(next().await, Value::Null);
    assert_eq!((act("resume", admin).await, act("resume", bob).await), (403, 204));
    assert!(next().await.is_string());

    // An agent on a runner makes no schedules.
    queue.start().await;
    let agent = token(&claim(app, &key).await);
    let schedules_path = format!("/api/v1/workflows/{}/schedules", queue.workflow);
    for (method, path) in [(Method::POST, &schedules_path), (Method::PUT, &path), (Method::DELETE, &path)] {
        assert!([401, 403].contains(&status(app, method, path, &agent, plan_for(1)).await));
    }

    let runs_path = format!("/api/v1/workflows/{}/runs", queue.workflow);
    let count = async || read(app, &runs_path, cid).await.body.as_array().unwrap().len();
    let seen =
        async || read(app, &format!("{}/workflows", queue.project), cid).await.body["schedules"].clone();
    let before = count().await;
    app.store.update_user(queue.bob_id, None, Some(State::Blocked)).await.unwrap();
    is_due(app, &id).await;
    schedules::start_due(app).await.unwrap();
    let stopped = seen().await;
    assert_eq!((&stopped[0]["problem"], &stopped[0]["next_at"]), (&json!("rights"), &Value::Null));
    assert_eq!(count().await, before);

    app.store.delete_user(queue.bob_id).await.unwrap();
    assert_eq!(seen().await, json!([]));
}
