//! 接口测试，需要 PostgreSQL。
//!
//! 设置 `TEST_DATABASE_URL`（或 `DATABASE_URL`）后运行，账号要有建库权限。每个测试新建一个
//! `aidock_test_` 开头的临时库，用完删除，不会碰其他库。没有设置时跳过。

use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use aidock_server::settings::Settings;
use aidock_server::{App, EVENTS_PER_MINUTE, LOGINS_PER_MINUTE, auth, connect, router};
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection, PgConnection, PgPool};
use tower::ServiceExt;

const USER: &str = "tester";
const PASSWORD: &str = "only-for-tests-123";

struct Server {
    router: Router,
    pool: PgPool,
    catalog_dir: tempfile::TempDir,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|_| panic!("{} 不是 JSON：{:?}", self.status, self.text()))
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", |v| v.to_str().unwrap())
    }
    #[track_caller]
    fn expect(self, status: u16) -> Reply {
        assert_eq!(self.status.as_u16(), status, "{}", self.text());
        self
    }
}

/// 登录后的会话。
#[derive(Clone, Default)]
struct Session {
    cookie: String,
    csrf: String,
}

impl Server {
    async fn send(&self, req: Request<Body>) -> Reply {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let (parts, body) = res.into_parts();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: body.collect().await.unwrap().to_bytes().to_vec(),
        }
    }

    async fn get(&self, path: &str) -> Reply {
        self.send(request(Method::GET, path, "1.1.1.1", Body::empty()))
            .await
    }

    async fn post(&self, path: &str, ip: &str, body: &Value) -> Reply {
        self.send(json_request(Method::POST, path, ip, body)).await
    }

    async fn login(&self, ip: &str, username: &str, password: &str) -> Reply {
        let body = json!({ "username": username, "password": password });
        self.post("/admin/api/login", ip, &body).await
    }

    async fn session(&self) -> Session {
        // 每次用不同的 IP，不受按 IP 限流影响
        static N: AtomicU8 = AtomicU8::new(1);
        let ip = format!("9.9.9.{}", N.fetch_add(1, Ordering::Relaxed));
        let r = self.login(&ip, USER, PASSWORD).await.expect(200);
        let cookie = r
            .header("set-cookie")
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let csrf = r.json()["csrf_token"].as_str().unwrap().to_string();
        Session { cookie, csrf }
    }

    async fn admin(&self, s: &Session, method: Method, path: &str, body: Option<Value>) -> Reply {
        let path = format!("/admin/api{path}");
        let mut req = match &body {
            Some(b) => json_request(method, &path, "1.1.1.1", b),
            None => request(method, &path, "1.1.1.1", Body::empty()),
        };
        s.sign(&mut req);
        self.send(req).await
    }

    async fn upload(&self, s: &Session, bytes: Vec<u8>) -> Reply {
        let mut req = request(Method::POST, "/admin/api/images", "1.1.1.1", bytes.into());
        s.sign(&mut req);
        self.send(req).await
    }

    fn write_catalog(&self, expires_at: i64) -> String {
        let payload = json!({
            "schema": 1, "version": 7, "issued_at": 1, "expires_at": expires_at,
            "recipes": [
                { "id": "chatgpt", "name": "ChatGPT", "category": "chat", "future_field": 1 },
                { "id": "codex", "name": "Codex", "category": "coding" },
            ],
        });
        // 故意用不常见的空白和字段顺序，确认服务端没有重新生成 JSON
        let text = format!(
            "{{ \"signature\":\"c2ln\",\n\t\"payload\": {},  \"key_id\":\"test\" }}\n",
            json!(payload.to_string())
        );
        std::fs::write(self.catalog_dir.path().join("catalog.json"), &text).unwrap();
        text
    }
}

impl Session {
    fn sign(&self, req: &mut Request<Body>) {
        let h = req.headers_mut();
        h.insert(header::COOKIE, self.cookie.parse().unwrap());
        h.insert("x-csrf-token", self.csrf.parse().unwrap());
    }
}

fn request(method: Method, path: &str, ip: &str, body: Body) -> Request<Body> {
    let peer: SocketAddr = format!("{ip}:1234").parse().unwrap();
    Request::builder()
        .method(method)
        .uri(path)
        .extension(ConnectInfo(peer))
        .body(body)
        .unwrap()
}

fn json_request(method: Method, path: &str, ip: &str, body: &Value) -> Request<Body> {
    let mut req = request(method, path, ip, body.to_string().into());
    req.headers_mut()
        .insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    req
}

fn now() -> i64 {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    d.as_secs() as i64
}

/// 建好临时库后运行测试；没有数据库时打印说明并跳过。
async fn with_server(test: impl AsyncFnOnce(&Server)) {
    let Some(base) = ["TEST_DATABASE_URL", "DATABASE_URL"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
    else {
        // 直接写 stderr：eprintln! 的内容在测试通过时不会显示
        let name = std::thread::current().name().unwrap_or("").to_string();
        let msg = format!("跳过 {name}：没有设置 TEST_DATABASE_URL\n");
        let _ = std::io::stderr().write_all(msg.as_bytes());
        return;
    };
    let mut db = PgConnection::connect(&base)
        .await
        .expect("连接测试数据库失败");
    let name = format!("aidock_test_{:016x}", rand::random::<u64>());
    sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&mut db)
        .await
        .unwrap();
    let mut url = base.clone();
    let end = base.find('?').unwrap_or(base.len());
    let start = base[..end].rfind('/').unwrap() + 1;
    url.replace_range(start..end, &name);

    let pool = connect(&url).await.unwrap();
    auth::create_admin(&pool, USER, PASSWORD.into())
        .await
        .unwrap();
    let catalog_dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        database_url: url,
        listen: "127.0.0.1:0".parse().unwrap(),
        public_url: "https://api.example.com".into(),
        catalog_dir: catalog_dir.path().into(),
        trusted_proxies: vec!["10.0.0.0/8".parse().unwrap()],
    };
    let app = App::new(pool.clone(), settings).await.unwrap();
    let server = Server {
        router: router(Arc::new(app)),
        pool,
        catalog_dir,
    };
    test(&server).await;
    server.pool.close().await;
    sqlx::query(AssertSqlSafe(format!("DROP DATABASE {name} WITH (FORCE)")))
        .execute(&mut db)
        .await
        .unwrap();
}

/// 1×1 的 PNG。
fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(1, 1)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

// ---- 登录与会话 ----

#[tokio::test]
async fn admin_api_requires_login() {
    with_server(async |s| {
        for (method, path) in [
            (Method::GET, "/me"),
            (Method::POST, "/logout"),
            (Method::POST, "/password"),
            (Method::GET, "/overview"),
            (Method::GET, "/stats"),
            (Method::GET, "/audit"),
            (Method::GET, "/support"),
            (Method::PUT, "/support"),
            (Method::GET, "/groups"),
            (Method::POST, "/groups"),
            (Method::PUT, "/groups/1"),
            (Method::DELETE, "/groups/1"),
            (Method::GET, "/tools"),
            (Method::PUT, "/tools"),
            (Method::GET, "/releases"),
            (Method::POST, "/releases"),
            (Method::PATCH, "/releases/1"),
            (Method::DELETE, "/releases/1"),
            (Method::POST, "/images"),
        ] {
            let fake = Session {
                cookie: "__Host-aidock_admin=0000".into(),
                csrf: "0000".into(),
            };
            for session in [Session::default(), fake] {
                let r = s.admin(&session, method.clone(), path, None).await;
                assert_eq!(r.status, 401, "{method} {path}");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn login_sets_a_safe_cookie_and_logout_ends_the_session() {
    with_server(async |s| {
        let r = s.login("1.1.1.1", USER, PASSWORD).await.expect(200);
        let cookie = r.header("set-cookie");
        for attr in ["HttpOnly", "Secure", "SameSite=Strict", "Path=/"] {
            assert!(cookie.contains(attr), "{cookie}");
        }
        assert_eq!(r.header("cache-control"), "no-store");

        let session = s.session().await;
        let me = s
            .admin(&session, Method::GET, "/me", None)
            .await
            .expect(200);
        assert_eq!(me.json()["username"], USER);
        assert_eq!(me.json()["csrf_token"], session.csrf.as_str());

        s.admin(&session, Method::POST, "/logout", None)
            .await
            .expect(204);
        s.admin(&session, Method::GET, "/me", None)
            .await
            .expect(401);

        // 过期的会话
        let session = s.session().await;
        sqlx::query("UPDATE sessions SET expires_at = now()")
            .execute(&s.pool)
            .await
            .unwrap();
        s.admin(&session, Method::GET, "/me", None)
            .await
            .expect(401);

        // 数据库里没有明文令牌和密码
        let hash: String = sqlx::query_scalar("SELECT password_hash FROM admins")
            .fetch_one(&s.pool)
            .await
            .unwrap();
        assert!(hash.starts_with("$argon2id$"), "{hash}");
    })
    .await;
}

#[tokio::test]
async fn csrf_token_is_required_for_changes() {
    with_server(async |s| {
        let good = s.session().await;
        let mut bad = good.clone();
        let other = s.session().await;
        for token in ["", "wrong", other.csrf.as_str()] {
            bad.csrf = token.into();
            let r = s
                .admin(&bad, Method::PUT, "/support", Some(json!({})))
                .await
                .expect(403);
            assert_eq!(r.json()["error"], "csrf");
            // 只读请求不需要
            s.admin(&bad, Method::GET, "/support", None)
                .await
                .expect(200);
        }
        s.admin(&good, Method::PUT, "/support", Some(json!({})))
            .await
            .expect(200);

        // 登录接口不接受跨站表单能发出的类型
        let body = json!({ "username": USER, "password": PASSWORD }).to_string();
        let mut req = request(Method::POST, "/admin/api/login", "1.1.1.1", body.into());
        req.headers_mut()
            .insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
        s.send(req).await.expect(415);
    })
    .await;
}

#[tokio::test]
async fn login_locks_after_repeated_failures() {
    with_server(async |s| {
        let ip = |n: usize| format!("2.2.2.{n}");
        // 存在和不存在的用户名，返回内容完全一样
        for name in [USER, "nobody"] {
            for n in 0..5 {
                let r = s.login(&ip(n), name, "wrong").await.expect(401);
                assert_eq!(r.json()["error"], "bad_login");
            }
            // 锁定后密码正确也不行，换 IP 也不行
            let r = s.login(&ip(9), name, PASSWORD).await.expect(429);
            assert_eq!(r.json()["error"], "locked");
        }
        let locked: i64 =
            sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'login.locked'")
                .fetch_one(&s.pool)
                .await
                .unwrap();
        assert_eq!(locked, 2);

        // 继续尝试不会延长锁定时间；到时间后自动解锁
        sqlx::query("UPDATE login_failures SET updated_at = updated_at - interval '16 minutes'")
            .execute(&s.pool)
            .await
            .unwrap();
        s.login(&ip(10), USER, "wrong").await.expect(401);
        s.login(&ip(10), USER, PASSWORD).await.expect(200);
        // 成功后重新计数
        for n in 0..5 {
            s.login(&ip(20 + n), USER, "wrong").await.expect(401);
        }
        s.login(&ip(30), USER, PASSWORD).await.expect(429);

        // 重置密码会解锁
        let new = "another-test-password";
        auth::reset_password(&s.pool, new.into()).await.unwrap();
        s.login(&ip(31), USER, PASSWORD).await.expect(401);
        s.login(&ip(31), USER, new).await.expect(200);
    })
    .await;
}

#[tokio::test]
async fn parallel_guesses_cannot_bypass_the_lock() {
    with_server(async |s| {
        let mut set = tokio::task::JoinSet::new();
        for n in 0..20 {
            let router = s.router.clone();
            let body = json!({ "username": USER, "password": "wrong" });
            let req = json_request(
                Method::POST,
                "/admin/api/login",
                &format!("3.3.3.{n}"),
                &body,
            );
            set.spawn(async move { router.oneshot(req).await.unwrap().status().as_u16() });
        }
        let all = set.join_all().await;
        assert_eq!(all.iter().filter(|s| **s == 401).count(), 5, "{all:?}");
        assert_eq!(all.iter().filter(|s| **s == 429).count(), 15, "{all:?}");
    })
    .await;
}

#[tokio::test]
async fn login_is_rate_limited_per_ip() {
    with_server(async |s| {
        for n in 0..LOGINS_PER_MINUTE {
            s.login("4.4.4.4", &format!("user{n}"), "wrong")
                .await
                .expect(401);
        }
        let r = s.login("4.4.4.4", USER, PASSWORD).await.expect(429);
        assert_eq!(r.json()["error"], "rate_limited");
        s.login("4.4.4.5", USER, PASSWORD).await.expect(200);
    })
    .await;
}

#[tokio::test]
async fn changing_password_ends_other_sessions() {
    with_server(async |s| {
        let (a, b) = (s.session().await, s.session().await);
        let change = |current: &str, new: &str| Some(json!({ "current": current, "new": new }));
        let new = "a-new-test-password";
        s.admin(&a, Method::POST, "/password", change("wrong", new))
            .await
            .expect(400);
        s.admin(&a, Method::POST, "/password", change(PASSWORD, "short"))
            .await
            .expect(400);
        s.admin(&a, Method::POST, "/password", change(PASSWORD, new))
            .await
            .expect(204);
        s.admin(&a, Method::GET, "/me", None).await.expect(200);
        s.admin(&b, Method::GET, "/me", None).await.expect(401);
        s.login("5.5.5.5", USER, PASSWORD).await.expect(401);
        s.login("5.5.5.5", USER, new).await.expect(200);
    })
    .await;
}

#[tokio::test]
async fn only_one_admin_and_no_weak_password() {
    with_server(async |s| {
        assert!(
            auth::create_admin(&s.pool, "second", PASSWORD.into())
                .await
                .is_err()
        );
        sqlx::query("DELETE FROM admins")
            .execute(&s.pool)
            .await
            .unwrap();
        for weak in ["", "short"] {
            assert!(
                auth::create_admin(&s.pool, USER, weak.into())
                    .await
                    .is_err()
            );
        }
    })
    .await;
}

// ---- 客服、交流群、工具 ----

#[tokio::test]
async fn support_is_published_with_etag() {
    with_server(async |s| {
        let empty = s.get("/api/v1/config").await.expect(200);
        assert_eq!(
            empty.json(),
            json!({ "support": {}, "groups": [], "tools": [] })
        );
        assert_eq!(empty.header("cache-control"), "public, max-age=60");

        let a = s.session().await;
        let image = s.upload(&a, png()).await.expect(201).json();
        let input = json!({
            "wechat": " example-wechat ", "wechat_qr": image["id"], "phone": "",
            "hours": "工作日 9:00-18:00", "wecom_url": "https://work.weixin.qq.com/kfid/example"
        });
        let saved = s
            .admin(&a, Method::PUT, "/support", Some(input))
            .await
            .expect(200)
            .json();
        assert_eq!(saved["wechat_qr"], image["id"]);

        let r = s.get("/api/v1/config").await.expect(200);
        assert_eq!(
            r.json()["support"],
            json!({
                "wechat": "example-wechat", "wechat_qr_url": image["url"],
                "hours": "工作日 9:00-18:00", "wecom_url": "https://work.weixin.qq.com/kfid/example"
            })
        );
        assert_ne!(r.header("etag"), empty.header("etag"));

        let etag = r.header("etag").to_string();
        for (value, status) in [
            (etag.clone(), 304),
            (format!("W/{etag}"), 304),
            (format!("\"x\", {etag}"), 304),
            ("\"x\"".into(), 200),
        ] {
            let mut req = request(Method::GET, "/api/v1/config", "1.1.1.1", Body::empty());
            req.headers_mut()
                .insert(header::IF_NONE_MATCH, value.parse().unwrap());
            s.send(req).await.expect(status);
        }

        for bad in [
            json!({ "wecom_url": "javascript:alert(1)" }),
            json!({ "wechat": "x".repeat(65) }),
            json!({ "wechat_qr": "missing.png" }),
            json!({ "weixin": "写错的字段名" }),
        ] {
            s.admin(&a, Method::PUT, "/support", Some(bad))
                .await
                .expect(400);
        }
    })
    .await;
}

#[tokio::test]
async fn groups_crud_and_expired_qr_is_hidden() {
    with_server(async |s| {
        let a = s.session().await;
        s.write_catalog(now() + 90 * 86400);
        let image = s.upload(&a, png()).await.expect(201).json();
        let group = |name: &str, sort: i32, kind: &str, expires_at: Option<i64>| {
            json!({
                "name": name, "number": "10000", "platforms": ["macos", "windows"], "sort": sort,
                "qr": { "kind": kind, "image": image["id"], "expires_at": expires_at }
            })
        };
        // 普通群二维码必须填过期时间，数据库也有约束兜底
        for bad in [
            group("群", 0, "group", None),
            group("群", 0, "unknown", None),
            group("群", 0, "hologram", None),
            group("  ", 0, "wecom", None),
            group("群", 0, "group", Some(i64::MAX)),
            json!({ "name": "群", "platforms": [] }),
            json!({ "name": "群", "platforms": ["linux"] }),
        ] {
            s.admin(&a, Method::POST, "/groups", Some(bad))
                .await
                .expect(400);
        }

        let mut ids = Vec::new();
        for g in [
            group("还有五天", 3, "group", Some(now() + 5 * 86400)),
            group("明天到期", 2, "group", Some(now() + 86400)),
            group("已过期", 1, "group", Some(now() - 1)),
            group("活码", 0, "wecom", None),
            json!({ "name": "只有群号", "number": "20000", "platforms": ["windows"], "sort": 9 }),
        ] {
            let r = s
                .admin(&a, Method::POST, "/groups", Some(g))
                .await
                .expect(201);
            ids.push(r.json()["id"].as_i64().unwrap());
        }

        let shown = |v: &Value| -> Vec<(String, bool)> {
            let groups = v["groups"].as_array().unwrap();
            groups
                .iter()
                .map(|g| (g["name"].as_str().unwrap().into(), g.get("qr").is_some()))
                .collect()
        };
        let config = s.get("/api/v1/config").await.expect(200).json();
        assert_eq!(
            shown(&config),
            [
                ("活码".into(), true),
                ("已过期".into(), false),
                ("明天到期".into(), true),
                ("还有五天".into(), true),
                ("只有群号".into(), false),
            ]
        );
        assert_eq!(config["groups"][0]["qr"]["image_url"], image["url"]);
        assert_eq!(config["groups"][4]["platforms"], json!(["windows"]));

        // 后台仍能看到过期的二维码，并给出状态和提醒
        let list = s
            .admin(&a, Method::GET, "/groups", None)
            .await
            .expect(200)
            .json();
        let status: Vec<&Value> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|g| &g["qr_status"])
            .collect();
        assert_eq!(
            status,
            [
                &json!("ok"),
                &json!("expired"),
                &json!("expiring"),
                &json!("ok"),
                &Value::Null
            ]
        );
        let overview = s
            .admin(&a, Method::GET, "/overview", None)
            .await
            .expect(200)
            .json();
        let kinds: Vec<_> = overview["reminders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["kind"].as_str().unwrap(), r["name"].as_str().unwrap()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("group-qr-expired", "已过期"),
                ("group-qr-expiring", "明天到期")
            ]
        );

        // 换一张新的二维码后重新显示；快到期时缓存时间变短
        let path = format!("/groups/{}", ids[2]);
        s.admin(
            &a,
            Method::PUT,
            &path,
            Some(group("换新码", 1, "group", Some(now() + 20))),
        )
        .await
        .expect(204);
        let r = s.get("/api/v1/config").await.expect(200);
        assert_eq!(shown(&r.json())[1], ("换新码".into(), true));
        let max_age: i64 = r
            .header("cache-control")
            .strip_prefix("public, max-age=")
            .unwrap()
            .parse()
            .unwrap();
        assert!((1..=20).contains(&max_age), "{max_age}");

        s.admin(&a, Method::DELETE, &path, None).await.expect(204);
        s.admin(&a, Method::DELETE, &path, None).await.expect(404);
        let gone = group("x", 0, "wecom", None);
        s.admin(&a, Method::PUT, &path, Some(gone))
            .await
            .expect(404);
        let config = s.get("/api/v1/config").await.expect(200).json();
        assert_eq!(config["groups"].as_array().unwrap().len(), 4);

        // 操作都有日志
        let log = s
            .admin(&a, Method::GET, "/audit", None)
            .await
            .expect(200)
            .json();
        let actions: Vec<&str> = log
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["action"].as_str().unwrap())
            .collect();
        assert_eq!(actions[..2], ["group.delete", "group.update"]);
        assert_eq!(log[0]["actor"], USER);
        assert_eq!(log[0]["detail"]["name"], "换新码");
        let oldest = log.as_array().unwrap().last().unwrap()["id"].as_i64();
        let page = s
            .admin(
                &a,
                Method::GET,
                &format!("/audit?before={}", oldest.unwrap()),
                None,
            )
            .await;
        assert_eq!(page.expect(200).json(), json!([]));
    })
    .await;
}

#[tokio::test]
async fn tools_follow_catalog_and_saved_order() {
    with_server(async |s| {
        let a = s.session().await;
        s.write_catalog(now() + 86400);
        let ids = |v: Value| -> Vec<String> {
            let tools = v.as_array().unwrap();
            tools
                .iter()
                .map(|t| t["id"].as_str().unwrap().into())
                .collect()
        };
        // 没有设置过的工具取默认值
        let list = s
            .admin(&a, Method::GET, "/tools", None)
            .await
            .expect(200)
            .json();
        assert_eq!(
            list[0],
            json!({
                "id": "chatgpt", "enabled": true, "featured": false, "category": null,
                "name": "ChatGPT", "catalog_category": "chat"
            })
        );

        let input = json!([
            { "id": "codex", "enabled": true, "featured": true, "category": "office" },
            { "id": "old-tool", "enabled": false, "featured": false },
        ]);
        s.admin(&a, Method::PUT, "/tools", Some(input))
            .await
            .expect(204);
        let list = s.admin(&a, Method::GET, "/tools", None).await.json();
        assert_eq!(list[1]["name"], Value::Null);
        assert_eq!(ids(list), ["codex", "old-tool", "chatgpt"]);
        let config = s.get("/api/v1/config").await.json();
        assert_eq!(
            config["tools"],
            json!([
                { "id": "codex", "enabled": true, "sort": 0, "featured": true, "category": "office" },
                { "id": "old-tool", "enabled": false, "sort": 1, "featured": false },
            ])
        );

        let tool = json!({ "id": "a", "enabled": true, "featured": false });
        for bad in [
            json!([tool, tool]),
            json!([{ "id": "../x", "enabled": true, "featured": false }]),
            json!([{ "id": "a", "enabled": true, "featured": false, "category": "video" }]),
        ] {
            s.admin(&a, Method::PUT, "/tools", Some(bad))
                .await
                .expect(400);
        }
        let list = s.admin(&a, Method::GET, "/tools", None).await.json();
        assert_eq!(ids(list).len(), 3);
    })
    .await;
}

#[tokio::test]
async fn catalog_is_served_byte_for_byte() {
    with_server(async |s| {
        let r = s.get("/api/v1/catalog").await.expect(503);
        assert_eq!(r.json()["error"], "catalog_unavailable");

        let text = s.write_catalog(now() + 86400);
        let r = s.get("/api/v1/catalog").await.expect(200);
        assert_eq!(r.body, text.as_bytes());
        assert_eq!(r.header("cache-control"), "public, max-age=60");
        let mut req = request(Method::GET, "/api/v1/catalog", "1.1.1.1", Body::empty());
        req.headers_mut()
            .insert(header::IF_NONE_MATCH, r.header("etag").parse().unwrap());
        s.send(req).await.expect(304);

        // 换文件后不用重启；新文件损坏时继续用上一份
        let text = s.write_catalog(now() + 100_000_000);
        assert_eq!(s.get("/api/v1/catalog").await.body, text.as_bytes());
        std::fs::write(s.catalog_dir.path().join("catalog.json"), "{").unwrap();
        assert_eq!(s.get("/api/v1/catalog").await.body, text.as_bytes());

        let a = s.session().await;
        s.write_catalog(now() + 3600);
        let r = s.admin(&a, Method::GET, "/overview", None).await.json();
        assert_eq!(r["reminders"][0]["kind"], "catalog-expiring");
        assert_eq!(r["catalog"]["version"], 7);
        assert_eq!(r["catalog"].get("tools"), None);
    })
    .await;
}

// ---- 版本 ----

#[tokio::test]
async fn release_switches() {
    with_server(async |s| {
        let a = s.session().await;
        let new = |version: &str| {
            let package = |f: &str| json!({ "url": format!("https://dl.example.com/v{version}/{f}"), "signature": "sig" });
            // 与 cargo xtask release-manifest 生成的 latest.json 一致
            json!({ "version": version, "notes": "修复问题", "platforms": {
                "darwin-aarch64": package("AIDock.app.tar.gz"),
                "darwin-x86_64": package("AIDock.app.tar.gz"),
                "windows-x86_64": package("setup.exe"),
            }})
        };
        let query = |current: &str, more: &str| {
            format!("/api/v1/releases/latest?target=windows&arch=x86_64&current_version={current}{more}")
        };
        let create = async |body| s.admin(&a, Method::POST, "/releases", Some(body)).await;
        let edit = async |id: &Value, body| {
            s.admin(&a, Method::PATCH, &format!("/releases/{id}"), Some(body))
                .await
        };

        let first = create(new("0.2.0")).await.expect(201).json();
        create(new("0.2.0")).await.expect(409);
        // 登记后还没有发布
        let r = s.get(&query("0.1.0", "")).await.expect(204);
        assert_eq!(r.header("cache-control"), "public, max-age=60");

        edit(&first["id"], json!({ "published": true })).await.expect(200);
        let r = s.get(&query("0.1.0", "")).await.expect(200).json();
        assert_eq!(r["version"], "0.2.0");
        assert_eq!(r["url"], "https://dl.example.com/v0.2.0/setup.exe");
        assert_eq!(r["signature"], "sig");
        assert_eq!(r["notes"], "修复问题");
        assert_eq!(r["mandatory"], false);
        let date = r["pub_date"].as_str().unwrap();
        assert!(date.len() == 20 && date.ends_with('Z') && date.contains('T'), "{date}");
        s.get(&query("0.2.0", "")).await.expect(204);
        s.get(&query("0.3.0", "")).await.expect(204);
        s.get("/api/v1/releases/latest?target=linux&arch=x86_64&current_version=0.1.0")
            .await
            .expect(204);

        // 灰度 30%：正好 30 个桶能看到新版本，其余的仍然是上一个版本
        let second = create(new("0.3.0")).await.expect(201).json();
        edit(&second["id"], json!({ "published": true, "rollout_percent": 30 }))
            .await
            .expect(200);
        let mut newer = 0;
        for b in 0..100 {
            let r = s.get(&query("0.1.0", &format!("&bucket={b}"))).await.expect(200);
            newer += i32::from(r.json()["version"] == "0.3.0");
        }
        assert_eq!(newer, 30);
        let r = s.get(&query("0.1.0", "")).await.json();
        assert_eq!(r["version"], "0.2.0");

        // 强制更新
        edit(&second["id"], json!({ "rollout_percent": 100, "mandatory": true }))
            .await
            .expect(200);
        let r = s.get(&query("0.1.0", "")).await.json();
        assert_eq!((&r["version"], &r["mandatory"]), (&json!("0.3.0"), &json!(true)));

        // 下线后回到上一个版本；发布中的不能删除
        let path = format!("/releases/{}", second["id"]);
        s.admin(&a, Method::DELETE, &path, None).await.expect(409);
        edit(&second["id"], json!({ "published": false })).await.expect(200);
        let r = s.get(&query("0.1.0", "")).await.json();
        assert_eq!((&r["version"], &r["mandatory"]), (&json!("0.2.0"), &json!(false)));
        s.admin(&a, Method::DELETE, &path, None).await.expect(204);
        edit(&second["id"], json!({ "published": true })).await.expect(404);

        for bad in [
            edit(&first["id"], json!({ "rollout_percent": 101 })).await,
            edit(&first["id"], json!({ "version": "9.9.9" })).await,
            s.get(&query("abc", "")).await,
            s.get(&query("0.1.0", "&bucket=100")).await,
            s.get("/api/v1/releases/latest").await,
            create(json!({ "version": "1.0", "platforms": {} })).await,
            create(json!({ "version": "1.0.0", "platforms": {} })).await,
            create(json!({ "version": "1.0.0", "platforms": { "linux-x86_64": { "url": "https://a.com", "signature": "s" } } })).await,
            create(json!({ "version": "1.0.0", "platforms": { "windows-x86_64": { "url": "http://a.com", "signature": "s" } } })).await,
            create(json!({ "version": "1.0.0", "platforms": { "windows-x86_64": { "url": "https://a.com", "signature": "" } } })).await,
        ] {
            bad.expect(400);
        }
        let list = s.admin(&a, Method::GET, "/releases", None).await.json();
        assert_eq!(list.as_array().unwrap().len(), 1);
    })
    .await;
}

// ---- 统计 ----

fn event(more: Value) -> Value {
    let mut e = json!({
        "tool_id": "chatgpt", "action": "install", "result": "success",
        "platform": "windows", "app_version": "0.1.0"
    });
    e.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    e
}

#[tokio::test]
async fn events_accept_only_known_fields() {
    with_server(async |s| {
        s.write_catalog(now() + 86400);
        let send = async |more| s.post("/api/v1/events", "6.6.6.6", &event(more)).await;
        for bad in [
            json!({ "ip": "1.2.3.4" }),
            json!({ "device_id": "x" }),
            json!({ "tool_id": "not-in-catalog" }),
            json!({ "tool_id": "x'; DROP TABLE admins;--" }),
            json!({ "action": "open" }),
            json!({ "result": "failure" }),
            json!({ "result": "failure", "error_kind": "C:\\Users\\someone" }),
            json!({ "error_kind": "network" }),
            json!({ "platform": "linux" }),
            json!({ "app_version": "latest" }),
        ] {
            send(bad.clone()).await.expect(400);
        }
        send(json!({ "tool_id": "x".repeat(2000) })).await.expect(413);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM install_stats")
            .fetch_one(&s.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);

        for _ in 0..3 {
            send(json!({})).await.expect(204);
        }
        send(json!({ "result": "cancelled" })).await.expect(204);
        send(json!({ "action": "uninstall" })).await.expect(204);
        let fail = json!({ "tool_id": "codex", "result": "failure", "error_kind": "network" });
        send(fail).await.expect(204);

        // 只有计数，没有 IP 等信息
        let (rows, total): (i64, i64) =
            sqlx::query_as("SELECT count(*), sum(count)::bigint FROM install_stats")
                .fetch_one(&s.pool)
                .await
                .unwrap();
        assert_eq!((rows, total), (4, 6));
        let dump: Vec<String> = sqlx::query_scalar("SELECT s::text FROM install_stats s")
            .fetch_all(&s.pool)
            .await
            .unwrap();
        assert!(dump.iter().all(|r| !r.contains("6.6.6.6")));

        let a = s.session().await;
        let r = s
            .admin(&a, Method::GET, "/stats?days=7", None)
            .await
            .expect(200)
            .json();
        assert_eq!(
            r["total"],
            json!({ "success": 3, "failure": 1, "cancelled": 1 })
        );
        assert_eq!(
            r["tools"][0],
            json!({ "tool_id": "chatgpt", "success": 3, "failure": 0, "cancelled": 1 })
        );
        assert_eq!(
            r["failures"],
            json!([{ "tool_id": "codex", "error_kind": "network", "platform": "windows", "count": 1 }])
        );
        assert_eq!(r["daily"][0]["success"], 3);
        let r = s
            .admin(&a, Method::GET, "/stats?action=uninstall", None)
            .await
            .json();
        assert_eq!(r["total"]["success"], 1);

        // 不在统计范围内的旧数据
        sqlx::query("UPDATE install_stats SET day = day - 7")
            .execute(&s.pool)
            .await
            .unwrap();
        let r = s.admin(&a, Method::GET, "/stats?days=7", None).await;
        assert_eq!(r.json()["total"]["success"], 0);
    })
    .await;
}

#[tokio::test]
async fn events_are_rate_limited_by_real_ip() {
    with_server(async |s| {
        // 经过受信任的代理
        let via_proxy = async |xff: &str| {
            let mut req = json_request(
                Method::POST,
                "/api/v1/events",
                "10.0.0.1",
                &event(json!({})),
            );
            req.headers_mut()
                .insert("x-forwarded-for", xff.parse().unwrap());
            s.send(req).await.status.as_u16()
        };
        for n in 0..EVENTS_PER_MINUTE {
            // 伪造左边的地址没有用
            assert_eq!(via_proxy(&format!("8.8.8.{n}, 7.7.7.7")).await, 204);
        }
        assert_eq!(via_proxy("7.7.7.7").await, 429);
        assert_eq!(via_proxy("7.7.7.8").await, 204);

        // 直接访问时伪造也没有用；无效请求同样计数
        for n in 0..=EVENTS_PER_MINUTE {
            let mut req = json_request(Method::POST, "/api/v1/events", "6.6.6.6", &json!({}));
            req.headers_mut()
                .insert("x-forwarded-for", format!("8.8.8.{n}").parse().unwrap());
            let expected = if n < EVENTS_PER_MINUTE { 400 } else { 429 };
            s.send(req).await.expect(expected);
        }
    })
    .await;
}

// ---- 图片 ----

#[tokio::test]
async fn upload_checks_real_type_and_size() {
    with_server(async |s| {
        let a = s.session().await;
        let r = s.upload(&a, png()).await.expect(201).json();
        let id = r["id"].as_str().unwrap();
        assert_eq!(
            r["url"],
            format!("https://api.example.com/api/v1/images/{id}")
        );
        // 重复上传得到同一个 id
        assert_eq!(s.upload(&a, png()).await.expect(201).json()["id"], id);

        let r = s.get(&format!("/api/v1/images/{id}")).await.expect(200);
        assert_eq!(r.body, png());
        assert_eq!(r.header("content-type"), "image/png");
        assert_eq!(r.header("x-content-type-options"), "nosniff");
        assert!(r.header("cache-control").contains("immutable"));

        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>";
        s.upload(&a, svg.to_vec()).await.expect(400);
        s.upload(&a, b"<html></html>".to_vec()).await.expect(400);
        s.upload(&a, png()[..20].to_vec()).await.expect(400);
        s.upload(&a, vec![0; 1024 * 1024 + 1]).await.expect(413);
        s.get("/api/v1/images/missing.png").await.expect(404);
        s.get("/api/v1/images/missing.svg").await.expect(404);
    })
    .await;
}
