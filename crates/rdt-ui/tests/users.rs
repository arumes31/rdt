//! People who sign in: accounts, profiles, sessions and API tokens, as a browser and a script see them.

use std::sync::LazyLock;

use axum::body::{to_bytes, Body};
use axum::http::Request;
use rdt_ui::{router, AppState, Router};
use serde_json::{json, Value};

struct Server {
    app: Router,
    share: tempfile::TempDir,
    _folder: tempfile::TempDir,
}

struct Reply {
    status: u16,
    body: Value,
    cookies: Vec<String>,
    undo: Option<String>,
}

const LOCAL: &str = "127.0.0.1:8080";
/// Of everybody here, new in each run.
static PASSWORD: LazyLock<String> = LazyLock::new(random);

fn random() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn server(token: Option<&str>) -> Server {
    let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::create_dir_all(share.path().join("Control")).unwrap();
    let opened = rdt_ui::share::Share::new(share.path()).unwrap();
    let state = AppState::new(opened, token.map(String::from), false);
    let app = router(state.with_accounts(folder.path()).unwrap());
    Server {
        app,
        share,
        _folder: folder,
    }
}

impl Server {
    async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Value) -> Reply {
        let mut request = Request::builder().method(method).uri(path);
        let given = |name: &str| headers.iter().any(|(n, _)| *n == name);
        if !given("host") {
            request = request.header("host", LOCAL);
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.header("content-type", "application/json");
        let request = request.body(Body::from(body.to_string())).unwrap();
        let response = tower::ServiceExt::oneshot(self.app.clone(), request).await.unwrap();
        let text = |v: &axum::http::HeaderValue| v.to_str().unwrap().to_string();
        let status = response.status().as_u16();
        let cookies = response.headers().get_all("set-cookie").iter().map(text).collect();
        let undo = response.headers().get("x-rdt-undo").map(text);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Reply {
            status,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            cookies,
            undo,
        }
    }

    /// As the console: with its cookie and its header.
    async fn as_user(&self, cookie: &str, method: &str, path: &str, body: Value) -> Reply {
        self.send(method, path, &[("cookie", cookie), ("x-rdt-client", "console")], body)
            .await
    }

    async fn sign_in(&self, name: &str, password: &str, code: &str) -> Reply {
        let body = json!({"name": name, "password": password, "code": code});
        self.send("POST", "/auth/password", &[], body).await
    }

    /// The cookie of somebody with a password of their own.
    async fn enter(&self, name: &str, first: &str) -> String {
        let reply = self.sign_in(name, first, "").await;
        assert_eq!(
            (reply.status, &reply.body["mustChange"]),
            (200, &json!(true)),
            "{}",
            reply.body
        );
        let cookie = value_of(&reply);
        let change = json!({"current": first, "new": *PASSWORD});
        let changed = self.as_user(&cookie, "POST", "/api/account/password", change).await;
        assert_eq!(changed.status, 204, "{}", changed.body);
        cookie
    }

    async fn add(&self, admin: &str, name: &str, profile: &str) -> (i64, String) {
        let user = json!({"name": name, "kind": "local", "profile": profile});
        let reply = self.as_user(admin, "POST", "/api/users", user).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        let password = reply.body["password"].as_str().unwrap().to_string();
        (reply.body["id"].as_i64().unwrap(), password)
    }

    /// The first admin, added at the computer itself, and signed in.
    async fn admin(&self, headers: &[(&str, &str)]) -> String {
        let user = json!({"name": "Anna", "kind": "local", "profile": "admin"});
        let reply = self.send("POST", "/api/users", headers, user).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        self.enter("anna", reply.body["password"].as_str().unwrap()).await
    }
}

fn value_of(reply: &Reply) -> String {
    reply.cookies[0].split(';').next().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_admin_closes_the_door_and_comes_back_in() {
    let server = server(None);
    let ways = server.send("GET", "/auth", &[], Value::Null).await.body;
    assert_eq!((&ways["open"], &ways["users"]), (&json!(true), &json!(false)));
    let cookie = server.admin(&[]).await;
    // Everybody at this computer was an admin before. Not any more.
    assert_eq!(server.send("GET", "/api/state", &[], Value::Null).await.status, 401);
    let state = server.as_user(&cookie, "GET", "/api/state", Value::Null).await;
    assert_eq!((state.status, &state.body["user"]), (200, &json!("Anna")));
    assert_eq!(state.body["role"], "admin");

    // The cookie alone is not enough to change something: another site could make the browser send it.
    let forged = server
        .send(
            "POST",
            "/api/machines",
            &[("cookie", &cookie)],
            json!({"serialNumber": "1"}),
        )
        .await;
    assert_eq!(forged.status, 403);
    let made = server
        .as_user(&cookie, "POST", "/api/machines", json!({"serialNumber": "1"}))
        .await;
    assert_eq!(made.status, 200);
    let audit = server.as_user(&cookie, "GET", "/api/audit", Value::Null).await.body;
    assert_eq!(
        (&audit[0]["user"], &audit[0]["path"]),
        (&json!("Anna"), &json!("/api/machines"))
    );
    assert!(!audit.to_string().contains(PASSWORD.as_str()));

    let out = server
        .send("POST", "/auth/out", &[("cookie", &cookie)], Value::Null)
        .await;
    assert!(out.status == 204 && out.cookies[0].contains("Max-Age=0"));
    assert_eq!(
        server.as_user(&cookie, "GET", "/api/state", Value::Null).await.status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn passwords_need_https_and_guessing_has_an_end() {
    let server = server(Some("server-token"));
    let token = ("authorization", "Bearer server-token");
    server.admin(&[token]).await;
    let body = json!({"name": "anna", "password": *PASSWORD});
    let plain = server
        .send("POST", "/auth/password", &[("host", "server:8080")], body.clone())
        .await;
    assert!(plain.status == 403 && plain.cookies.is_empty());
    let secure = [("host", "rdt.example.org"), ("x-forwarded-proto", "https")];
    let reply = server.send("POST", "/auth/password", &secure, body).await;
    assert_eq!(reply.status, 200);
    for part in ["HttpOnly", "SameSite=Strict", "; Secure"] {
        assert!(reply.cookies[0].contains(part), "{part}: {}", reply.cookies[0]);
    }

    let wrong = server.sign_in("anna", &random(), "").await;
    let nobody = server.sign_in("nobody", &random(), "").await;
    assert_eq!((wrong.status, &wrong.body), (401, &nobody.body), "both look the same");
    for name in ["anna", "nobody"] {
        for _ in 0..4 {
            server.sign_in(name, &random(), "").await;
        }
        assert_eq!(server.sign_in(name, &PASSWORD, "").await.status, 429, "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_profile_counts_at_once() {
    let server = server(None);
    let admin = server.admin(&[]).await;
    let (id, first) = server.add(&admin, "tom", "technician").await;
    // Until the own password is chosen nothing else works.
    let early = value_of(&server.sign_in("tom", &first, "").await);
    let refused = server.as_user(&early, "GET", "/api/state", Value::Null).await;
    assert_eq!(refused.status, 403);
    let tom = server.enter("tom", &first).await;
    assert_eq!(
        server.as_user(&early, "GET", "/api/state", Value::Null).await.status,
        401,
        "a new password ends the other sessions"
    );
    assert_eq!(server.sign_in("tom", &first, "").await.status, 401);

    let app = json!({"name": "X"});
    assert_eq!(
        server
            .as_user(&tom, "POST", "/api/applications", app.clone())
            .await
            .status,
        403
    );
    assert_eq!(server.as_user(&tom, "GET", "/api/users", Value::Null).await.status, 403);
    let path = format!("/api/users/{id}");
    let change = |profile: &str, active: bool| json!({"display": "Tom", "profile": profile, "active": active});
    assert_eq!(
        server
            .as_user(&admin, "PUT", &path, change("manager", true))
            .await
            .status,
        204
    );
    let made = server.as_user(&tom, "POST", "/api/applications", app).await;
    assert_eq!(made.status, 200, "{}", made.body);
    assert_eq!(server.as_user(&tom, "POST", "/api/users", json!({})).await.status, 403);

    // An admin takes back what Tom did, Tom not what an admin did.
    let machine = server
        .as_user(&admin, "POST", "/api/machines", json!({"serialNumber": "9"}))
        .await;
    let undo = |reply: &Reply| format!("/api/undo/{}", reply.undo.as_deref().unwrap());
    assert_eq!(
        server.as_user(&tom, "POST", &undo(&machine), Value::Null).await.status,
        404
    );
    assert_eq!(
        server
            .as_user(&admin, "POST", &undo(&machine), Value::Null)
            .await
            .status,
        204
    );
    assert_eq!(
        server.as_user(&admin, "POST", &undo(&made), Value::Null).await.status,
        204
    );

    assert_eq!(
        server
            .as_user(&admin, "PUT", &path, change("manager", false))
            .await
            .status,
        204
    );
    assert_eq!(server.as_user(&tom, "GET", "/api/state", Value::Null).await.status, 401);
    assert_eq!(server.sign_in("tom", &PASSWORD, "").await.status, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_who_can_manage_users_always_stays() {
    let server = server(None);
    let admin = server.admin(&[]).await;
    let list = server.as_user(&admin, "GET", "/api/users", Value::Null).await.body;
    let path = format!("/api/users/{}", list["me"]);
    assert_eq!(list["users"][0]["sessions"], 1);
    assert!(!list.to_string().contains("pbkdf2"));
    let viewer = json!({"display": "Anna", "profile": "viewer", "active": true});
    let refused = server.as_user(&admin, "PUT", &path, viewer.clone()).await;
    assert!(refused.status == 400 && refused.body["error"].as_str().unwrap().contains("last user"));
    assert_eq!(server.as_user(&admin, "DELETE", &path, Value::Null).await.status, 400);

    // A profile of one's own that may manage users counts as well.
    let profile = json!({"name": "People", "rights": ["users:write"]});
    let made = server.as_user(&admin, "POST", "/api/users/profiles", profile).await;
    let id = made.body["id"].as_str().unwrap().to_string();
    let (_, first) = server.add(&admin, "pia", &id).await;
    let pia = server.enter("pia", &first).await;
    assert_eq!(server.as_user(&admin, "PUT", &path, viewer).await.status, 204);
    let shrink = json!({"name": "People", "rights": ["view"]});
    let edit = format!("/api/users/profiles/{id}");
    assert_eq!(server.as_user(&pia, "PUT", &edit, shrink).await.status, 400);
    assert_eq!(server.as_user(&pia, "DELETE", &edit, Value::Null).await.status, 400);
    // The answer with the first password reaches her although she may see no other passwords.
    let (_, first) = server.add(&pia, "new", "viewer").await;
    assert_eq!(server.sign_in("new", &first, "").await.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_right_there_are_marks_instead_of_passwords() {
    let server = server(None);
    let rules = "[Settings]\r\nPriority=Default\r\n\r\n[Default]\r\nAdminPassword=Geheim-4711\r\nSkipSummary=YES\r\n";
    std::fs::write(server.share.path().join("Control/CustomSettings.ini"), rules).unwrap();
    let admin = server.admin(&[]).await;
    let profile = json!({"name": "Rules", "rights": ["settings:write"]});
    let made = server.as_user(&admin, "POST", "/api/users/profiles", profile).await;
    let (_, first) = server.add(&admin, "rita", made.body["id"].as_str().unwrap()).await;
    let rita = server.enter("rita", &first).await;

    let path = "/api/settings/customsettings";
    let seen = server.as_user(&rita, "GET", path, Value::Null).await.body;
    let content = seen["content"].as_str().unwrap();
    assert!(!content.contains("Geheim") && content.contains("[locked-"), "{content}");
    let shown = server.as_user(&admin, "GET", path, Value::Null).await.body;
    assert!(shown["content"].as_str().unwrap().contains("Geheim-4711"));

    // She changes another line and the password stays what it was.
    let edited = content.replace("SkipSummary=YES", "SkipSummary=NO");
    let save = |text: &str| json!({"content": text, "base": content});
    let saved = server.as_user(&rita, "PUT", path, save(&edited)).await;
    assert_eq!(saved.status, 204, "{}", saved.body);
    let file = std::fs::read_to_string(server.share.path().join("Control/CustomSettings.ini")).unwrap();
    assert!(
        file.contains("AdminPassword=Geheim-4711") && file.contains("SkipSummary=NO"),
        "{file}"
    );
    // Not to a place where it would be readable.
    let mark = content.lines().find_map(|l| l.strip_prefix("AdminPassword=")).unwrap();
    let moved = edited.replace("SkipSummary=NO", &format!("Comment={mark}"));
    let refused = server.as_user(&rita, "PUT", path, save(&moved)).await;
    assert_eq!(refused.status, 400);
    assert!(refused.body["error"]
        .as_str()
        .unwrap()
        .contains("readable in another place"));
    let swapped = moved.replace(&format!("AdminPassword={mark}"), "AdminPassword=another-one");
    assert_eq!(server.as_user(&rita, "PUT", path, save(&swapped)).await.status, 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens_of_a_user_do_less_and_end() {
    let server = server(None);
    let admin = server.admin(&[]).await;
    let new =
        |days: u64, rights: Value| json!({"name": "script", "days": days, "rights": rights, "password": *PASSWORD});
    let add = |body: Value| server.as_user(&admin, "POST", "/api/account/tokens", body);
    assert_eq!(add(new(0, json!(["view"]))).await.status, 400);
    assert_eq!(add(new(30, json!(["users:write"]))).await.status, 400);
    let mut unasked = new(30, json!(["view"]));
    unasked["password"] = json!(random());
    assert_eq!(add(unasked).await.status, 400, "an open browser alone is not enough");
    let made = add(new(30, json!(["machines:write"]))).await;
    let bearer = format!("Bearer {}", made.body["token"].as_str().unwrap());
    let auth = [("authorization", bearer.as_str())];
    let state = server.send("GET", "/api/state", &auth, Value::Null).await;
    assert_eq!(state.body["rights"], json!(["view", "machines:write"]));
    let machine = json!({"serialNumber": "2"});
    assert_eq!(server.send("POST", "/api/machines", &auth, machine).await.status, 200);
    for (method, path) in [
        ("GET", "/api/settings/bootstrap"),
        ("GET", "/api/users"),
        ("POST", "/api/applications"),
    ] {
        assert_eq!(
            server.send(method, path, &auth, json!({"name": "X"})).await.status,
            403,
            "{path}"
        );
    }
    // No token makes another one.
    assert_eq!(server.send("GET", "/api/account", &auth, Value::Null).await.status, 409);

    let own = server.as_user(&admin, "GET", "/api/account", Value::Null).await.body;
    assert!(!own.to_string().contains(&bearer[7..]));
    let path = format!("/api/account/tokens/{}", own["tokens"][0]["id"]);
    assert_eq!(server.as_user(&admin, "DELETE", &path, Value::Null).await.status, 204);
    assert_eq!(server.send("GET", "/api/state", &auth, Value::Null).await.status, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tokens_of_the_server_can_be_for_programs_only() {
    let server = server(Some("server-token"));
    let program = [("authorization", "Bearer server-token")];
    let browser = [program[0], ("sec-fetch-site", "same-origin")];
    let admin = server.admin(&browser).await;
    let settings = |tokens: bool| json!({"tokens": tokens, "address": "https://rdt.example.org"});
    let path = "/api/users/sign-in";
    assert_eq!(server.send("PUT", path, &browser, settings(false)).await.status, 400);
    assert_eq!(server.as_user(&admin, "PUT", path, settings(false)).await.status, 204);
    assert_eq!(
        server.send("GET", "/api/state", &browser, Value::Null).await.status,
        401
    );
    assert_eq!(
        server.send("GET", "/api/state", &program, Value::Null).await.status,
        200
    );
    let ways = server.send("GET", "/auth", &[], Value::Null).await.body;
    assert_eq!((&ways["tokens"], &ways["users"]), (&json!(false), &json!(true)));

    // Entra: only complete, and its secret never comes back.
    let mut entra = settings(true);
    entra["entra"] = json!({"on": true, "tenant": "11111111-2222-3333-4444-555555555555",
        "client": "66666666-7777-8888-9999-000000000000"});
    assert_eq!(server.as_user(&admin, "PUT", path, entra.clone()).await.status, 400);
    assert_eq!(server.send("GET", "/auth/entra", &[], Value::Null).await.status, 404);
    entra["entra"]["secret"] = json!("very-secret");
    assert_eq!(server.as_user(&admin, "PUT", path, entra.clone()).await.status, 204);
    let list = server.as_user(&admin, "GET", "/api/users", Value::Null).await.body;
    assert!(!list.to_string().contains("very-secret"));
    assert_eq!(list["signIn"]["entra"]["hasSecret"], true);
    let away = server.send("GET", "/auth/entra", &[], Value::Null).await;
    assert!(away.status == 303 && away.cookies[0].contains("SameSite=Lax"));
    // Another browser, or an invented answer, gets nowhere.
    let back = server
        .send("GET", "/auth/entra/callback?state=x&code=y", &[], Value::Null)
        .await;
    assert!(back.status == 303 && back.cookies.iter().all(|c| !c.starts_with("rdt-session")));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_authenticator_app_is_asked_for() {
    let server = server(None);
    let admin = server.admin(&[]).await;
    let path = "/api/account/authenticator";
    let prepared = server.as_user(&admin, "POST", path, Value::Null).await.body;
    assert!(prepared["picture"]
        .as_str()
        .unwrap()
        .starts_with("data:image/svg+xml;base64,"));
    let wrong = json!({"password": *PASSWORD, "secret": prepared["secret"], "code": "12"});
    assert_eq!(server.as_user(&admin, "PUT", path, wrong).await.status, 400);
    let without = json!({"password": random(), "secret": prepared["secret"], "code": "12"});
    assert_eq!(server.as_user(&admin, "DELETE", path, without).await.status, 400);
}

/// Ways to see a password that a review found: a picture of a label, a table, and the marks in other places.
#[tokio::test(flavor = "multi_thread")]
async fn a_mark_never_becomes_a_readable_password() {
    let server = server(None);
    let rules = "[Settings]\r\nPriority=Default\r\n\r\n[Default]\r\nAdminPassword=Geheim-4711\r\nBdePin=42\r\n";
    std::fs::write(server.share.path().join("Control/CustomSettings.ini"), rules).unwrap();
    let admin = server.admin(&[]).await;
    let (_, first) = server.add(&admin, "rosa", "read-only-admin").await;
    let rosa = server.enter("rosa", &first).await;
    let seen = server
        .as_user(&rosa, "GET", "/api/settings/customsettings", Value::Null)
        .await;
    let marks: Vec<&str> = seen.body["content"]
        .as_str()
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once("=["))
        .map(|(_, m)| m)
        .collect();
    assert_eq!(marks.len(), 2, "{}", seen.body);

    let (_, first) = server.add(&admin, "tom", "technician").await;
    let tom = server.enter("tom", &first).await;
    for mark in marks {
        let text = format!("Password=[{mark}");
        let label = json!({"template": {"items": [{"kind": "text", "text": text}]}});
        let picture = server.as_user(&tom, "POST", "/api/labels/preview", label).await;
        assert_eq!(picture.status, 400, "{}", picture.body);
        assert!(picture.body["error"].as_str().unwrap().contains("may not see"));
        let record = json!({"serialNumber": "S1", "description": text});
        assert_eq!(server.as_user(&tom, "POST", "/api/machines", record).await.status, 400);
        // Where the password belongs it may stay.
        let record =
            json!({"serialNumber": mark, "variables": [{"name": "AdminPassword", "value": format!("[{mark}")}]});
        let saved = server.as_user(&tom, "POST", "/api/machines", record).await;
        assert_eq!(saved.status, 200, "{}", saved.body);
        assert!(!saved.body.to_string().contains("Geheim"));
    }
    let file = std::fs::read_to_string(server.share.path().join("Control/Machines.xml")).unwrap();
    assert!(file.contains("Geheim-4711"), "{file}");
    // What somebody wrote into a description leaves neither way.
    let record = json!({"serialNumber": "S9", "description": "Password=Geheim-4711"});
    assert_eq!(
        server.as_user(&admin, "POST", "/api/machines", record).await.status,
        200
    );
    let table = |cookie: String| {
        let request = Request::get("/api/machines/export.csv")
            .header("host", LOCAL)
            .header("cookie", cookie);
        let app = server.app.clone();
        async move {
            let response = tower::ServiceExt::oneshot(app, request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            String::from_utf8(to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap()
        }
    };
    assert!(table(admin).await.contains("Geheim-4711"));
    let shown = table(tom).await;
    assert!(shown.contains("S9") && !shown.contains("Geheim"), "{shown}");
}
