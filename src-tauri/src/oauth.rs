//! Standard MCP OAuth (authorization code with PKCE, RFC 6749 / 7636 / 8414 / 9728 / 7591) on
//! top of the existing bearer tokens, for clients such as Gemini's custom connectors that only
//! speak OAuth. The consent page asks the user to paste a CloudMCP token they already hold: the
//! owner token grants owner access, a share token grants that share. Static tokens keep working
//! unchanged; an OAuth access token is only checked after both of them.
//!
//! Only SHA-256 hashes of codes, access and refresh tokens and client secrets are stored. Each
//! grant keeps the hash of the token it was approved with, so rotating the owner token or a
//! share's token, or removing, disabling or expiring the share, ends every grant made with it.
//!
//! The endpoints exist only while `public_url` is set: its origin is the issuer and the protected
//! resource is `<issuer>/mcp`. The request's Host header is never used.
use crate::{
    shares::{self, Access},
    store::{err, new_token, AppResult, Store},
};
use axum::{
    body::{Body, Bytes},
    extract::{rejection::FormRejection, Form, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use reqwest::Url;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Arc};
use subtle::ConstantTimeEq;

/// How long an authorization code can be exchanged.
const CODE_TTL: i64 = 120;
const ACCESS_TTL: i64 = 3600;
const REFRESH_TTL: i64 = 30 * 24 * 3600;
/// Registration is open to anyone who can reach the address, so the client table is bounded.
const MAX_CLIENTS: i64 = 200;
/// The one scope there is: the MCP endpoint, at the access the approving token carries.
const SCOPE: &str = "mcp";
const AUTH_METHODS: [&str; 3] = ["none", "client_secret_post", "client_secret_basic"];

pub fn init(db: &Connection) -> AppResult<()> {
    // The first development build had no resource binding or grant types. Its tables only hold
    // short-lived OAuth state, so if any of them lacks a column they are all dropped and every
    // client authorizes again. Checked and rebuilt in one write transaction.
    let stale = |table: &str, column: &str| -> AppResult<bool> {
        let exists = db
            .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1")
            .and_then(|mut q| q.exists([table]))
            .map_err(err)?;
        let has = db
            .prepare(&format!(
                "SELECT 1 FROM pragma_table_info('{table}') WHERE name=?1"
            ))
            .and_then(|mut q| q.exists([column]))
            .map_err(err)?;
        Ok(exists && !has)
    };
    db.execute_batch("BEGIN IMMEDIATE").map_err(err)?;
    let result = (|| {
        if stale("oauth_clients", "grant_types")?
            || stale("oauth_codes", "resource")?
            || stale("oauth_tokens", "resource")?
        {
            db.execute_batch(
                "DROP TABLE IF EXISTS oauth_clients; DROP TABLE IF EXISTS oauth_codes; DROP TABLE IF EXISTS oauth_tokens;",
            )
            .map_err(err)?;
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS oauth_clients (client_id TEXT PRIMARY KEY, secret_hash TEXT, name TEXT NOT NULL, redirect_uris TEXT NOT NULL, auth_method TEXT NOT NULL, grant_types TEXT NOT NULL, created_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS oauth_codes (code_hash TEXT PRIMARY KEY, client_id TEXT NOT NULL, redirect_uri TEXT NOT NULL, challenge TEXT NOT NULL, subject TEXT NOT NULL, fingerprint TEXT NOT NULL, resource TEXT NOT NULL, scope TEXT NOT NULL, expires_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS oauth_tokens (token_hash TEXT PRIMARY KEY, kind TEXT NOT NULL, client_id TEXT NOT NULL, subject TEXT NOT NULL, fingerprint TEXT NOT NULL, resource TEXT NOT NULL, scope TEXT NOT NULL, expires_at INTEGER NOT NULL);",
        )
        .map_err(err)
    })();
    let end = if result.is_ok() { "COMMIT" } else { "ROLLBACK" };
    db.execute_batch(end).map_err(err)?;
    result
}

fn unix() -> i64 {
    chrono::Utc::now().timestamp()
}
fn hash(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn same(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

/// The issuer: the origin of the configured public address, or None while there is none.
pub fn issuer(store: &Store) -> Option<String> {
    issuer_of(&store.config().public_url)
}
/// HTTPS only; plain HTTP is accepted on the loopback address, for local testing.
fn issuer_of(public_url: &str) -> Option<String> {
    let url = Url::parse(public_url.trim()).ok()?;
    let ok = match url.scheme() {
        "https" => url.host_str().is_some(),
        "http" => is_loopback(&url),
        _ => false,
    };
    ok.then(|| url.origin().ascii_serialization())
}
/// The protected resource every grant is issued for: the MCP endpoint under the issuer.
fn resource_of(iss: &str) -> String {
    format!("{iss}/mcp")
}
/// Where a 401 from /mcp points clients to discover the authorization server.
pub fn resource_metadata_url(store: &Store) -> Option<String> {
    issuer(store).map(|i| format!("{i}/.well-known/oauth-protected-resource"))
}

/// Who a pasted CloudMCP token belongs to: (subject, fingerprint, label for the audit log).
fn subject_of(store: &Store, token: &str) -> Option<(String, String, String)> {
    if token.is_empty() {
        return None;
    }
    let owner = store.token.lock().unwrap().clone();
    if same(token, &owner) {
        return Some(("owner".into(), hash(&owner), "本机令牌".into()));
    }
    shares::by_token(store, token).map(|s| {
        (
            format!("share:{}", s.id),
            hash(&s.token),
            format!("分享 {}", s.name),
        )
    })
}
/// The access a grant still carries: the token it was approved with must still be the owner
/// token or the token of an active share.
fn access_for(store: &Store, subject: &str, fingerprint: &str) -> Option<Access> {
    if subject == "owner" {
        let owner = store.token.lock().unwrap().clone();
        return same(&hash(&owner), fingerprint).then_some(Access::Owner);
    }
    let share = shares::get(store, subject.strip_prefix("share:")?).ok()?;
    (share.active() && same(&hash(&share.token), fingerprint)).then_some(Access::Share(share))
}
/// The access an OAuth access token grants on /mcp, when it is valid and its grant still stands.
pub fn access(store: &Store, token: &str) -> Option<Access> {
    if token.is_empty() {
        return None;
    }
    // A token is only good for the resource it was issued for: changing or clearing the public
    // address ends every grant.
    let resource = resource_of(&issuer(store)?);
    let row: Option<(String, String, String, i64)> = {
        let db = store.db.lock().unwrap();
        db.query_row(
            "SELECT subject,fingerprint,resource,expires_at FROM oauth_tokens WHERE token_hash=? AND kind='access'",
            [hash(token)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .ok()?
    };
    let (subject, fingerprint, issued_for, expires_at) = row?;
    if expires_at <= unix() || issued_for != resource {
        return None;
    }
    access_for(store, &subject, &fingerprint)
}

pub fn router(store: Arc<Store>) -> Router {
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server),
        )
        .route(
            "/.well-known/oauth-authorization-server/mcp",
            get(authorization_server),
        )
        .route(
            "/.well-known/openid-configuration",
            get(authorization_server),
        )
        .route("/oauth/register", post(register))
        .route(
            "/oauth/authorize",
            get(authorize_page).post(authorize_submit),
        )
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
        .layer(middleware::from_fn(cors))
        .with_state(store)
}

/// Metadata, registration, token and revocation answer browser-based clients too; they carry no
/// cookies, so any origin may call them. The consent page is a plain navigation and gets none.
async fn cors(req: Request<Body>, next: Next) -> Response {
    let open = req.uri().path() != "/oauth/authorize";
    let preflight = open && req.method() == Method::OPTIONS;
    let mut res = if preflight {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(req).await
    };
    if open {
        let h = res.headers_mut();
        h.insert("access-control-allow-origin", HeaderValue::from_static("*"));
        if preflight {
            h.insert(
                "access-control-allow-methods",
                HeaderValue::from_static("GET, POST, OPTIONS"),
            );
            h.insert(
                "access-control-allow-headers",
                HeaderValue::from_static("authorization, content-type, mcp-protocol-version"),
            );
            h.insert("access-control-max-age", HeaderValue::from_static("600"));
        }
    }
    res
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        "OAuth is not enabled: set a public URL first",
    )
        .into_response()
}
fn no_store(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    res
}
fn unavailable(desc: &str) -> Response {
    oauth_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "temporarily_unavailable",
        desc,
    )
}
fn oauth_error(status: StatusCode, error: &str, description: &str) -> Response {
    no_store(
        (
            status,
            Json(json!({"error": error, "error_description": description})),
        )
            .into_response(),
    )
}

async fn protected_resource(State(store): State<Arc<Store>>) -> Response {
    let Some(iss) = issuer(&store) else {
        return not_found();
    };
    Json(json!({
        "resource": resource_of(&iss),
        "authorization_servers": [iss],
        "bearer_methods_supported": ["header"],
        "scopes_supported": [SCOPE],
        "resource_name": "CloudMCP",
    }))
    .into_response()
}

async fn authorization_server(State(store): State<Arc<Store>>) -> Response {
    let Some(iss) = issuer(&store) else {
        return not_found();
    };
    Json(json!({
        "issuer": iss,
        "authorization_endpoint": format!("{iss}/oauth/authorize"),
        "token_endpoint": format!("{iss}/oauth/token"),
        "registration_endpoint": format!("{iss}/oauth/register"),
        "revocation_endpoint": format!("{iss}/oauth/revoke"),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": AUTH_METHODS,
        "revocation_endpoint_auth_methods_supported": AUTH_METHODS,
        "scopes_supported": [SCOPE],
        "authorization_response_iss_parameter_supported": true,
    }))
    .into_response()
}

fn is_loopback(url: &Url) -> bool {
    matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}
/// A redirect URI a client may register: HTTPS, or HTTP on the loopback address (RFC 8252).
fn valid_redirect(uri: &str) -> bool {
    let Ok(url) = Url::parse(uri) else {
        return false;
    };
    if url.fragment().is_some() || url.host_str().is_none() {
        return false;
    }
    match url.scheme() {
        "https" => true,
        "http" => is_loopback(&url),
        _ => false,
    }
}
/// Exact match, except that a loopback redirect may use any port (RFC 8252 §7.3).
fn redirect_matches(registered: &str, given: &str) -> bool {
    if registered == given {
        return true;
    }
    let (Ok(mut a), Ok(mut b)) = (Url::parse(registered), Url::parse(given)) else {
        return false;
    };
    if a.scheme() != "http" || !is_loopback(&a) || b.scheme() != "http" {
        return false;
    }
    let _ = a.set_port(None);
    let _ = b.set_port(None);
    a == b
}

#[derive(Deserialize)]
struct Registration {
    #[serde(default)]
    redirect_uris: Vec<String>,
    #[serde(default)]
    client_name: Option<String>,
    #[serde(default)]
    token_endpoint_auth_method: Option<String>,
    #[serde(default)]
    grant_types: Option<Vec<String>>,
    #[serde(default)]
    response_types: Option<Vec<String>>,
}

async fn register(State(store): State<Arc<Store>>, body: Bytes) -> Response {
    if issuer(&store).is_none() {
        return not_found();
    }
    let bad = |error: &str, desc: &str| oauth_error(StatusCode::BAD_REQUEST, error, desc);
    let reg: Registration = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return bad("invalid_client_metadata", &format!("invalid JSON: {e}")),
    };
    if reg.redirect_uris.is_empty() || reg.redirect_uris.len() > 10 {
        return bad("invalid_redirect_uri", "redirect_uris needs 1-10 entries");
    }
    if let Some(uri) = reg.redirect_uris.iter().find(|u| !valid_redirect(u)) {
        return bad(
            "invalid_redirect_uri",
            &format!("redirect URI must be https or http on loopback: {uri}"),
        );
    }
    // RFC 7591 §2: the default authentication method is client_secret_basic.
    let method = reg
        .token_endpoint_auth_method
        .unwrap_or_else(|| "client_secret_basic".into());
    if !AUTH_METHODS.contains(&method.as_str()) {
        return bad(
            "invalid_client_metadata",
            "unsupported token_endpoint_auth_method",
        );
    }
    let grant_types = reg
        .grant_types
        .unwrap_or_else(|| vec!["authorization_code".into(), "refresh_token".into()]);
    if grant_types
        .iter()
        .any(|g| !matches!(g.as_str(), "authorization_code" | "refresh_token"))
        || !grant_types.iter().any(|g| g == "authorization_code")
    {
        return bad(
            "invalid_client_metadata",
            "grant_types must include authorization_code and may add refresh_token",
        );
    }
    let response_types = reg.response_types.unwrap_or_else(|| vec!["code".into()]);
    if response_types.is_empty() || response_types.iter().any(|r| r != "code") {
        return bad(
            "invalid_client_metadata",
            "only response_type code is supported",
        );
    }
    let name: String = reg
        .client_name
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect::<String>()
        .trim()
        .to_owned();
    let name = if name.is_empty() {
        "未命名客户端".to_owned()
    } else {
        name
    };
    let client_id = format!("cmc_{}", &new_token()[..32]);
    let secret = (method != "none").then(new_token);
    let now = unix();
    {
        let db = store.db.lock().unwrap();
        let count = |db: &Connection| -> i64 {
            db.query_row("SELECT COUNT(*) FROM oauth_clients", [], |r| r.get(0))
                .unwrap_or(MAX_CLIENTS)
        };
        if count(&db) >= MAX_CLIENTS {
            // Drop clients older than a day that hold no live token or pending code.
            let _ = db.execute(
                "DELETE FROM oauth_clients WHERE created_at < ?1 AND client_id NOT IN (SELECT client_id FROM oauth_tokens WHERE expires_at > ?2) AND client_id NOT IN (SELECT client_id FROM oauth_codes WHERE expires_at > ?2)",
                params![now - 86400, now],
            );
            if count(&db) >= MAX_CLIENTS {
                drop(db);
                store.audit("oauth.register", &name, false);
                return bad("invalid_client_metadata", "too many registered clients");
            }
        }
        if let Err(e) = db.execute(
            "INSERT INTO oauth_clients (client_id,secret_hash,name,redirect_uris,auth_method,grant_types,created_at) VALUES (?,?,?,?,?,?,?)",
            params![
                client_id,
                secret.as_deref().map(hash),
                name,
                serde_json::to_string(&reg.redirect_uris).unwrap_or_default(),
                method,
                serde_json::to_string(&grant_types).unwrap_or_default(),
                now
            ],
        ) {
            return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &err(e));
        }
    }
    store.audit("oauth.register", &name, true);
    let mut out = json!({
        "client_id": client_id,
        "client_id_issued_at": now,
        "client_name": name,
        "redirect_uris": reg.redirect_uris,
        "grant_types": grant_types,
        "response_types": response_types,
        "token_endpoint_auth_method": method,
    });
    if let Some(secret) = secret {
        out["client_secret"] = Value::from(secret);
        out["client_secret_expires_at"] = Value::from(0);
    }
    no_store((StatusCode::CREATED, Json(out)).into_response())
}

struct Client {
    id: String,
    secret_hash: Option<String>,
    name: String,
    redirect_uris: Vec<String>,
    grant_types: Vec<String>,
}
/// Ok(None) for an unknown client; Err only when the database cannot be read.
fn client(store: &Store, id: &str) -> AppResult<Option<Client>> {
    if id.is_empty() {
        return Ok(None);
    }
    let db = store.db.lock().unwrap();
    db.query_row(
        "SELECT client_id,secret_hash,name,redirect_uris,grant_types FROM oauth_clients WHERE client_id=?",
        [id],
        |r| {
            Ok(Client {
                id: r.get(0)?,
                secret_hash: r.get(1)?,
                name: r.get(2)?,
                redirect_uris: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                grant_types: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
            })
        },
    )
    .optional()
    .map_err(err)
}

/// The authorization request, from the query string (GET) or the consent form (POST, which
/// repeats every parameter in hidden fields and adds `token` and `action`).
#[derive(Deserialize, Default)]
#[serde(default)]
struct AuthParams {
    response_type: String,
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    code_challenge_method: String,
    state: String,
    scope: String,
    resource: String,
    token: String,
    action: String,
}

enum Failure {
    /// The client or redirect URI cannot be trusted: show the error, never redirect.
    Page(String),
    /// The database could not be read: a temporary failure, shown as 503.
    Unavailable,
    /// Report the error to the client's redirect URI.
    Redirect(String, &'static str, &'static str),
}

fn pkce_value(s: &str) -> bool {
    (43..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}
fn resource_ok(iss: &str, resource: &str) -> bool {
    let r = resource.trim_end_matches('/');
    r == resource_of(iss) || r == iss
}

fn validate(store: &Store, iss: &str, p: &AuthParams) -> Result<(Client, String), Failure> {
    let client = client(store, &p.client_id).map_err(|_| Failure::Unavailable)?;
    let Some(client) = client else {
        return Err(Failure::Page(
            "未知的客户端（client_id 无效或已失效），请回到客户端重新连接。".into(),
        ));
    };
    let redirect = if p.redirect_uri.is_empty() {
        match client.redirect_uris.as_slice() {
            [only] => only.clone(),
            _ => return Err(Failure::Page("缺少 redirect_uri。".into())),
        }
    } else if client
        .redirect_uris
        .iter()
        .any(|r| redirect_matches(r, &p.redirect_uri))
    {
        p.redirect_uri.clone()
    } else {
        return Err(Failure::Page(
            "redirect_uri 与客户端注册的地址不一致。".into(),
        ));
    };
    let fail = |error, desc| Err(Failure::Redirect(redirect.clone(), error, desc));
    if p.response_type != "code" {
        return fail("unsupported_response_type", "response_type must be code");
    }
    if p.code_challenge_method != "S256" || !pkce_value(&p.code_challenge) {
        return fail(
            "invalid_request",
            "PKCE with code_challenge_method S256 is required",
        );
    }
    if !p.resource.is_empty() && !resource_ok(iss, &p.resource) {
        return fail("invalid_target", "unknown resource");
    }
    Ok((client, redirect))
}

fn redirect_with(to: &str, pairs: &[(&str, &str)]) -> Response {
    let Ok(mut url) = Url::parse(to) else {
        return error_page("redirect_uri 无效。");
    };
    {
        let mut q = url.query_pairs_mut();
        for (k, v) in pairs {
            if !v.is_empty() {
                q.append_pair(k, v);
            }
        }
    }
    no_store(Redirect::to(url.as_str()).into_response())
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn html(status: StatusCode, body: String) -> Response {
    let mut res = (status, Html(body)).into_response();
    let h = res.headers_mut();
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    no_store(res)
}

const STYLE: &str = "body{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#f5f5f7;color:#1d1d1f;font:15px/1.6 -apple-system,BlinkMacSystemFont,'PingFang SC','Helvetica Neue',sans-serif}main{width:min(420px,calc(100vw - 32px));background:#fff;border:1px solid #e5e5ea;border-radius:14px;padding:28px}h1{font-size:19px;margin:0 0 12px}p{margin:0 0 12px;color:#3a3a3c}.muted{color:#6e6e73;font-size:13px}code{font-family:ui-monospace,Menlo,monospace;font-size:13px;background:#f2f2f7;border-radius:4px;padding:1px 5px;word-break:break-all}label{display:block;font-weight:600;margin:16px 0 6px}input[type=password]{box-sizing:border-box;width:100%;padding:9px 11px;border:1px solid #d1d1d6;border-radius:8px;font:inherit}.error{color:#c9302c;background:#fff5f5;border:1px solid #f3c2c0;border-radius:8px;padding:8px 10px}.row{display:flex;gap:10px;margin-top:18px}button{flex:1;padding:9px;border-radius:8px;font:inherit;font-weight:600;cursor:pointer;border:1px solid #d1d1d6;background:#fff;color:#1d1d1f}button.primary{background:#1d1d1f;border-color:#1d1d1f;color:#fff}";

fn unavailable_page() -> Response {
    page(
        StatusCode::SERVICE_UNAVAILABLE,
        "暂时无法读取或保存授权数据，请稍后重试。",
    )
}
fn error_page(message: &str) -> Response {
    page(StatusCode::BAD_REQUEST, message)
}
fn page(status: StatusCode, message: &str) -> Response {
    html(
        status,
        format!(
            "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>CloudMCP 授权</title><style>{STYLE}</style></head><body><main><h1>无法授权</h1><p class=\"error\">{}</p></main></body></html>",
            escape(message)
        ),
    )
}

fn consent_page(client: &Client, redirect: &str, p: &AuthParams, error: Option<&str>) -> Response {
    let host = Url::parse(redirect)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    let hidden: String = [
        ("response_type", &p.response_type),
        ("client_id", &p.client_id),
        ("redirect_uri", &redirect.to_owned()),
        ("code_challenge", &p.code_challenge),
        ("code_challenge_method", &p.code_challenge_method),
        ("state", &p.state),
        ("scope", &p.scope),
        ("resource", &p.resource),
    ]
    .iter()
    .map(|(k, v)| {
        format!(
            "<input type=\"hidden\" name=\"{k}\" value=\"{}\">",
            escape(v)
        )
    })
    .collect();
    let error = error
        .map(|e| format!("<p class=\"error\">{}</p>", escape(e)))
        .unwrap_or_default();
    html(
        StatusCode::OK,
        format!(
            "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>授权访问 CloudMCP</title><style>{STYLE}</style></head><body><main>\
<h1>授权 {name} 访问 CloudMCP</h1>\
<p><b>{name}</b> 请求连接你的 CloudMCP。授权后将跳转到 <code>{host}</code>。</p>{error}\
<form method=\"post\" action=\"/oauth/authorize\">{hidden}\
<label for=\"token\">CloudMCP 访问令牌</label>\
<input id=\"token\" type=\"password\" name=\"token\" autocomplete=\"off\" required autofocus>\
<p class=\"muted\">粘贴本机令牌获得完整权限；粘贴分享令牌则只开放该分享的目录。请只在信任这个客户端时授权。</p>\
<div class=\"row\"><button type=\"submit\" name=\"action\" value=\"deny\" formnovalidate>拒绝</button><button class=\"primary\" type=\"submit\" name=\"action\" value=\"approve\">授权</button></div>\
</form></main></body></html>",
            name = escape(&client.name),
            host = escape(&host),
        ),
    )
}

async fn authorize_page(State(store): State<Arc<Store>>, Query(p): Query<AuthParams>) -> Response {
    let Some(iss) = issuer(&store) else {
        return not_found();
    };
    match validate(&store, &iss, &p) {
        Ok((client, redirect)) => consent_page(&client, &redirect, &p, None),
        Err(Failure::Page(m)) => error_page(&m),
        Err(Failure::Unavailable) => unavailable_page(),
        Err(Failure::Redirect(to, error, desc)) => redirect_with(
            &to,
            &[
                ("error", error),
                ("error_description", desc),
                ("state", &p.state),
                ("iss", &iss),
            ],
        ),
    }
}

async fn authorize_submit(
    State(store): State<Arc<Store>>,
    form: Result<Form<AuthParams>, FormRejection>,
) -> Response {
    let Some(iss) = issuer(&store) else {
        return not_found();
    };
    let Ok(Form(p)) = form else {
        return error_page("请求格式无效。");
    };
    let (client, redirect) = match validate(&store, &iss, &p) {
        Ok(v) => v,
        Err(Failure::Page(m)) => return error_page(&m),
        Err(Failure::Unavailable) => return unavailable_page(),
        Err(Failure::Redirect(to, error, desc)) => {
            return redirect_with(
                &to,
                &[
                    ("error", error),
                    ("error_description", desc),
                    ("state", &p.state),
                    ("iss", &iss),
                ],
            )
        }
    };
    if p.action != "approve" {
        store.audit("oauth.authorize", &format!("{} 已拒绝", client.name), false);
        return redirect_with(
            &redirect,
            &[
                ("error", "access_denied"),
                ("state", &p.state),
                ("iss", &iss),
            ],
        );
    }
    let Some((subject, fingerprint, label)) = subject_of(&store, p.token.trim()) else {
        store.audit(
            "oauth.authorize",
            &format!("{} 令牌无效", client.name),
            false,
        );
        return consent_page(
            &client,
            &redirect,
            &p,
            Some("令牌无效、分享已停用或已过期，请检查后重试。"),
        );
    };
    let code = new_token();
    let now = unix();
    {
        let db = store.db.lock().unwrap();
        let _ = db.execute("DELETE FROM oauth_codes WHERE expires_at <= ?", [now]);
        if db.execute(
            "INSERT INTO oauth_codes (code_hash,client_id,redirect_uri,challenge,subject,fingerprint,resource,scope,expires_at) VALUES (?,?,?,?,?,?,?,?,?)",
            params![
                hash(&code),
                client.id,
                redirect,
                p.code_challenge,
                subject,
                fingerprint,
                resource_of(&iss),
                SCOPE,
                now + CODE_TTL
            ],
        ).is_err() {
            return unavailable_page();
        }
    }
    store.audit(
        "oauth.authorize",
        &format!("{} → {label}", client.name),
        true,
    );
    redirect_with(
        &redirect,
        &[("code", &code), ("state", &p.state), ("iss", &iss)],
    )
}

/// Authenticates the client at the token and revocation endpoints: HTTP Basic, or client_id
/// (and client_secret) in the form. A client registered with a secret must present it.
fn token_client(
    store: &Store,
    headers: &HeaderMap,
    f: &HashMap<String, String>,
) -> Result<Client, Response> {
    let invalid = || {
        let mut res = oauth_error(
            StatusCode::UNAUTHORIZED,
            "invalid_client",
            "client authentication failed",
        );
        res.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Basic realm=\"cloudmcp\""),
        );
        res
    };
    let basic = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Basic "))
        .and_then(|b| STANDARD.decode(b.trim()).ok())
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|s| s.split_once(':').map(|(i, s)| (i.to_owned(), s.to_owned())));
    let (id, secret) = match basic {
        Some((id, secret)) => (id, Some(secret)),
        None => (
            f.get("client_id").cloned().unwrap_or_default(),
            f.get("client_secret").cloned(),
        ),
    };
    let client = client(store, &id)
        .map_err(|e| unavailable(&e))?
        .ok_or_else(invalid)?;
    if let Some(expected) = &client.secret_hash {
        match secret {
            Some(s) if same(&hash(&s), expected) => {}
            _ => return Err(invalid()),
        }
    }
    Ok(client)
}

/// What a token request spends: the authorization code, or a refresh token that rotates
/// (public clients) or stays and gets a new expiry (confidential clients, which authenticate
/// with their secret on every refresh).
enum Spend {
    Code(String),
    Refresh(String),
    KeepRefresh(String, String),
}

/// Spends the credential and issues the new tokens in one transaction, so a failed write never
/// leaves a spent code without tokens, and of two racing requests only one wins. Ok(None) means
/// the credential was already spent.
fn issue(
    store: &Store,
    client: &Client,
    subject: &str,
    fingerprint: &str,
    resource: &str,
    spend: Spend,
) -> AppResult<Option<Value>> {
    let now = unix();
    let mut db = store.db.lock().unwrap();
    let tx = db.transaction().map_err(err)?;
    let kept = match &spend {
        Spend::Code(h) => {
            if tx
                .execute("DELETE FROM oauth_codes WHERE code_hash=?", [h])
                .map_err(err)?
                == 0
            {
                return Ok(None);
            }
            None
        }
        Spend::Refresh(h) => {
            if tx
                .execute(
                    "DELETE FROM oauth_tokens WHERE token_hash=? AND kind='refresh'",
                    [h],
                )
                .map_err(err)?
                == 0
            {
                return Ok(None);
            }
            None
        }
        Spend::KeepRefresh(h, raw) => {
            if tx
                .execute(
                    "UPDATE oauth_tokens SET expires_at=? WHERE token_hash=? AND kind='refresh'",
                    params![now + REFRESH_TTL, h],
                )
                .map_err(err)?
                == 0
            {
                return Ok(None);
            }
            Some(raw.clone())
        }
    };
    tx.execute("DELETE FROM oauth_tokens WHERE expires_at <= ?", [now])
        .map_err(err)?;
    let insert = |token: &str, kind: &str, ttl: i64| {
        tx.execute(
            "INSERT INTO oauth_tokens (token_hash,kind,client_id,subject,fingerprint,resource,scope,expires_at) VALUES (?,?,?,?,?,?,?,?)",
            params![
                hash(token),
                kind,
                client.id,
                subject,
                fingerprint,
                resource,
                SCOPE,
                now + ttl
            ],
        )
        .map_err(err)
    };
    let access = new_token();
    insert(&access, "access", ACCESS_TTL)?;
    let refresh = match kept {
        Some(raw) => Some(raw),
        None if client.grant_types.iter().any(|g| g == "refresh_token") => {
            let refresh = new_token();
            insert(&refresh, "refresh", REFRESH_TTL)?;
            Some(refresh)
        }
        None => None,
    };
    tx.commit().map_err(err)?;
    let mut out = json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": ACCESS_TTL,
        "scope": SCOPE,
    });
    if let Some(refresh) = refresh {
        out["refresh_token"] = Value::from(refresh);
    }
    Ok(Some(out))
}

async fn token(
    State(store): State<Arc<Store>>,
    headers: HeaderMap,
    form: Result<Form<HashMap<String, String>>, FormRejection>,
) -> Response {
    let Some(iss) = issuer(&store) else {
        return not_found();
    };
    let resource = resource_of(&iss);
    let Ok(Form(f)) = form else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "expected an application/x-www-form-urlencoded body",
        );
    };
    let client = match token_client(&store, &headers, &f) {
        Ok(c) => c,
        Err(res) => return res,
    };
    let field = |k: &str| f.get(k).map(String::as_str).unwrap_or("");
    let grant_type = field("grant_type");
    if !field("resource").is_empty() && !resource_ok(&iss, field("resource")) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_target",
            "unknown resource",
        );
    }
    let invalid_grant = |desc: &str| {
        store.audit(
            "oauth.token",
            &format!("{grant_type} {} 失败", client.name),
            false,
        );
        oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", desc)
    };
    let (subject, fingerprint, spend) = match grant_type {
        "authorization_code" => {
            let code_hash = hash(field("code"));
            type Row = (String, String, String, String, String, String, i64);
            let row = store
                .db
                .lock()
                .unwrap()
                .query_row(
                    "SELECT client_id,redirect_uri,challenge,subject,fingerprint,resource,expires_at FROM oauth_codes WHERE code_hash=?",
                    [&code_hash],
                    |r| Ok::<Row, _>((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
                )
                .optional();
            let row = match row {
                Ok(row) => row,
                Err(e) => return unavailable(&err(e)),
            };
            if !client.grant_types.iter().any(|g| g == "authorization_code") {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "unauthorized_client",
                    "this client did not register the authorization_code grant",
                );
            }
            let Some((
                client_id,
                redirect,
                challenge,
                subject,
                fingerprint,
                issued_for,
                expires_at,
            )) = row
            else {
                return invalid_grant("authorization code is invalid or already used");
            };
            let verifier = field("code_verifier");
            let given = field("redirect_uri");
            let problem =
                if expires_at <= unix() || client_id != client.id || issued_for != resource {
                    Some("authorization code is invalid or expired")
                } else if !given.is_empty() && given != redirect {
                    Some("redirect_uri does not match")
                } else if !pkce_value(verifier)
                    || !same(
                        &URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
                        &challenge,
                    )
                {
                    Some("PKCE verification failed")
                } else {
                    None
                };
            if let Some(problem) = problem {
                // A failed exchange spends the code too.
                let _ = store
                    .db
                    .lock()
                    .unwrap()
                    .execute("DELETE FROM oauth_codes WHERE code_hash=?", [&code_hash]);
                return invalid_grant(problem);
            }
            (subject, fingerprint, Spend::Code(code_hash))
        }
        "refresh_token" => {
            if !client.grant_types.iter().any(|g| g == "refresh_token") {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "unauthorized_client",
                    "this client did not register the refresh_token grant",
                );
            }
            let raw = field("refresh_token");
            let token_hash = hash(raw);
            let row = store
                .db
                .lock()
                .unwrap()
                .query_row(
                    "SELECT subject,fingerprint,resource,expires_at FROM oauth_tokens WHERE token_hash=? AND kind='refresh' AND client_id=?",
                    params![token_hash, client.id],
                    |r| Ok::<(String, String, String, i64), _>((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional();
            let row = match row {
                Ok(row) => row,
                Err(e) => return unavailable(&err(e)),
            };
            let Some((subject, fingerprint, issued_for, expires_at)) = row else {
                return invalid_grant("refresh token is invalid or already used");
            };
            if expires_at <= unix() || issued_for != resource {
                return invalid_grant("refresh token expired or issued for another address");
            }
            let spend = if client.secret_hash.is_some() {
                Spend::KeepRefresh(token_hash, raw.to_owned())
            } else {
                Spend::Refresh(token_hash)
            };
            (subject, fingerprint, spend)
        }
        _ => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "unsupported_grant_type",
                "grant_type must be authorization_code or refresh_token",
            )
        }
    };
    if access_for(&store, &subject, &fingerprint).is_none() {
        return invalid_grant("the CloudMCP token this grant was approved with is no longer valid");
    }
    match issue(&store, &client, &subject, &fingerprint, &resource, spend) {
        Ok(Some(out)) => {
            store.audit(
                "oauth.token",
                &format!("{grant_type} {}", client.name),
                true,
            );
            no_store(Json(out).into_response())
        }
        Ok(None) => invalid_grant("the grant was already used"),
        Err(e) => oauth_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "temporarily_unavailable",
            &e,
        ),
    }
}

/// RFC 7009: revokes an access or refresh token of the calling client; unknown tokens are fine,
/// but a failed delete is reported so the client retries.
async fn revoke(
    State(store): State<Arc<Store>>,
    headers: HeaderMap,
    form: Result<Form<HashMap<String, String>>, FormRejection>,
) -> Response {
    if issuer(&store).is_none() {
        return not_found();
    }
    let Ok(Form(f)) = form else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "expected a form body",
        );
    };
    let client = match token_client(&store, &headers, &f) {
        Ok(c) => c,
        Err(res) => return res,
    };
    let token = f.get("token").map(String::as_str).unwrap_or("");
    let removed = store.db.lock().unwrap().execute(
        "DELETE FROM oauth_tokens WHERE token_hash=? AND client_id=?",
        params![hash(token), client.id],
    );
    match removed {
        Ok(n) => {
            if n > 0 {
                store.audit("oauth.revoke", &client.name, true);
            }
            no_store(StatusCode::OK.into_response())
        }
        Err(e) => oauth_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "temporarily_unavailable",
            &err(e),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server;
    use crate::shares::{Grant, Level, ShareInput};

    struct Env {
        store: Arc<Store>,
        port: u16,
        base: String,
        guest: String,
        guest_id: String,
        _temp: tempfile::TempDir,
    }

    async fn env(public: bool) -> Env {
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
        let base = format!("http://127.0.0.1:{port}");
        let mut settings = store.config();
        settings.port = port;
        if public {
            // A path on the public URL is ignored: the issuer is its origin.
            settings.public_url = format!("{base}/mcp");
        }
        store.save_settings(settings).unwrap();
        let guest_id = shares::save(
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
        let guest = shares::token(&store, &guest_id).unwrap();
        server::start(store.clone()).await.unwrap();
        Env {
            store,
            port,
            base,
            guest,
            guest_id,
            _temp: temp,
        }
    }

    fn http() -> reqwest::Client {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
    }
    fn form(pairs: &[(&str, &str)]) -> String {
        let mut u = Url::parse("http://x/").unwrap();
        u.query_pairs_mut().extend_pairs(pairs);
        u.query().unwrap_or("").to_owned()
    }
    async fn post_form(url: &str, pairs: &[(&str, &str)]) -> reqwest::Response {
        http()
            .post(url)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form(pairs))
            .send()
            .await
            .unwrap()
    }
    async fn mcp(port: u16, token: &str, body: &str) -> (u16, String, Option<String>) {
        let response = http()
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
        let www = response
            .headers()
            .get("www-authenticate")
            .map(|v| v.to_str().unwrap().to_owned());
        (status, response.text().await.unwrap(), www)
    }
    async fn get_json(url: &str) -> (u16, Value) {
        let r = http().get(url).send().await.unwrap();
        let status = r.status().as_u16();
        (
            status,
            serde_json::from_str(&r.text().await.unwrap()).unwrap_or(Value::Null),
        )
    }

    const REDIRECT: &str = "http://127.0.0.1:9/callback";
    const VERIFIER: &str = "a-very-long-pkce-code-verifier-0123456789-abcdefghijklmnop";
    const TOOLS: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    const WORKSPACES: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"workspace_list","arguments":{}}}"#;

    fn challenge(v: &str) -> String {
        URL_SAFE_NO_PAD.encode(Sha256::digest(v.as_bytes()))
    }
    async fn register_client(e: &Env, body: Value) -> (u16, Value) {
        let r = http()
            .post(format!("{}/oauth/register", e.base))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        (
            status,
            serde_json::from_str(&r.text().await.unwrap()).unwrap_or(Value::Null),
        )
    }
    async fn public_client(e: &Env) -> String {
        let (status, body) = register_client(
            e,
            json!({"client_name":"Gemini <test>","redirect_uris":[REDIRECT],"token_endpoint_auth_method":"none"}),
        )
        .await;
        assert_eq!(status, 201, "{body}");
        assert!(body.get("client_secret").is_none());
        body["client_id"].as_str().unwrap().to_owned()
    }
    fn auth_fields<'a>(client_id: &'a str, challenge: &'a str) -> Vec<(&'a str, &'a str)> {
        vec![
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", REDIRECT),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
            ("state", "xyz"),
            ("scope", "mcp"),
        ]
    }
    /// Approves on the consent form with `token` and returns the code from the redirect.
    async fn approve(e: &Env, client_id: &str, token: &str) -> Option<String> {
        let ch = challenge(VERIFIER);
        let mut fields = auth_fields(client_id, &ch);
        fields.extend([("token", token), ("action", "approve")]);
        let r = post_form(&format!("{}/oauth/authorize", e.base), &fields).await;
        let location = r.headers().get("location")?.to_str().unwrap().to_owned();
        let url = Url::parse(&location).unwrap();
        assert!(location.starts_with(REDIRECT), "{location}");
        let q: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(q.get("state").map(String::as_str), Some("xyz"));
        assert_eq!(q.get("iss"), Some(&e.base));
        q.get("code").cloned()
    }
    async fn exchange(e: &Env, client_id: &str, code: &str, verifier: &str) -> (u16, Value) {
        let r = post_form(
            &format!("{}/oauth/token", e.base),
            &[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", REDIRECT),
                ("client_id", client_id),
                ("code_verifier", verifier),
            ],
        )
        .await;
        assert_eq!(r.headers().get("cache-control").unwrap(), "no-store");
        let status = r.status().as_u16();
        (
            status,
            serde_json::from_str(&r.text().await.unwrap()).unwrap(),
        )
    }
    async fn refresh(e: &Env, client_id: &str, token: &str) -> (u16, Value) {
        let r = post_form(
            &format!("{}/oauth/token", e.base),
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", token),
                ("client_id", client_id),
            ],
        )
        .await;
        let status = r.status().as_u16();
        (
            status,
            serde_json::from_str(&r.text().await.unwrap()).unwrap(),
        )
    }

    #[tokio::test]
    async fn owner_flow_end_to_end() {
        let e = env(true).await;
        let owner = e.store.token.lock().unwrap().clone();

        // Discovery.
        let (status, prm) =
            get_json(&format!("{}/.well-known/oauth-protected-resource", e.base)).await;
        assert_eq!(status, 200);
        assert_eq!(prm["resource"], format!("{}/mcp", e.base));
        assert_eq!(prm["authorization_servers"][0], e.base);
        let (_, prm2) = get_json(&format!(
            "{}/.well-known/oauth-protected-resource/mcp",
            e.base
        ))
        .await;
        assert_eq!(prm, prm2);
        for path in ["oauth-authorization-server", "openid-configuration"] {
            let (status, meta) = get_json(&format!("{}/.well-known/{path}", e.base)).await;
            assert_eq!(status, 200);
            assert_eq!(meta["issuer"], e.base);
            assert_eq!(meta["token_endpoint"], format!("{}/oauth/token", e.base));
            assert_eq!(meta["code_challenge_methods_supported"], json!(["S256"]));
        }
        let metadata = format!("{}/.well-known/oauth-protected-resource", e.base);
        let (status, _, www) = mcp(e.port, "wrong", TOOLS).await;
        assert_eq!(status, 401);
        assert_eq!(
            www.unwrap(),
            format!("Bearer resource_metadata=\"{metadata}\", error=\"invalid_token\"")
        );
        let (status, _, www) = mcp(e.port, "", TOOLS).await;
        assert_eq!(status, 401);
        assert_eq!(
            www.unwrap(),
            format!("Bearer resource_metadata=\"{metadata}\"")
        );

        // Registration and consent page.
        let client_id = public_client(&e).await;
        let ch = challenge(VERIFIER);
        let page = http()
            .get(format!(
                "{}/oauth/authorize?{}",
                e.base,
                form(&auth_fields(&client_id, &ch))
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(page.status(), 200);
        assert_eq!(page.headers().get("x-frame-options").unwrap(), "DENY");
        assert!(page
            .headers()
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("frame-ancestors 'none'"));
        let text = page.text().await.unwrap();
        assert!(
            text.contains("Gemini &lt;test&gt;") && text.contains("127.0.0.1"),
            "{text}"
        );
        // Without PKCE the request goes back to the client with an error.
        let no_pkce = http()
            .get(format!(
                "{}/oauth/authorize?{}",
                e.base,
                form(&[
                    ("response_type", "code"),
                    ("client_id", &client_id),
                    ("redirect_uri", REDIRECT),
                    ("state", "s")
                ])
            ))
            .send()
            .await
            .unwrap();
        assert!(no_pkce.headers()["location"]
            .to_str()
            .unwrap()
            .contains("error=invalid_request"));
        // A redirect the client did not register is never followed.
        let other = http()
            .get(format!(
                "{}/oauth/authorize?{}",
                e.base,
                form(&[
                    ("response_type", "code"),
                    ("client_id", &client_id),
                    ("redirect_uri", "https://evil.example/cb"),
                    ("code_challenge", &ch),
                    ("code_challenge_method", "S256")
                ])
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(other.status(), 400);
        assert!(other.headers().get("location").is_none());

        // A wrong token re-renders the form; deny goes back with access_denied.
        assert!(approve(&e, &client_id, "not-a-token").await.is_none());
        let mut deny = auth_fields(&client_id, &ch);
        deny.push(("action", "deny"));
        let r = post_form(&format!("{}/oauth/authorize", e.base), &deny).await;
        assert!(r.headers()["location"]
            .to_str()
            .unwrap()
            .contains("error=access_denied"));

        // A wrong verifier fails and spends the code.
        let code = approve(&e, &client_id, &owner).await.unwrap();
        let (status, body) = exchange(&e, &client_id, &code, &format!("{VERIFIER}x")).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (400, Some("invalid_grant"))
        );
        let (status, _) = exchange(&e, &client_id, &code, VERIFIER).await;
        assert_eq!(status, 400);

        let code = approve(&e, &client_id, &owner).await.unwrap();
        let (status, tokens) = exchange(&e, &client_id, &code, VERIFIER).await;
        assert_eq!(status, 200, "{tokens}");
        assert_eq!(tokens["token_type"], "Bearer");
        assert_eq!(tokens["scope"], "mcp");
        let access = tokens["access_token"].as_str().unwrap().to_owned();
        let refresh_token = tokens["refresh_token"].as_str().unwrap().to_owned();
        let (status, _) = exchange(&e, &client_id, &code, VERIFIER).await;
        assert_eq!(status, 400, "codes are single use");

        let (status, body, _) = mcp(e.port, &access, TOOLS).await;
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("\"command_exec\""));
        let (status, body, _) = mcp(e.port, &owner, TOOLS).await;
        assert_eq!(status, 200, "static owner token still works: {body}");

        // Refresh rotates: the new access token works, the old refresh token is spent.
        let (status, renewed) = refresh(&e, &client_id, &refresh_token).await;
        assert_eq!(status, 200, "{renewed}");
        let access2 = renewed["access_token"].as_str().unwrap().to_owned();
        let refresh2 = renewed["refresh_token"].as_str().unwrap().to_owned();
        assert_eq!(mcp(e.port, &access2, TOOLS).await.0, 200);
        assert_eq!(refresh(&e, &client_id, &refresh_token).await.0, 400);

        // Tokens are bound to the public address: clearing it ends them, restoring it brings
        // back only what was issued for that address.
        let public = e.store.config().public_url;
        e.store.settings.lock().unwrap().public_url = String::new();
        assert_eq!(mcp(e.port, &access2, TOOLS).await.0, 401);
        e.store.settings.lock().unwrap().public_url = "https://other.example".into();
        assert_eq!(mcp(e.port, &access2, TOOLS).await.0, 401);
        e.store.settings.lock().unwrap().public_url = public;
        assert_eq!(mcp(e.port, &access2, TOOLS).await.0, 200);

        // Rotating the owner token ends every owner grant.
        let new_owner = e.store.rotate_token().unwrap();
        assert_eq!(mcp(e.port, &access2, TOOLS).await.0, 401);
        assert_eq!(mcp(e.port, &access, TOOLS).await.0, 401);
        assert_eq!(refresh(&e, &client_id, &refresh2).await.0, 400);
        assert_eq!(mcp(e.port, &new_owner, TOOLS).await.0, 200);
        server::stop(&e.store);
    }

    #[tokio::test]
    async fn share_grant_sees_only_the_share() {
        let e = env(true).await;
        let client_id = public_client(&e).await;
        let code = approve(&e, &client_id, &e.guest).await.unwrap();
        let (status, tokens) = exchange(&e, &client_id, &code, VERIFIER).await;
        assert_eq!(status, 200, "{tokens}");
        let access = tokens["access_token"].as_str().unwrap().to_owned();

        let (status, body, _) = mcp(e.port, &access, TOOLS).await;
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("\"fs_read\"") && !body.contains("\"command_exec\""));
        let (_, body, _) = mcp(e.port, &access, WORKSPACES).await;
        assert!(
            body.contains(r#""name\":\"shared\""#) && !body.contains(r#""name\":\"private\""#),
            "{body}"
        );
        // Rotating the share token, like removing the share, ends the grant.
        shares::rotate(&e.store, &e.guest_id).unwrap();
        assert_eq!(mcp(e.port, &access, TOOLS).await.0, 401);
        server::stop(&e.store);
    }

    #[tokio::test]
    async fn removed_share_ends_its_grant() {
        let e = env(true).await;
        let client_id = public_client(&e).await;
        let code = approve(&e, &client_id, &e.guest).await.unwrap();
        let (_, tokens) = exchange(&e, &client_id, &code, VERIFIER).await;
        let access = tokens["access_token"].as_str().unwrap().to_owned();
        assert_eq!(mcp(e.port, &access, TOOLS).await.0, 200);
        shares::remove(&e.store, &e.guest_id).unwrap();
        assert_eq!(mcp(e.port, &access, TOOLS).await.0, 401);
        server::stop(&e.store);
    }

    #[tokio::test]
    async fn confidential_clients_and_registration_rules() {
        let e = env(true).await;
        let (status, body) =
            register_client(&e, json!({"redirect_uris":["http://example.com/cb"]})).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (400, Some("invalid_redirect_uri"))
        );
        let (status, _) = register_client(&e, json!({"redirect_uris":[]})).await;
        assert_eq!(status, 400);
        for grants in [json!([]), json!(["refresh_token"])] {
            let (status, body) =
                register_client(&e, json!({"redirect_uris":[REDIRECT],"grant_types":grants})).await;
            assert_eq!(
                (status, body["error"].as_str()),
                (400, Some("invalid_client_metadata"))
            );
        }

        // No auth method means client_secret_basic (RFC 7591), which gets a secret.
        let (status, body) = register_client(&e, json!({"redirect_uris":[REDIRECT]})).await;
        assert_eq!(status, 201);
        assert_eq!(body["token_endpoint_auth_method"], "client_secret_basic");
        let id = body["client_id"].as_str().unwrap().to_owned();
        let secret = body["client_secret"].as_str().unwrap().to_owned();
        let owner = e.store.token.lock().unwrap().clone();

        let code = approve(&e, &id, &owner).await.unwrap();
        let (status, body) = exchange(&e, &id, &code, VERIFIER).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (401, Some("invalid_client"))
        );

        let code = approve(&e, &id, &owner).await.unwrap();
        let r = http()
            .post(format!("{}/oauth/token", e.base))
            .header(
                "authorization",
                format!("Basic {}", STANDARD.encode(format!("{id}:{secret}"))),
            )
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form(&[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", REDIRECT),
                ("code_verifier", VERIFIER),
            ]))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let tokens: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
        let kept = tokens["refresh_token"].as_str().unwrap().to_owned();
        // A confidential client keeps its refresh token (it authenticates on every refresh).
        for _ in 0..2 {
            let r = post_form(
                &format!("{}/oauth/token", e.base),
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", &kept),
                    ("client_id", &id),
                    ("client_secret", &secret),
                ],
            )
            .await;
            assert_eq!(r.status(), 200);
            let renewed: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
            assert_eq!(renewed["refresh_token"], kept.as_str());
            assert_eq!(
                mcp(e.port, renewed["access_token"].as_str().unwrap(), TOOLS)
                    .await
                    .0,
                200
            );
        }

        // A client that registered only authorization_code gets no refresh token.
        let (_, body) = register_client(
            &e,
            json!({"redirect_uris":[REDIRECT],"token_endpoint_auth_method":"none","grant_types":["authorization_code"]}),
        )
        .await;
        let id = body["client_id"].as_str().unwrap().to_owned();
        let code = approve(&e, &id, &owner).await.unwrap();
        let (status, tokens) = exchange(&e, &id, &code, VERIFIER).await;
        assert_eq!(status, 200);
        assert!(tokens.get("refresh_token").is_none(), "{tokens}");
        server::stop(&e.store);
    }

    #[tokio::test]
    async fn disabled_without_a_public_url() {
        let e = env(false).await;
        let owner = e.store.token.lock().unwrap().clone();
        for path in [
            "/.well-known/oauth-protected-resource",
            "/.well-known/oauth-authorization-server",
            "/oauth/authorize?client_id=x",
        ] {
            assert_eq!(
                http()
                    .get(format!("{}{path}", e.base))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                404
            );
        }
        assert_eq!(
            register_client(&e, json!({"redirect_uris":[REDIRECT]}))
                .await
                .0,
            404
        );
        let (status, _, www) = mcp(e.port, "wrong", TOOLS).await;
        assert_eq!(status, 401);
        assert!(www.is_none());
        assert_eq!(mcp(e.port, &owner, TOOLS).await.0, 200);
        assert_eq!(mcp(e.port, &e.guest, TOOLS).await.0, 200);
        server::stop(&e.store);
    }

    #[test]
    fn tables_from_the_first_build_are_replaced() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE oauth_tokens (token_hash TEXT PRIMARY KEY, kind TEXT NOT NULL, client_id TEXT NOT NULL, subject TEXT NOT NULL, fingerprint TEXT NOT NULL, scope TEXT NOT NULL, expires_at INTEGER NOT NULL); CREATE TABLE oauth_clients (client_id TEXT PRIMARY KEY, secret_hash TEXT, name TEXT NOT NULL, redirect_uris TEXT NOT NULL, auth_method TEXT NOT NULL, created_at INTEGER NOT NULL);").unwrap();
        init(&db).unwrap();
        init(&db).unwrap();
        db.execute("INSERT INTO oauth_clients (client_id,secret_hash,name,redirect_uris,auth_method,grant_types,created_at) VALUES ('c',NULL,'n','[]','none','[]',0)", []).unwrap();
        db.execute("INSERT INTO oauth_tokens (token_hash,kind,client_id,subject,fingerprint,resource,scope,expires_at) VALUES ('h','access','c','owner','f','r','mcp',0)", []).unwrap();
        init(&db).unwrap();
        let db2 = Connection::open_in_memory().unwrap();
        db2.execute_batch("CREATE TABLE oauth_clients (client_id TEXT PRIMARY KEY, secret_hash TEXT, name TEXT NOT NULL, redirect_uris TEXT NOT NULL, auth_method TEXT NOT NULL, created_at INTEGER NOT NULL);").unwrap();
        init(&db2).unwrap();
        db2.execute("INSERT INTO oauth_clients (client_id,secret_hash,name,redirect_uris,auth_method,grant_types,created_at) VALUES ('c',NULL,'n','[]','none','[]',0)", []).unwrap();
        let kept: i64 = db
            .query_row("SELECT COUNT(*) FROM oauth_tokens", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 1, "current tables are left alone");
    }

    #[test]
    fn issuer_is_the_https_origin_of_the_public_url() {
        assert_eq!(
            issuer_of("https://mcp.example.com/mcp/").as_deref(),
            Some("https://mcp.example.com")
        );
        assert_eq!(
            issuer_of("https://mcp.example.com:8443").as_deref(),
            Some("https://mcp.example.com:8443")
        );
        assert_eq!(
            issuer_of("http://127.0.0.1:8787/mcp").as_deref(),
            Some("http://127.0.0.1:8787")
        );
        assert_eq!(issuer_of("http://mcp.example.com"), None);
        assert_eq!(issuer_of(""), None);
    }

    #[test]
    fn loopback_redirects_may_change_port() {
        assert!(redirect_matches(
            "http://127.0.0.1/cb",
            "http://127.0.0.1:5555/cb"
        ));
        assert!(redirect_matches(
            "https://a.example/cb",
            "https://a.example/cb"
        ));
        assert!(!redirect_matches(
            "https://a.example/cb",
            "https://a.example:444/cb"
        ));
        assert!(!redirect_matches(
            "http://127.0.0.1/cb",
            "http://127.0.0.1:5555/other"
        ));
        assert!(valid_redirect("https://gemini.google.com/oauth/callback"));
        assert!(!valid_redirect("http://gemini.google.com/cb"));
        assert!(!valid_redirect("javascript:alert(1)"));
    }
}
