use super::*;
use axum::{
    Router,
    extract::ConnectInfo,
    routing::{get, post},
};
use futures_util::StreamExt;
use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const COMPUTER: &str = "dbb88f69-0da5-444f-a10c-9c17afcd48e0";

fn enrollment() -> jc::Connection {
    jc::Connection {
        computer_id: COMPUTER.into(),
        account_id: "org".into(),
        user_id: "owner".into(),
        enabled: true,
        sessions_only: true,
        ..Default::default()
    }
}

fn fleet() -> Value {
    json!({"user":{"id":"owner","name":"Ace"},"accounts":[{"id":"org","computers":[
        {"id":COMPUTER,"ownerId":"owner","enabled":true,"sessionsOnly":true}
    ]}]})
}

#[test]
fn access_is_scoped_to_the_enrollment_and_filtered_account_list() {
    let mut c = enrollment();
    assert_eq!(permitted(&fleet(), &c).as_deref(), Some("Ace"));
    for path in [
        "/accounts/0/id",
        "/accounts/0/computers/0/id",
        "/accounts/0/computers/0/enabled",
        "/accounts/0/computers/0/ownerId",
        "/user/id",
    ] {
        let mut wrong = fleet();
        *wrong.pointer_mut(path).unwrap() = json!("another");
        assert!(permitted(&wrong, &c).is_none(), "{path}");
    }
    let mut managed = fleet();
    managed["user"]["id"] = json!("admin");
    managed["accounts"][0]["computers"][0]["sessionsOnly"] = json!(false);
    assert!(permitted(&managed, &c).is_none());
    c.sessions_only = false;
    assert!(permitted(&managed, &c).is_some());
    managed["accounts"][0]["computers"] = json!([]);
    assert!(permitted(&managed, &c).is_none());
}

#[test]
fn no_pairing_secrets_in_account_updates() {
    let mut hello =
        json!({"server":{"urls":[{"url":"?token=secret"}]},"hosts":[{"id":"a","token":"secret"}]});
    strip_pairing(&mut hello);
    assert!(!hello.to_string().contains("secret"));
    assert_eq!(hello["hosts"][0]["id"], "a");
    for path in [
        "/api/jsh/login",
        "/api/jsh/logout",
        "/api/justconnect/enable",
        "/api/hosts",
        "/mcp",
        "/api/mod/tasks",
    ] {
        assert!(!allowed(path), "{path}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browser_approval_cookie_http_socket_and_sign_out() {
    let account = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", account.local_addr().unwrap());
    let approval = format!("{origin}/connect?code=ABCD");
    let revoked = Arc::new(AtomicBool::new(false));
    let signal = revoked.clone();
    let api = Router::new()
        .route("/api/connect/v1/device",post(async move |Json(body):Json<Value>|{
            assert_eq!(body["client"], "Bro web");
            Json(json!({"user_code":"ABCD","device_code":"private-code","interval":1,"expires_in":50,
                "verification_uri":approval,"verification_uri_complete":approval}))
        }))
        .route("/api/connect/v1/token",post(async |Json(body):Json<Value>| {
            assert_eq!(body["device_code"], "private-code");
            Json(json!({"token":"browser-secret","account":{}}))
        }))
        .route("/api/justconnect/v1/fleet",get(async |headers:HeaderMap|{
            assert_eq!(headers[header::AUTHORIZATION],"Bearer browser-secret");
            Json(fleet())
        }))
        .route("/api/connect/v1/revoke",post(async move |headers:HeaderMap| {
            assert_eq!(headers[header::AUTHORIZATION],"Bearer browser-secret");
            signal.store(true, Ordering::SeqCst);
            Json(json!({}))
        }));
    tokio::spawn(async move { axum::serve(account, api).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut state = AppState::new(
        crate::BridgeConfig {
            data_root: dir.path().into(),
            ..Default::default()
        },
        "permanent-secret".into(),
        Arc::new(|_| {}),
    );
    let config = jc::Connection {
        origin: origin.clone(),
        ..enrollment()
    };
    let host = jsh::Stored {
        origin,
        token: "host-secret".into(),
        saved_at: 1,
    };
    state.web_auth = Arc::new(WebAuth::new(Identity {
        config: Arc::new(move || config.clone()),
        sign_in: Arc::new(move || Some(host.clone())),
        lock_dir: dir.path().into(),
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let app = crate::server::router(state.clone()).layer(axum::Extension(ConnectInfo(
        "192.0.2.4:54321".parse::<SocketAddr>().unwrap(),
    )));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::new();
    let post = |action: &str, cookie: &str| {
        http.post(format!("{base}/api/web/{action}"))
            .header("x-bro-web", "1")
            .header("origin", &base)
            .header("cookie", cookie)
    };
    let bootstrap = |cookie: &str| {
        http.get(format!("{base}/api/bootstrap"))
            .header("x-bro-web", "1")
            .header("cookie", cookie)
    };
    assert_eq!(bootstrap("").send().await.unwrap().status(), 401);
    assert_eq!(
        http.post(format!("{base}/api/web/login"))
            .header("x-bro-web", "1")
            .header("origin", "https://example.org")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let cookie = |r: &reqwest::Response| {
        let value = r.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(value.contains("HttpOnly") && value.contains("SameSite=Strict"));
        value.split(';').next().unwrap().to_string()
    };
    let start = post("login", "").send().await.unwrap();
    assert_eq!(start.status(), 200);
    let pending = cookie(&start);
    let body = start.text().await.unwrap();
    assert!(body.contains("ABCD") && !body.contains("private-code"));
    assert_eq!(bootstrap(&pending).send().await.unwrap().status(), 401);
    assert!(
        post("poll", &pending)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["pending"]
            == true
    );
    tokio::time::sleep(Duration::from_millis(1050)).await;
    let approved = post("poll", &pending).send().await.unwrap();
    assert_eq!(approved.status(), 200);
    let grant = cookie(&approved);
    assert_ne!(grant, pending);
    assert!(!approved.text().await.unwrap().contains("secret"));
    assert_eq!(post("poll", &pending).send().await.unwrap().status(), 410);
    assert_eq!(
        http.get(format!("{base}/api/bootstrap"))
            .header("cookie", &grant)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let response = bootstrap(&grant)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(response["webAccount"], "Ace");
    assert!(!response.to_string().contains("secret"));
    assert_eq!(
        http.post(format!("{base}/api/jsh/logout"))
            .header("x-bro-web", "1")
            .header("origin", &base)
            .header("cookie", &grant)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let open = |origin: &str| {
        let mut request = format!("ws://{addr}/ws").into_client_request().unwrap();
        request
            .headers_mut()
            .insert("cookie", grant.parse().unwrap());
        request
            .headers_mut()
            .insert("origin", origin.parse().unwrap());
        tokio_tungstenite::connect_async(request)
    };
    assert!(open("https://example.org").await.is_err());
    let (mut ws, _) = open(&base).await.unwrap();
    let hello = ws.next().await.unwrap().unwrap().into_text().unwrap();
    assert!(hello.contains("hello") && !hello.contains("secret"));
    assert_eq!(post("logout", &grant).send().await.unwrap().status(), 200);
    assert_eq!(bootstrap(&grant).send().await.unwrap().status(), 401);
    tokio::time::timeout(Duration::from_secs(4), async {
        while let Some(Ok(_)) = ws.next().await {}
        while !revoked.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}
