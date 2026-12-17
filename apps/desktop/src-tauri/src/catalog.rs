//! Native-only employee directory authorization. Device and access tokens never reach a webview.
mod account;
pub use account::{Session, Listing, Diagnostics};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, time::{Duration, Instant}};
use url::Url;

const CLIENT: &str = "agent-os-lingmiao-catalog";
const REALM: &str = "/realms/agent-os";
const PATH: &str = "/api/employee/instances";

fn exact_https(raw: &str, path: &str) -> Result<Url, String> {
    let u = Url::parse(raw.trim()).map_err(|_| "企业目录地址无效")?;
    let host = u.host_str().ok_or("企业目录域名无效")?;
    if u.scheme() != "https" || u.port().is_some() || !u.username().is_empty()
        || u.password().is_some() || u.query().is_some() || u.fragment().is_some()
        || u.path() != path || !host.contains('.') || host.parse::<std::net::IpAddr>().is_ok()
        || ["tauri.localhost", "ipc.localhost", "asset.localhost", "app.localhost"].contains(&host)
        || host.split('.').any(|p| p.is_empty() || p.len()>63 || p.starts_with('-') || p.ends_with('-')
            || !p.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b==b'-'))
    {
        return Err("企业目录要求精确 HTTPS 域名，不允许凭证、端口或额外路径".into());
    }
    let canonical = format!("https://{host}{path}");
    if raw.trim() != canonical && !(path == "/" && raw.trim() == format!("https://{host}")) {
        return Err("请输入规范的 HTTPS 地址".into());
    }
    Ok(u)
}

pub(crate) async fn json<T: serde::de::DeserializeOwned>(mut response: reqwest::Response) -> Result<T,String> {
    let mut bytes = Vec::new();
    while let Some(part) = response.chunk().await.map_err(|_| "企业目录响应读取失败")? {
        if bytes.len()+part.len()>65536 { return Err("企业目录响应过大".into()); }
        bytes.extend_from_slice(&part);
    }
    serde_json::from_slice(&bytes).map_err(|_| "企业目录响应格式无效".into())
}

fn opaque(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len()<=max && value.bytes().all(|b| b.is_ascii_graphic())
}

#[derive(Deserialize)]
struct DeviceResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all="camelCase")]
pub struct Started {
    user_code: String,
    retry_after_ms: u64,
}

pub struct Pending {
    client_id: &'static str,
    client: reqwest::Client,
    issuer: Url,
    console: Url,
    device_code: String,
    expires: Instant,
    next: Instant,
    interval: Duration,
}

#[derive(Deserialize)]
struct DeviceToken {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
    token_type: Option<String>,
    error: Option<String>,
    scope: Option<String>,
}

impl DeviceToken {
    fn offline_access(&self) -> bool {
        self.scope.as_deref().is_some_and(|scope|
            scope.split_ascii_whitespace().any(|s| s == "offline_access"))
    }
}

#[derive(Deserialize, Serialize, Debug)]
#[serde(rename_all="camelCase", deny_unknown_fields)]
pub struct Instance {
    instance_id: String,
    name: String,
    pub origin: String,
}

impl Instance {
    pub fn matches(&self, id: &str, target: &Url) -> bool {
        self.instance_id == id && Url::parse(&self.origin).ok().as_ref() == Some(target)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Directory { instances: Vec<Instance> }

#[derive(Serialize)]
#[serde(rename_all="camelCase")]
pub struct Poll {
    pub status: &'static str,
    retry_after_ms: u64,
    employee: Option<account::Profile>,
    remembered: bool,
    console: String,
}
fn waiting(delay: Duration) -> Poll {
    Poll { status:"waiting", retry_after_ms:delay.as_millis().min(u64::MAX as u128) as u64, employee:None, remembered:false, console:String::new() }
}
fn validate(directory: Directory, issuer: &Url, console: &Url) -> Result<Vec<Instance>,String> {
    if directory.instances.len()>100 { return Err("企业目录实例数量超限".into()); }
    let mut ids=HashSet::new();
    let mut origins=HashSet::new();
    for instance in &directory.instances {
        let id=&instance.instance_id;
        let endpoint=exact_https(&instance.origin,"/")?;
        if id.is_empty() || id.len()>48 || !id.as_bytes()[0].is_ascii_lowercase()
            || !id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b==b'-')
            || instance.name.trim().is_empty() || instance.name.chars().count()>80
            || instance.name.chars().any(char::is_control)
            || endpoint.origin()==issuer.origin() || endpoint.origin()==console.origin()
            || !ids.insert(id.clone()) || !origins.insert(endpoint.origin().ascii_serialization()) {
            return Err("企业目录包含不符合契约的实例".into());
        }
    }
    Ok(directory.instances)
}

fn http_client() -> Result<reqwest::Client,String> {
    reqwest::Client::builder().timeout(Duration::from_secs(10))
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none()).build().map_err(|_| "企业认证初始化失败".into())
}

pub async fn start(issuer: &str, console: &str) -> Result<(Pending, Started, Url),String> {
    start_for(issuer,console,CLIENT).await
}

fn device_scope(client_id: &str) -> &'static str {
    if client_id == CLIENT { "openid offline_access" } else { "openid" }
}

pub(crate) async fn start_for(issuer:&str, console:&str, client_id:&'static str) -> Result<(Pending,Started,Url),String> {
    let issuer=exact_https(issuer, REALM)?;
    let console=exact_https(console, "/")?;
    if issuer.origin()==console.origin() { return Err("IAM 与 Console 须使用独立 HTTPS origin".into()); }
    let client=http_client()?;
    let endpoint=format!("{}/protocol/openid-connect/auth/device", issuer.as_str());
    let send = |scope: &'static str| client.post(&endpoint)
        .form(&[("client_id",client_id),("scope",scope)]).send();
    let mut response = send(device_scope(client_id)).await.map_err(|_| "无法访问企业 IAM")?;
    // Older realms may reject the optional scope before issuing any device code.
    if client_id == CLIENT && response.status() == reqwest::StatusCode::BAD_REQUEST {
        let error: DeviceToken = json(response).await?;
        if error.error.as_deref() != Some("invalid_scope") {
            return Err("企业 IAM 拒绝了设备授权请求，请联系管理员".into());
        }
        response = send("openid").await.map_err(|_| "无法访问企业 IAM")?;
    }
    if !response.status().is_success() { return Err("企业 IAM 未启用目录设备授权，请联系管理员".into()); }
    let device:DeviceResponse=json(response).await?;
    let browser=Url::parse(&device.verification_uri).map_err(|_| "企业认证地址无效")?;
    // Do not open verification_uri_complete: the employee must compare and type the displayed code.
    if browser.origin()!=issuer.origin() || browser.path()!=format!("{REALM}/device")
        || browser.query().is_some() || browser.fragment().is_some()
        || !browser.username().is_empty() || browser.password().is_some()
        || !opaque(&device.device_code,4096) || device.user_code.len()<4 || device.user_code.len()>24
        || !device.user_code.bytes().all(|b| b.is_ascii_alphanumeric() || b==b'-')
        || !(30..=900).contains(&device.expires_in) {
        return Err("企业 IAM 返回了不安全的设备认证信息".into());
    }
    let interval=Duration::from_secs(device.interval.unwrap_or(5).clamp(5,60));
    let now=Instant::now();
    let started=Started { user_code:device.user_code, retry_after_ms:interval.as_millis() as u64 };
    Ok((Pending { client_id, client, issuer, console, device_code:device.device_code,
        expires:now+Duration::from_secs(device.expires_in.min(600)), next:now+interval, interval },started,browser))
}

// Retry only within the original device-code lifetime. No new authorization
// is started, and a transient network or gateway error is not a denial.
fn retryable_device_status(status: reqwest::StatusCode) -> bool {
    status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status == reqwest::StatusCode::REQUEST_TIMEOUT
}

impl Pending {
    fn retry_transport(&mut self) -> Result<Result<DeviceToken,Duration>,String> {
        let now=Instant::now();
        if now>=self.expires { return Err("员工认证已过期，请重新登录企业账号".into()); }
        let delay=self.interval.max(Duration::from_secs(5)).min(self.expires-now);
        self.next=now+delay;
        Ok(Err(delay))
    }

    async fn exchange(&mut self) -> Result<Result<DeviceToken,Duration>,String> {
        let now=Instant::now();
        if now>=self.expires { return Err("员工认证已过期，请重新登录企业账号".into()); }
        if now<self.next { return Ok(Err(self.next-now)); }
        self.next=now+self.interval;
        let endpoint=format!("{}/protocol/openid-connect/token", self.issuer.as_str());
        let response=match self.client.post(endpoint).form(&[
            ("grant_type","urn:ietf:params:oauth:grant-type:device_code"),
            ("client_id",self.client_id),("device_code",self.device_code.as_str())])
            .send().await {
                Ok(response)=>response,
                Err(_)=>return self.retry_transport(),
            };
        let status=response.status();
        if retryable_device_status(status) { return self.retry_transport(); }
        let token:DeviceToken=match json(response).await {
            Ok(token)=>token,
            Err(e) if e=="企业目录响应读取失败"=>return self.retry_transport(),
            Err(e)=>return Err(e),
        };
        if Instant::now()>=self.expires { return Err("员工认证已过期，请重新登录企业账号".into()); }
        if !status.is_success() {
            if status==reqwest::StatusCode::BAD_REQUEST {
                match token.error.as_deref() {
                    Some("authorization_pending")=>return Ok(Err(self.interval)),
                    Some("slow_down")=>{
                        self.interval=(self.interval+Duration::from_secs(5)).min(Duration::from_secs(120));
                        self.next=Instant::now()+self.interval;
                        return Ok(Err(self.interval));
                    },
                    _=>{}
                }
            }
            return Err("员工认证被拒绝、取消或已失效".into());
        }
        Ok(Ok(token))
    }

    // Distribution uses a different client. Never persist its token in the employee session.
    pub(crate) async fn poll_token(&mut self) -> Result<Result<String,Duration>,String> {
        match self.exchange().await? {
            Ok(token) => Ok(Ok(account::credentials(token)?.0)),
            Err(delay) => Ok(Err(delay)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transient_device_status_is_not_a_denial() {
        use reqwest::StatusCode as S;
        for code in [S::BAD_GATEWAY,S::SERVICE_UNAVAILABLE,S::GATEWAY_TIMEOUT,S::TOO_MANY_REQUESTS,S::REQUEST_TIMEOUT] {
            assert!(retryable_device_status(code));
        }
        for code in [S::BAD_REQUEST,S::UNAUTHORIZED,S::FORBIDDEN,S::OK] {
            assert!(!retryable_device_status(code));
        }
    }

    #[test]
    fn only_employee_devices_request_offline_access() {
        assert_eq!(device_scope(CLIENT), "openid offline_access");
        assert_eq!(device_scope("other-client"), "openid");
    }
    #[test]
    fn exact_issuer_and_console_policy() {
        assert!(exact_https("https://iam.example.test/realms/agent-os",REALM).is_ok());
        assert!(exact_https("https://console.example.test","/").is_ok());
        for raw in ["http://console.example.test","https://127.0.0.1","https://tauri.localhost",
            "https://console.example.test:8443","https://a@console.example.test",
            "https://console.example.test/?token=secret","https://console.example.test/path",
            "https://console.example.test/#hash"] {
            assert!(exact_https(raw,"/").is_err(),"{raw}");
        }
    }
    #[test]
    fn accepts_only_exact_safe_projection() {
        let issuer=exact_https("https://iam.example.test/realms/agent-os",REALM).unwrap();
        let console=exact_https("https://console.example.test","/").unwrap();
        let input=r#"{"instances":[{"instanceId":"dev-a","name":"Dev A","origin":"https://dev-a.example.test"}]}"#;
        let rows = validate(serde_json::from_str(input).unwrap(), &issuer, &console).unwrap();
        assert_eq!(rows.len(), 1);
        let target = Url::parse("https://dev-a.example.test/").unwrap();
        assert!(rows[0].matches("dev-a", &target));
        assert!(!rows[0].matches("dev-b", &target));
        assert!(!rows[0].matches("dev-a", &Url::parse("https://dev-b.example.test").unwrap()));
        let duplicate=r#"{"instances":[{"instanceId":"dev-a","name":"A","origin":"https://dev.example.test"},{"instanceId":"dev-b","name":"B","origin":"https://dev.example.test"}]}"#;
        assert!(validate(serde_json::from_str(duplicate).unwrap(),&issuer,&console).is_err());
        assert!(validate(serde_json::from_str(&input.replace("https://dev-a.example.test","https://console.example.test")).unwrap(),&issuer,&console).is_err());
        assert!(serde_json::from_str::<Directory>(&input.replace("\"name\":", "\"secret\":\"bad\",\"name\":")).is_err());
    }
}

