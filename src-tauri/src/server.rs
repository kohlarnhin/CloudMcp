use crate::{
    mcp::Gateway,
    shares::{self, Access},
    store::{err, AppResult, Store},
};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Router,
};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use std::sync::Arc;
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;

tokio::task_local! {
    /// Who sent the request being served: set by `authenticate`, read when the MCP service
    /// builds the request's gateway. The service runs stateless, so it builds one per request
    /// inside the request's own task.
    static ACCESS: Access;
}

async fn authenticate(State(store): State<Arc<Store>>, req: Request<Body>, next: Next) -> Response {
    if req.headers().contains_key("origin") {
        return (
            StatusCode::FORBIDDEN,
            "Browser origins are not enabled for this machine-to-machine endpoint",
        )
            .into_response();
    }
    let expected = store.token.lock().unwrap().clone();
    let token = req
        .headers()
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .unwrap_or("")
        .to_owned();
    // Static tokens first, unchanged; an OAuth access token is only looked up after them.
    let access = if bool::from(token.as_bytes().ct_eq(expected.as_bytes())) {
        Access::Owner
    } else if let Some(share) = shares::by_token(&store, &token) {
        Access::Share(share)
    } else if let Some(access) = crate::oauth::access(&store, &token) {
        access
    } else {
        let mut res = (StatusCode::UNAUTHORIZED, "Invalid bearer token").into_response();
        // RFC 9728: point OAuth clients at the protected resource metadata.
        // A token that was sent but failed is invalid_token (RFC 6750 §3.1), so a client
        // can tell it must refresh or authorize again.
        if let Some(url) = crate::oauth::resource_metadata_url(&store) {
            let error = if token.is_empty() {
                ""
            } else {
                ", error=\"invalid_token\""
            };
            if let Ok(v) =
                HeaderValue::from_str(&format!("Bearer resource_metadata=\"{url}\"{error}"))
            {
                res.headers_mut().insert(header::WWW_AUTHENTICATE, v);
            }
        }
        return res;
    };
    ACCESS.scope(access, next.run(req)).await
}
pub async fn start(store: Arc<Store>) -> AppResult<()> {
    if store.live.lock().unwrap().server.is_some() {
        return Ok(());
    }
    let port = store.config().port;
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|e| format!("无法监听本机端口 {port}：{e}"))?;
    let cancel = CancellationToken::new();
    let generation = uuid::Uuid::new_v4().to_string();
    let mut config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true);
    config.cancellation_token = cancel.clone();
    config.max_request_body_bytes = 2 * 1024 * 1024;
    // cloudflared sets the origin Host explicitly to loopback; public Host is never trusted.
    let state = store.clone();
    let service = StreamableHttpService::new(
        // Fails closed: a request that did not pass `authenticate` gets no gateway.
        move || {
            ACCESS
                .try_with(Access::clone)
                .map(|access| Gateway::with_access(state.clone(), access))
                .map_err(|_| std::io::Error::other("request without authentication"))
        },
        Arc::new(LocalSessionManager::default()),
        config,
    );
    // The OAuth endpoints are public (the consent page is opened in a browser), so they are
    // merged after the authentication layer and never pass through it.
    let router = Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn_with_state(store.clone(), authenticate))
        .merge(crate::oauth::router(store.clone()));
    {
        let mut live = store.live.lock().unwrap();
        live.server = Some(cancel.clone());
        live.port = Some(port);
        live.server_id = Some(generation.clone());
    }
    store.audit("server.start", &format!("127.0.0.1:{port}"), true);
    crate::rt::spawn(async move {
        if let Err(e) = axum::serve(listener, router)
            .with_graceful_shutdown(cancel.cancelled_owned())
            .await
        {
            store.audit("server.error", &err(e), false);
        }
        let mut live = store.live.lock().unwrap();
        if live.server_id.as_ref() == Some(&generation) {
            live.server = None;
            live.port = None;
            live.server_id = None;
        }
    });
    Ok(())
}
pub fn stop(store: &Store) {
    store.cancel_commands();
    crate::proxy::disconnect_all(store);
    let mut live = store.live.lock().unwrap();
    if let Some(c) = live.tunnel.take() {
        c.cancel();
    }
    live.tunnel_url = None;
    live.tunnel_id = None;
    if let Some(c) = live.server.take() {
        c.cancel();
    }
    live.port = None;
    live.server_id = None;
    drop(live);
    store.audit("server.stop", "", true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shares::{Grant, Level, ShareInput};

    async fn post(port: u16, token: &str, body: &str) -> (u16, String) {
        let response = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/mcp"))
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-06-18")
            .body(body.to_owned())
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        (status, response.text().await.unwrap())
    }

    #[tokio::test]
    async fn each_token_gets_its_own_tools_and_workspaces() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for d in ["shared", "private"] {
            std::fs::create_dir(root.join(d)).unwrap();
        }
        let store = Store::open(root.join("data")).unwrap();
        let shared = store
            .add_scope(&root.join("shared"), Some("shared"))
            .unwrap();
        store
            .add_scope(&root.join("private"), Some("private"))
            .unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut settings = store.config();
        settings.port = port;
        store.save_settings(settings).unwrap();
        let id = shares::save(
            &store,
            ShareInput {
                id: None,
                name: "guest".into(),
                enabled: true,
                expires_at: None,
                grants: vec![Grant {
                    scope_id: shared.id,
                    level: Level::Read,
                    risky: false,
                }],
            },
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let guest = shares::token(&store, &id).unwrap();
        let owner = store.token.lock().unwrap().clone();
        start(store.clone()).await.unwrap();

        let tools = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"workspace_list","arguments":{}}}"#;
        let (status, body) = post(port, &owner, tools).await;
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("\"command_exec\""));
        let (_, body) = post(port, &owner, call).await;
        assert!(body.contains(r#""name\":\"private\""#) && body.contains(r#""name\":\"shared\""#));

        let (status, body) = post(port, &guest, tools).await;
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("\"fs_read\"") && !body.contains("\"command_exec\""));
        let (_, body) = post(port, &guest, call).await;
        assert!(
            body.contains(r#""name\":\"shared\""#) && !body.contains(r#""name\":\"private\""#),
            "{body}"
        );

        let (status, _) = post(port, "wrong", tools).await;
        assert_eq!(status, 401);
        shares::remove(&store, &id).unwrap();
        let (status, _) = post(port, &guest, tools).await;
        assert_eq!(status, 401);
        stop(&store);
    }
}
