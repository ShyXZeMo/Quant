use anyhow::Result;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use quantxzemo::{
    api,
    storage::{Store, database::connect},
};
use serde_json::{Value, json};
use tower::ServiceExt;

const SIGNUP: &str = "/api/auth/register";
const LOGIN: &str = "/api/auth/login";

struct Reply {
    status: StatusCode,
    body: Value,
    cookie: String,
}

async fn request(
    app: &Router,
    path: &str,
    body: Value,
    cookie: &str,
    extra: &[(&str, &str)],
) -> Reply {
    let mut req = Request::builder()
        .method(if body.is_null() { "GET" } else { "POST" })
        .uri(path)
        .header("host", "localhost")
        .header("cookie", cookie)
        .header("content-type", "application/json");
    for (k, v) in extra {
        req = req.header(*k, *v);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let cookie = res
        .headers()
        .get("set-cookie")
        .map(|h| h.to_str().unwrap().to_string())
        .unwrap_or_default();
    let bytes = to_bytes(res.into_body(), 10000).await.unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Reply {
        status,
        body,
        cookie,
    }
}

async fn send(app: &Router, path: &str, body: Value, cookie: &str) -> Reply {
    request(app, path, body, cookie, &[("x-quantxzemo", "1")]).await
}

fn session(response: &Reply) -> &str {
    response.cookie.split(';').next().unwrap()
}

#[tokio::test]
async fn passwords_are_salted_sessions_survive_reopen_and_rotate_on_password_change() -> Result<()>
{
    let root = tempfile::tempdir()?;
    let open = || async {
        Ok::<_, anyhow::Error>(api::router(
            Store::open(root.path()).await?,
            root.path().join("web"),
        ))
    };
    let app = open().await?;
    let info = json!({"username":"  Ａlice_测试  ","password":"secret-pass-1"});
    let first = send(&app, SIGNUP, info.clone(), "").await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(first.body["username"], "Alice_测试");
    assert_eq!(first.body["role"], "editor");
    assert!(first.body["workspace"].as_str().unwrap().starts_with("u-"));
    assert_eq!(first.body["workspace"], first.body["home"]);
    for attr in ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age=43200"] {
        assert!(first.cookie.contains(attr));
    }
    assert!(first.body.get("password").is_none() && first.body.get("token").is_none());
    let clean = json!({"username":"alice_测试","password":"secret-pass-1"});
    assert_eq!(send(&app, SIGNUP, clean.clone(), "").await.status, 409);
    drop(app);
    let app = open().await?;
    assert_eq!(
        send(&app, "/api/me", Value::Null, session(&first))
            .await
            .status,
        200
    );
    let wrong = json!({"username":"alice_测试","password":"wrong-password"});
    let absent = json!({"username":"nobody","password":"wrong-password"});
    let fail = send(&app, LOGIN, wrong, "").await;
    assert_eq!(fail.status, 401);
    assert_eq!(fail.body, send(&app, LOGIN, absent, "").await.body);
    let second = request(
        &app,
        LOGIN,
        clean.clone(),
        "",
        &[("x-quantxzemo", "1"), ("origin", "https://localhost")],
    )
    .await;
    assert!(second.cookie.contains("Secure"));
    assert_ne!(session(&first), session(&second));
    let auth = connect(&root.path().join("auth/accounts.sqlite3"), 1).await?;
    let hash: String = sqlx::query_scalar("SELECT verifier FROM accounts")
        .fetch_one(&auth)
        .await?;
    assert!(hash.starts_with("$argon2id$") && !hash.contains("secret-pass-1"));
    let digests: Vec<String> = sqlx::query_scalar("SELECT digest FROM sessions")
        .fetch_all(&auth)
        .await?;
    assert_eq!(digests.len(), 2);
    assert!(
        digests
            .iter()
            .all(|d| !first.cookie.contains(d) && !second.cookie.contains(d))
    );
    let change = json!({"current":"secret-pass-1","next":"new-password"});
    let update = send(&app, "/api/auth/password", change, session(&first)).await;
    assert_eq!(update.status, 204);
    assert!(update.cookie.contains("Max-Age=0"));
    for res in [&first, &second] {
        assert_eq!(
            send(&app, "/api/me", Value::Null, session(res))
                .await
                .status,
            401
        );
    }
    assert_eq!(send(&app, LOGIN, clean, "").await.status, 401);
    let new = send(
        &app,
        LOGIN,
        json!({"username":"Alice_测试","password":"new-password"}),
        "",
    )
    .await;
    assert_eq!(new.body, first.body);
    sqlx::query("UPDATE sessions SET expires=unixepoch()")
        .execute(&auth)
        .await?;
    assert_eq!(
        send(&app, "/api/me", Value::Null, session(&new))
            .await
            .status,
        401
    );
    Ok(())
}

#[tokio::test]
async fn browser_boundary_rejects_foreign_forms_legacy_keys_and_unowned_data() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Store::open(root.path()).await?;
    sqlx::query("INSERT INTO workspaces(id) VALUES('local')")
        .execute(&db.app)
        .await?;
    let app = api::router(db, root.path().join("web"));
    let info = json!({"username":"local","password":"test-pass"});
    assert_eq!(
        request(&app, SIGNUP, info.clone(), "", &[]).await.status,
        403
    );
    for pair in [
        ("origin", "https://attacker.invalid"),
        ("sec-fetch-site", "cross-site"),
    ] {
        assert_eq!(
            request(
                &app,
                SIGNUP,
                info.clone(),
                "",
                &[("x-quantxzemo", "1"), pair]
            )
            .await
            .status,
            403
        );
    }
    assert_eq!(
        request(
            &app,
            "/api/me",
            Value::Null,
            "",
            &[("authorization", "Bearer old")]
        )
        .await
        .status,
        401
    );
    let mut takeover = info.clone();
    takeover["import_local"] = json!(true);
    assert_eq!(send(&app, SIGNUP, takeover, "").await.status, 403);
    assert_eq!(
        send(&app, "/api/auth/options", Value::Null, "").await.body["import_local"],
        false
    );
    for invalid in [
        json!({"username":"../bad","password":"password"}),
        json!({"username":"ok","password":"123"}),
    ] {
        assert_eq!(send(&app, SIGNUP, invalid, "").await.status, 422);
    }
    let owner = send(&app, SIGNUP, info, "").await;
    assert_eq!(owner.status, 200);
    assert_ne!(owner.body["workspace"], "local");
    assert_eq!(
        request(
            &app,
            "/api/jobs",
            Value::Null,
            session(&owner),
            &[("x-quant-workspace", "local")]
        )
        .await
        .status,
        401
    );
    assert_eq!(
        send(
            &app,
            "/api/auth/spaces",
            json!({"workspace":"local"}),
            session(&owner)
        )
        .await
        .status,
        404
    );
    assert_eq!(
        send(
            &app,
            "/api/auth/shares",
            json!({"username":"local"}),
            session(&owner)
        )
        .await
        .status,
        422
    );
    let mut result = StatusCode::OK;
    for _ in 0..20 {
        result = send(&app, LOGIN, json!({"username":"x","password":"x"}), "")
            .await
            .status;
    }
    assert_eq!(result, 429);
    Ok(())
}
#[tokio::test]
async fn opt_in_account_backup_preserves_ownership_without_any_live_login() -> Result<()> {
    use quantxzemo::storage::backup;
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("original");
    let app = api::router(Store::open(&root).await?, root.join("web"));
    let owner = json!({"username":"账号所有者","password":"not-an-actual-secret"});
    let viewer = json!({"username":"只读账号","password":"fake-password"});
    let first = send(&app, SIGNUP, owner.clone(), "").await;
    let second = send(&app, SIGNUP, viewer.clone(), "").await;
    assert_eq!(first.status, 200);
    assert_eq!(second.status, 200);
    assert_eq!(
        send(
            &app,
            "/api/auth/shares",
            json!({"username":"只读账号"}),
            session(&first)
        )
        .await
        .status,
        204
    );
    let target = dir.path().join("secure-copy");
    let snapshot = backup::snapshot(&root, &target, true).await?;
    assert!(snapshot.files.contains_key("auth/accounts.sqlite3"));
    let restored = dir.path().join("restored");
    backup::restore(&target, &restored).await?;
    let copy = api::router(Store::open(&restored).await?, restored.join("web"));
    for old in [&first, &second] {
        assert_eq!(
            send(&copy, "/api/me", Value::Null, session(old))
                .await
                .status,
            401
        );
    }
    let fresh = send(&copy, LOGIN, owner, "").await;
    assert_eq!(fresh.body, first.body);
    assert_eq!(
        send(&copy, "/api/auth/shares", Value::Null, session(&fresh))
            .await
            .body,
        json!(["只读账号"])
    );
    Ok(())
}

#[tokio::test]
async fn invitation_redemption_is_atomic_and_never_grants_cross_workspace_access() -> Result<()> {
    const CODES: &str = "/api/auth/invitations";
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("site");
    let db = Store::open(&root).await?;
    let app = api::router(db.clone(), root.join("web"));
    let signup = |name: &str, code: &str| json!({"username":name,"password":"testing-only-pass","invite_code":code});
    let root_user = send(&app, SIGNUP, signup("owner", ""), "").await;
    assert_eq!(root_user.body["admin"], true);
    let owner = session(&root_user);
    assert_eq!(
        send(
            &app,
            "/api/auth/registration",
            json!({"required":true}),
            owner
        )
        .await
        .status,
        204
    );
    assert_eq!(
        send(&app, "/api/auth/options", Value::Null, "").await.body["invite_required"],
        true
    );
    assert_eq!(
        send(&app, SIGNUP, signup("guest", ""), "").await.status,
        422
    );
    let code = "Custom-X9-AB";
    let create =
        |code: &str, role: &str, n: u32| json!({"role":role,"code":code,"quota":n,"days":1});
    let issued = send(&app, CODES, create(code, "member", 1), owner).await;
    assert_eq!(issued.body["code"], code);
    assert_eq!(
        send(&app, SIGNUP, signup("owner", code), "").await.status,
        409
    );
    let (a, b) = tokio::join!(
        send(&app, SIGNUP, signup("member1", code), ""),
        send(&app, SIGNUP, signup("member2", code), "")
    );
    let (user, denied) = if a.status == 200 { (a, b) } else { (b, a) };
    assert_eq!(denied.status, 422);
    assert_eq!(user.body["admin"], false);
    assert_eq!(user.body["role"], "editor");
    let member = session(&user);
    assert_eq!(send(&app, CODES, Value::Null, member).await.status, 403);
    assert_eq!(
        send(&app, CODES, create("", "admin", 1), member)
            .await
            .status,
        403
    );
    assert_eq!(
        send(
            &app,
            "/api/auth/registration",
            json!({"required":false}),
            member
        )
        .await
        .status,
        403
    );
    let invites = send(&app, CODES, Value::Null, owner).await.body;
    assert_eq!(invites["items"][0]["state"], "used");
    assert!(!invites.to_string().contains(code));
    assert_eq!(
        send(&app, CODES, create("", "admin", 2), owner)
            .await
            .status,
        422
    );
    let privileged = send(&app, CODES, create("", "admin", 1), owner).await;
    let auth_code = privileged.body["code"].as_str().unwrap();
    let admin = send(&app, SIGNUP, signup("otheradmin", auth_code), "").await;
    assert_eq!(admin.body["admin"], true);
    assert_eq!(
        send(&app, CODES, Value::Null, session(&admin)).await.status,
        200
    );
    assert_eq!(
        send(&app, "/api/auth/spaces", Value::Null, session(&admin))
            .await
            .body
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        send(
            &app,
            "/api/auth/spaces",
            json!({"workspace":user.body["home"]}),
            session(&admin)
        )
        .await
        .status,
        404
    );
    let pending = send(&app, CODES, create("", "member", 1), owner).await;
    let copy = dir.path().join("backup");
    quantxzemo::storage::backup::snapshot(&root, &copy, true).await?;
    let clone = dir.path().join("clone");
    quantxzemo::storage::backup::restore(&copy, &clone).await?;
    let site = api::router(Store::open(&clone).await?, clone.join("web"));
    let after = send(&site, LOGIN, signup("otheradmin", ""), "").await;
    assert_eq!(after.body["admin"], true);
    let list = send(&site, CODES, Value::Null, session(&after)).await.body;
    assert_eq!(list["required"], true);
    assert_eq!(list["items"], json!([]));
    assert_eq!(
        send(
            &site,
            SIGNUP,
            signup("late", pending.body["code"].as_str().unwrap()),
            ""
        )
        .await
        .status,
        422
    );
    Ok(())
}
