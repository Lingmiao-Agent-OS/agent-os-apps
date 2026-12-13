use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;
use url::Url;

pub fn normalize(raw: &str) -> Result<Url, String> {
    let raw = raw.trim();
    let u = Url::parse(raw).map_err(|_| "请输入完整的 HTTPS 地址或本机 HTTP 地址".to_string())?;
    if u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return Err("地址不能包含凭证、查询参数或片段".into());
    }
    let host = u.host_str().unwrap_or_default();
    if [
        "tauri.localhost",
        "ipc.localhost",
        "asset.localhost",
        "app.localhost",
    ]
    .contains(&host)
    {
        return Err("禁止连接应用内部地址".into());
    }
    if u.scheme() != "https" && !(u.scheme() == "http" && is_loopback(&u)) {
        return Err("远程实例必须使用 HTTPS；HTTP 仅允许本机回环地址".into());
    }
    Url::parse(&format!("{}/", u.as_str().trim_end_matches('/'))).map_err(|e| e.to_string())
}

pub fn is_loopback(u: &Url) -> bool {
    matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub status: String,
    pub install_mode: String,
    pub version: Option<String>,
    pub runtime: Option<String>,
}

pub(super) fn client(base: &Url) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none());
    if is_loopback(base) {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|_| "无法初始化连接检查".into())
}

async fn request(
    client: &reqwest::Client,
    base: &Url,
    path: &str,
) -> Result<reqwest::Response, String> {
    let url = base.join(path).map_err(|_| "检查地址无效")?;
    client
        .get(url)
        .send()
        .await
        .map_err(|_| "实例不可达、TLS 校验失败或请求超时".to_string())
}

pub(super) async fn read_json<T: serde::de::DeserializeOwned>(
    mut response: reqwest::Response,
) -> Result<T, String> {
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "读取实例响应失败")? {
        if data.len() + chunk.len() > 65536 {
            return Err("实例响应过大".into());
        }
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&data).map_err(|_| "不是受支持的 CloudCLI 响应".to_string())
}

async fn probe_with(client: &reqwest::Client, base: &Url) -> Result<Health, String> {
    let response = request(client, base, "health").await?;
    if !response.status().is_success() {
        return Err(format!("健康检查返回 HTTP {}", response.status().as_u16()));
    }
    let health: Health = read_json(response).await?;
    if health.status != "ok" || health.install_mode.is_empty() {
        return Err("CloudCLI 尚未就绪".into());
    }
    Ok(health)
}

pub async fn probe(base: &Url) -> Result<Health, String> {
    probe_with(&client(base)?, base).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionCheck {
    health: Health,
    pub needs_setup: bool,
    pub enterprise_sso: bool,
    owner_ready: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthStatus {
    pub needs_setup: bool,
    #[serde(default)]
    pub enterprise_sso: bool,
    owner_ready: Option<bool>,
}

pub async fn check(base: &Url) -> Result<ConnectionCheck, String> {
    let client = client(base)?;
    let health = probe_with(&client, base).await?;
    let response = request(&client, base, "api/auth/status").await?;
    if !response.status().is_success() {
        return Err(format!(
            "CloudCLI 可达，但登录入口返回 HTTP {}。请检查目标机的登录配置及反向代理。",
            response.status().as_u16()
        ));
    }
    let status: AuthStatus = read_json(response)
        .await
        .map_err(|_| "CloudCLI 可达，但登录状态无法识别。请检查目标机的登录配置。")?;
    Ok(ConnectionCheck {
        health,
        needs_setup: status.needs_setup,
        enterprise_sso: status.enterprise_sso,
        owner_ready: status.owner_ready.unwrap_or(!status.needs_setup),
    })
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

#[derive(Deserialize)]
struct LoginResponse {
    success: bool,
    token: String,
}

pub async fn login(base: &Url, credentials: Credentials) -> Result<String, String> {
    authenticate(base, credentials, false).await
}

pub(super) async fn authenticate(base: &Url, credentials: Credentials, register: bool) -> Result<String, String> {
    if credentials.username.trim().is_empty()
        || credentials.password.is_empty()
        || credentials.username.len() > 256
        || credentials.password.len() > 4096
    {
        return Err("请输入有效的 CloudCLI 用户名和密码".into());
    }
    let endpoint = base.join(if register { "api/auth/register" } else { "api/auth/login" }).map_err(|_| "登录地址无效")?;
    let response = client(base)?
        .post(endpoint)
        .json(&credentials)
        .send()
        .await
        .map_err(|_| "无法连接目标 CloudCLI 登录服务")?;
    match response.status() {
        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => {
            return Err("目标 CloudCLI 拒绝登录，请检查用户名、密码和服务端登录配置。".into());
        }
        reqwest::StatusCode::TOO_MANY_REQUESTS => return Err("登录尝试过多，请稍后重试。".into()),
        status if !status.is_success() => {
            return Err(format!("目标 CloudCLI 登录返回 HTTP {}。", status.as_u16()));
        }
        _ => {}
    }
    let login: LoginResponse = read_json(response).await?;
    if !login.success || !session_token(&login.token) {
        return Err("目标 CloudCLI 没有返回可用的登录会话。".into());
    }
    Ok(login.token)
}

fn session_token(token: &str) -> bool {
    token.len() <= 8192
        && token.split('.').count() == 3
        && token.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

pub fn session_script(base: &Url, token: &str, handoff: &str, managed: bool, resume: bool) -> String {
    // WebKit runs this before CloudCLI reads its auth-token key. The session
    // marker prevents an automatic login after a reload or an explicit logout.
    let parameters = serde_json::json!({
        "origin": base.origin().ascii_serialization(),
        "path": base.path(),
        "token": token,
        "managed": managed, "resume": resume,
        "marker": format!("lingmiao-session:{handoff}"),
    });
    format!(
        "({})({parameters});",
        include_str!("session_handoff.js").trim()
    )
}

/// Validate the exact HTTPS team endpoint; old personal/local path-prefix
/// connections are unaffected. Only a SHA-256 challenge reaches the browser.
pub fn enterprise_handoff(base: &Url, verifier: &str) -> Result<(Url, Url, String), String> {
    enterprise_handoff_mode(base, verifier, false)
}

fn enterprise_handoff_mode(base: &Url, verifier: &str, silent: bool) -> Result<(Url, Url, String), String> {
    if base.scheme() != "https" || base.path() != "/" || base.port().is_some()
        || is_loopback(base) || base.host_str().is_none()
        || !base.host_str().unwrap_or_default().contains('.')
        || !base.username().is_empty() || base.password().is_some()
        || base.query().is_some() || base.fragment().is_some()
        || verifier.len() != 64 || !verifier.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("企业登录要求独立 HTTPS 域名和安全的一次性交接".into());
    }
    let challenge: String = Sha256::digest(verifier.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
    let mut start = base.join("api/auth/oidc/desktop/start").map_err(|_| "企业登录地址无效")?;
    start.query_pairs_mut().append_pair("challenge", &challenge);
    let wait = base.join("api/auth/oidc/desktop/wait").map_err(|_| "企业登录地址无效")?;
    let fingerprint = challenge[..12].to_uppercase();
    let params = serde_json::json!({
        "origin": base.origin().ascii_serialization(),
        "verifier": verifier,
        "fingerprint": fingerprint,
        "silent": silent,
    });
    let script = format!("({})({params});", include_str!("enterprise_handoff.js").trim());
    Ok((start, wait, script))
}

const NATIVE_COOKIE: &str = "__Host-agent_os_cloudcli_native";
const SESSION_COOKIE: &str = "__Host-agent_os_cloudcli";

fn native_client() -> Result<reqwest::Client,String> {
    reqwest::Client::builder().https_only(true)
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none()).build()
        .map_err(|_| "无法初始化企业会话连接".into())
}

fn cookie_value(view:&tauri::Webview, target:&Url, name:&str, prefix:&str) -> Result<Option<String>,String> {
    let cookies=view.cookies_for_url(target.clone()).map_err(|_| "无法读取企业工作区会话状态")?;
    let mut values=cookies.iter().filter(|c| c.name()==name);
    let Some(cookie)=values.next() else {return Ok(None)};
    let value=cookie.value();
    if values.next().is_some() || !value.strip_prefix(prefix).is_some_and(|s|
        s.len()==43 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b==b'-' || b==b'_')) {
        return Err("企业工作区会话格式无效".into());
    }
    Ok(Some(value.to_owned()))
}

pub(crate) enum NativeSession { Ready, Waiting, Expired(Option<String>) }

pub(crate) async fn native_session(view:&tauri::Webview, target:&Url) -> Result<NativeSession,String> {
    let session=cookie_value(view,target,SESSION_COOKIE,"ccli_sso_")?;
    let marker=cookie_value(view,target,NATIVE_COOKIE,"")?;
    let Some(session)=session else {
        if view.url().ok().is_some_and(|url| url.origin()==target.origin() &&
            url.path()=="/api/auth/oidc/desktop/wait") {
            return Ok(NativeSession::Waiting);
        }
        return Ok(NativeSession::Expired(marker));
    };
    let url=target.join("api/auth/oidc/session").map_err(|_| "实例会话地址无效")?;
    let response=native_client()?.get(url)
        .header("X-Agent-OS-CSRF","1")
        .header(reqwest::header::COOKIE,format!("{SESSION_COOKIE}={session}"))
        .send().await.map_err(|_| "实例会话暂不可达")?;
    match response.status().as_u16() {
        200=>{
            let body:serde_json::Value=read_json(response).await?;
            let actor=body.get("actor").ok_or("实例会话响应无效")?;
            let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .map_err(|_|"系统时间无效")?.as_millis();
            if !["issuer","subject","instanceId","sessionId"].iter().all(|key|
                actor.get(*key).and_then(|v|v.as_str()).is_some_and(|v|!v.is_empty())) ||
                !body.get("expiresAt").and_then(|v|v.as_u64()).is_some_and(|v|(v as u128)>now) {
                return Err("实例会话响应无效，请稍后重试。".into());
            }
            Ok(NativeSession::Ready)
        },
        401=>Ok(NativeSession::Expired(marker)),
        _=>Err("实例会话核验暂不可用，请稍后重试。".into()),
    }
}

// The exchanged token only goes to the exact authorized target, never to a
// WebView. Its HttpOnly session cookie is issued by the existing one-use redeem.
pub(crate) async fn native_handoff(base:&Url, verifier:&str, token:&str, resume:Option<&str>) -> Result<(Url,Url,String),String> {
    let handoff=enterprise_handoff_mode(base,verifier,true)?;
    let challenge=handoff.0.query_pairs().find(|(k,_)| k=="challenge")
        .ok_or("企业交接参数无效")?.1.into_owned();
    let mut body=serde_json::json!({"challenge":challenge});
    if let Some(marker)=resume {body["resume"]=serde_json::json!(marker);}
    let endpoint=base.join("api/auth/oidc/desktop/native").map_err(|_| "企业免登地址无效")?;
    let response=native_client()?.post(endpoint).bearer_auth(token).json(&body)
        .send().await.map_err(|_| "实例免登暂不可用，网络恢复后可重试。")?;
    match response.status().as_u16() {
        200=>{},
        401|403=>return Err("实例拒绝当前企业身份，请核对员工及实例授权。".into()),
        404=>return Err("目标实例尚未升级企业免登服务，请联系管理员。".into()),
        409=>return Err("实例恢复标记失效，请在下拉框重新连接，无需再次登录企业账号。".into()),
        _=>return Err("实例免登服务暂不可用，请稍后重试。".into()),
    }
    let result:serde_json::Value=read_json(response).await?;
    if result.get("ready").and_then(|v|v.as_bool())!=Some(true) {
        return Err("实例未确认安全会话交接。".into());
    }
    Ok(handoff)
}

pub(crate) async fn native_logout(view:&tauri::Webview,target:&Url) -> Result<(),String> {
    let mut values=Vec::new();
    for (name,prefix) in [(SESSION_COOKIE,"ccli_sso_"),(NATIVE_COOKIE,"")] {
        if let Some(value)=cookie_value(view,target,name,prefix)? {values.push(format!("{name}={value}"));}
    }
    if values.is_empty(){return Ok(());}
    let endpoint=target.join("api/auth/oidc/logout").map_err(|_| "企业退出地址无效")?;
    let response=native_client()?.post(endpoint)
        .header(reqwest::header::ORIGIN,target.origin().ascii_serialization())
        .header("X-Agent-OS-CSRF","1").header(reqwest::header::COOKIE,values.join("; "))
        .timeout(Duration::from_secs(4)).send().await.map_err(|_| "实例退出请求未确认")?;
    if !response.status().is_success(){return Err("实例退出请求未确认".into());}
    Ok(())
}

impl ConnectionCheck {
    pub fn supports_enterprise(&self) -> bool {
        self.enterprise_sso && self.owner_ready && !self.needs_setup
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enterprise_handoff_has_exact_origin_and_no_verifier_in_browser_url() {
        let verifier = "a".repeat(64);
        let base = normalize("https://cloudcli.example.com").unwrap();
        let (start, wait, script) = enterprise_handoff(&base, &verifier).unwrap();
        assert_eq!(start.path(), "/api/auth/oidc/desktop/start");
        let challenge = start.query_pairs().find(|(k, _)| k == "challenge").unwrap().1.into_owned();
        assert_eq!(challenge.len(), 64);
        assert_ne!(challenge, verifier);
        assert!(!start.as_str().contains(&verifier));
        assert_eq!(wait.as_str(), "https://cloudcli.example.com/api/auth/oidc/desktop/wait");
        assert!(script.contains(&verifier));
        assert!(script.contains(&challenge[..12].to_uppercase()));
        for raw in ["http://127.0.0.1:3001", "https://cloudcli.example.com/path", "https://cloudcli.example.com:8443"] {
            assert!(enterprise_handoff(&normalize(raw).unwrap(), &verifier).is_err());
        }
        assert!(enterprise_handoff(&base, "invalid").is_err());
    }
    #[test]
    fn url_policy() {
        assert_eq!(
            normalize("https://example.com/cloud").unwrap().as_str(),
            "https://example.com/cloud/"
        );
        assert!(normalize("http://127.0.0.1:3001").is_ok());
        for url in [
            "http://example.com",
            "file:///tmp/test",
            "https://u:p@example.com",
            "https://example.com?token=secret",
            "https://example.com/#x",
            "http://tauri.localhost",
            "https://tauri.localhost",
            "javascript:alert(1)",
            "http://192.168.1.2",
        ] {
            assert!(normalize(url).is_err(), "{url}");
        }
    }
    #[test]
    fn health_keeps_prefix() {
        assert_eq!(
            normalize("https://example.com/cli")
                .unwrap()
                .join("health")
                .unwrap()
                .as_str(),
            "https://example.com/cli/health"
        );
    }
    #[test]
    fn connection_check_uses_target_login_status() {
        use std::io::{BufRead, BufReader, Write};

        for (auth_status, auth_json, expected) in [
            (
                "200 OK",
                r#"{"needsSetup":true,"isAuthenticated":false}"#,
                Ok(true),
            ),
            (
                "200 OK",
                r#"{"needsSetup":false,"isAuthenticated":false}"#,
                Ok(false),
            ),
            (
                "401 Unauthorized",
                r#"{"error":"Invalid API key"}"#,
                Err("HTTP 401"),
            ),
        ] {
            let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let address = socket.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                for (path, status, body) in [
                    (
                        "/cloud/health",
                        "200 OK",
                        r#"{"status":"ok","installMode":"npm"}"#,
                    ),
                    ("/cloud/api/auth/status", auth_status, auth_json),
                ] {
                    let (mut connection, _) = socket.accept().unwrap();
                    connection
                        .set_read_timeout(Some(Duration::from_secs(4)))
                        .unwrap();
                    let mut reader = BufReader::new(&mut connection);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    assert_eq!(line.trim_end(), format!("GET {path} HTTP/1.1"));
                    loop {
                        line.clear();
                        reader.read_line(&mut line).unwrap();
                        if line.trim_end().is_empty() {
                            break;
                        }
                    }
                    write!(
                        connection,
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    ).unwrap();
                }
            });
            let base = normalize(&format!("http://{address}/cloud")).unwrap();
            let actual = tauri::async_runtime::block_on(check(&base));
            match expected {
                Ok(needs_setup) => assert_eq!(actual.ok().unwrap().needs_setup, needs_setup),
                Err(message) => assert!(actual.err().unwrap().contains(message)),
            }
            server.join().unwrap();
        }
    }
    #[test]
    fn login_posts_credentials_to_target_and_returns_only_the_session() {
        use std::io::{BufRead, BufReader, Read, Write};
        for (status, body, accept) in [
            (
                "200 OK",
                r#"{"success":true,"token":"header.payload.signature"}"#,
                true,
            ),
            (
                "401 Unauthorized",
                r#"{"error":"Invalid credentials"}"#,
                false,
            ),
            ("200 OK", r#"{"success":true,"token":"invalid"}"#, false),
        ] {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(4)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line.trim_end(), "POST /cloud/api/auth/login HTTP/1.1");
                let mut length = None;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line.trim_end().is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = Some(value.trim().parse::<usize>().unwrap());
                    }
                }
                let mut payload = vec![0; length.unwrap()];
                reader.read_exact(&mut payload).unwrap();
                let data: serde_json::Value = serde_json::from_slice(&payload).unwrap();
                assert_eq!(
                    data,
                    serde_json::json!({"username":"demo","password":"fixture-only"})
                );
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let base = normalize(&format!("http://{address}/cloud")).unwrap();
            let result = tauri::async_runtime::block_on(login(
                &base,
                Credentials {
                    username: "demo".into(),
                    password: "fixture-only".into(),
                },
            ));
            if accept {
                assert_eq!(result.unwrap(), "header.payload.signature");
            } else {
                assert!(result.is_err());
            }
            server.join().unwrap();
        }
    }
}
