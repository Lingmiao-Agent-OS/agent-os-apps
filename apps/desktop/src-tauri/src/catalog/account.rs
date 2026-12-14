//! The shell can request an account or the current directory, never a token.
//! Refresh credentials are bound to one IAM + Console pair inside the OS vault.
use super::*;
use reqwest::StatusCode;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::de::DeserializeOwned;

const STORAGE: &str = "无法访问系统凭据库，请解锁后重试。";
const ACCESS_REJECTED: &str = "企业服务未接受当前访问凭证，请重试验证。";
const EXPIRED: &str = "企业登录已失效，请重新登录。";
const OFFLINE: &str = "无法访问企业服务，请检查网络和企业目录地址后重试。";
const UPGRADE: &str = "管理中心尚未提供员工身份信息，请联系管理员升级企业目录服务。";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Profile {
    username: String,
    display_name: String,
}

impl Profile {
    fn verified(self, expected: &str) -> Result<Self, String> {
        if self.username.is_empty()
            || self.username.chars().count() > 255
            || self.display_name.trim().is_empty()
            || self.display_name.chars().count() > 255
            || self
                .username
                .chars()
                .chain(self.display_name.chars())
                .any(char::is_control)
        {
            return Err("管理中心返回的员工信息无效。".into());
        }
        if !self.username.eq_ignore_ascii_case(expected) {
            return Err("浏览器登录的账号与所填员工用户名不一致。请重新登录，在浏览器无痕窗口打开验证地址并输入校验码。".into());
        }
        Ok(self)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    issuer: String,
    console: String,
    username: String,
    refresh: String,
}

fn vault() -> Result<keyring::Entry, String> {
    keyring::Entry::new("com.lingmiaoai.cloudcli.shell.employee", "catalog-v1")
        .map_err(|_| STORAGE.into())
}

fn read(entry: &keyring::Entry) -> Result<Option<Saved>, String> {
    match entry.get_secret() {
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(STORAGE.into()),
        Ok(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|_| STORAGE.into()),
    }
}
fn forget(entry: &keyring::Entry) -> Result<(), String> {
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err("企业凭据未能从系统凭据库移除，请解锁凭据库后重试退出。".into()),
    }
}

struct Account {
    client: reqwest::Client,
    issuer: Url,
    console: Url,
    profile: Profile,
    access: String,
    refresh: Option<String>,
    renewed_by: Instant,
    remembered: bool,
}

pub(super) fn credentials(t: DeviceToken) -> Result<(String, Option<String>, Instant), String> {
    let value = t.access_token.ok_or("企业登录凭证格式无效。")?;
    if t.error.is_some()
        || !t
            .token_type
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("Bearer"))
        || !opaque(&value, 32768)
        || value.split('.').count() != 3
        || t.refresh_token
            .as_deref()
            .is_some_and(|s| !opaque(s, 32768))
    {
        return Err("企业登录凭证格式无效。".into());
    }
    Ok((
        value,
        t.refresh_token,
        Instant::now() + Duration::from_secs(t.expires_in.unwrap_or(240).clamp(15, 300) - 10),
    ))
}

fn rejection(status: StatusCode, profile: bool) -> &'static str {
    match status {
        StatusCode::UNAUTHORIZED => ACCESS_REJECTED,
        StatusCode::FORBIDDEN if profile => {
            "无法核验员工身份，请确认企业账号已启用，且管理中心已升级。"
        }
        StatusCode::FORBIDDEN => {
            "缺少应用权限，请管理员在「身份中心 → 账户 → 角色」检查灵妙 APP 和 CloudCLI 两项授权。"
        }
        StatusCode::NOT_FOUND => "企业目录接口不存在，请检查管理中心地址或服务版本。",
        StatusCode::TOO_MANY_REQUESTS => "查询过于频繁，请稍后刷新。",
        s if s.is_server_error() => "企业目录服务暂时不可用，请稍后重试或联系管理员。",
        _ => "企业目录响应异常，请检查管理中心地址或代理配置。",
    }
}

impl Account {
    fn from_saved(saved: Saved) -> Result<Self, String> {
        let issuer = exact_https(&saved.issuer, REALM)?;
        let console = exact_https(&saved.console, "/")?;
        if issuer.origin() == console.origin() || !opaque(&saved.refresh, 32768) {
            return Err(EXPIRED.into());
        }
        Ok(Self {
            client: http_client()?,
            issuer,
            console,
            profile: Profile {
                username: saved.username,
                display_name: String::new(),
            },
            access: String::new(),
            refresh: Some(saved.refresh),
            renewed_by: Instant::now(),
            remembered: true,
        })
    }
    fn persist(&mut self) -> Result<(), String> {
        self.remembered = false;
        let Some(refresh) = &self.refresh else {
            return Ok(());
        };
        let saved = Saved {
            issuer: self.issuer.to_string(),
            console: self.console.to_string(),
            username: self.profile.username.clone(),
            refresh: refresh.clone(),
        };
        let bytes = serde_json::to_vec(&saved).map_err(|_| STORAGE)?;
        let entry = vault()?;
        if entry.set_secret(&bytes).is_err() {
            forget(&entry)?;
            return Ok(());
        }
        self.remembered = true;
        Ok(())
    }
    async fn fetch<T: DeserializeOwned>(&self, profile: bool) -> Result<T, String> {
        let endpoint = self.console.join(PATH).map_err(|_| OFFLINE)?;
        let value = &self.access;
        let mut request = self.client.get(endpoint).bearer_auth(value);
        if profile {
            request = request.header("X-Lingmiao-View", "profile");
        }
        let response = request.send().await.map_err(|_| OFFLINE)?;
        if !response.status().is_success() {
            // An API 401 is not proof that the device refresh token was revoked.
            return Err(rejection(response.status(), profile).into());
        }
        if profile {
            let body: serde_json::Value = json(response).await?;
            if body.get("instances").is_some() {
                return Err(UPGRADE.into());
            }
            return serde_json::from_value(body).map_err(|_| "管理中心员工资料格式无效。".into());
        }
        json(response).await
    }
    async fn verify(&mut self) -> Result<(), String> {
        let p: Profile = self.fetch(true).await?;
        self.profile = p.verified(&self.profile.username)?;
        Ok(())
    }
    async fn renew(&mut self) -> Result<(), String> {
        let refresh = self.refresh.as_deref().ok_or(EXPIRED)?;
        let endpoint = format!("{}/protocol/openid-connect/token", self.issuer);
        let response = self
            .client
            .post(endpoint)
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", CLIENT),
                ("refresh_token", refresh),
            ])
            .send()
            .await
            .map_err(|_| OFFLINE)?;
        let status = response.status();
        if status.is_server_error() {
            return Err(OFFLINE.into());
        }
        let token: DeviceToken = json(response).await?;
        if !status.is_success() {
            return Err(if token.error.as_deref() == Some("invalid_grant") {
                EXPIRED
            } else {
                OFFLINE
            }
            .into());
        }
        let (value, rotated, expiry) = credentials(token)?;
        self.access = value;
        if rotated.is_some() {
            self.refresh = rotated;
        }
        // Save a rotated credential before a transient profile/network error can lose it.
        // Do not use an unverified rotation on a later retry.
        self.renewed_by = Instant::now();
        self.persist()?;
        self.verify().await?;
        self.renewed_by = expiry;
        Ok(())
    }
    async fn revoke(&self) {
        if let Some(refresh) = &self.refresh {
            let _ = self
                .client
                .post(format!("{}/protocol/openid-connect/revoke", self.issuer))
                .timeout(Duration::from_secs(3))
                .form(&[
                    ("client_id", CLIENT),
                    ("token", refresh.as_str()),
                    ("token_type_hint", "refresh_token"),
                ])
                .send()
                .await;
        }
    }
    fn signed_in(&self) -> Poll {
        Poll {
            status: "signedIn",
            retry_after_ms: 0,
            employee: Some(self.profile.clone()),
            remembered: self.remembered,
            console: self.console.origin().ascii_serialization(),
        }
    }
}

#[derive(Default)]
pub struct Session {
    pub pending: Option<(Pending, String)>,
    account: Option<Account>,
}
#[derive(Serialize)]
pub struct Listing {
    pub instances: Vec<Instance>,
    pub remembered: bool,
}

impl Session {
    pub fn signed_in(&self) -> bool {
        self.account.is_some()
    }

    pub async fn poll(&mut self) -> Result<Poll, String> {
        let (mut flow, expected) = self.pending.take().ok_or("没有进行中的企业认证")?;
        let token = match flow.exchange().await? {
            Err(delay) => {
                self.pending = Some((flow, expected));
                return Ok(waiting(delay));
            }
            Ok(token) => token,
        };
        let (value, refresh, expiry) = credentials(token)?;
        let mut account = Account {
            client: flow.client,
            issuer: flow.issuer,
            console: flow.console,
            profile: Profile {
                username: expected,
                display_name: String::new(),
            },
            access: value,
            refresh,
            renewed_by: expiry,
            remembered: false,
        };
        if let Err(e) = account.verify().await.and_then(|_| account.persist()) {
            account.revoke().await;
            return Err(e);
        }
        let result = account.signed_in();
        self.account = Some(account);
        Ok(result)
    }
    pub async fn restore(&mut self) -> Result<Option<Poll>, String> {
        if let Some(a) = self.account.as_ref() {
            return Ok(Some(a.signed_in()));
        }
        if self.pending.is_some() {
            return Ok(None);
        }
        let entry = vault()?;
        let Some(saved) = read(&entry)? else {
            return Ok(None);
        };
        let mut a = Account::from_saved(saved)?;
        if let Err(err) = a.renew().await {
            if err == EXPIRED {
                forget(&entry)?;
                return Ok(None);
            }
            return Err(err);
        }
        let result = a.signed_in();
        self.account = Some(a);
        Ok(Some(result))
    }
    // Native only; bind the distribution API to this exact identity deployment.
    pub(crate) async fn distribution_access(&mut self, issuer: &str, console: &str) -> Result<&str, String> {
        let expected_issuer = exact_https(issuer, REALM)?;
        let expected_console = exact_https(console, "/")?;
        let a = self.account.as_mut().ok_or(EXPIRED)?;
        if a.issuer != expected_issuer || a.console != expected_console {
            return Err("当前企业账号与工作台发行服务不匹配，请联系管理员。".into());
        }
        if Instant::now() >= a.renewed_by {
            a.renew().await?;
        }
        Ok(&a.access)
    }

    // Obtain a short-lived, exact-audience credential from the trusted
    // Console. The catalog/distribution bearer never leaves the Console.
    pub(crate) async fn instance_ticket(&mut self, target: &Url, expected_id: &str) -> Result<String, String> {
        let rows = self.instances().await?;
        let item = rows.instances.iter().find(|row|
            row.matches(expected_id, target))
            .ok_or("该实例的授权已变更，请刷新列表。")?;
        let a = self.account.as_mut().ok_or(EXPIRED)?;
        let origin = target.origin().ascii_serialization();
        let endpoint = a.console.join("/api/employee/instance-session").map_err(|_| OFFLINE)?;
        let response = a.client.post(endpoint).bearer_auth(&a.access)
            .json(&serde_json::json!({"instanceId":item.instance_id,"origin":origin}))
            .send().await.map_err(|_| OFFLINE)?;
        match response.status() {
            StatusCode::OK => {},
            StatusCode::NOT_FOUND => return Err("管理中心尚未启用统一实例免登，请联系管理员升级。".into()),
            StatusCode::UNAUTHORIZED => return Err(ACCESS_REJECTED.into()),
            StatusCode::FORBIDDEN => return Err("当前员工没有该实例的访问权限。".into()),
            _ => return Err("企业实例免登服务暂不可用，请稍后重试。".into()),
        }
        #[derive(Deserialize)]
        #[serde(rename_all="camelCase", deny_unknown_fields)]
        struct Ticket { instance_id: String, origin: String, access_token: String }
        let t: Ticket = json(response).await?;
        if t.instance_id != item.instance_id || t.origin != origin ||
            t.access_token == a.access || !scoped_ticket(&t.access_token, a.issuer.as_str(), &item.instance_id) {
            return Err("企业实例凭据范围不匹配，已停止连接。".into());
        }
        Ok(t.access_token)
    }

    // Keep the original employee IAM session fresh independently of any
    // particular CloudCLI view. IAM still verifies each refresh and profile.
    pub(crate) async fn keepalive(&mut self) -> Result<&'static str, String> {
        let Some(a)=self.account.as_mut() else {return Ok("inactive")};
        if Instant::now() + Duration::from_secs(45) >= a.renewed_by {
            match a.renew().await {
                Ok(())=>{},
                Err(e) if e==EXPIRED=>return Ok("expired"),
                Err(e)=>return Err(e),
            }
        }
        Ok("ready")
    }

    pub async fn instances(&mut self) -> Result<Listing, String> {
        let a = self.account.as_mut().ok_or(EXPIRED)?;
        if Instant::now() >= a.renewed_by {
            a.renew().await?;
        }
        let rows: Directory = match a.fetch(false).await {
            Err(e) if e == ACCESS_REJECTED => {
                a.renew().await?;
                a.fetch(false).await?
            }
            result => result?,
        };
        Ok(Listing {
            instances: validate(rows, &a.issuer, &a.console)?,
            remembered: a.remembered,
        })
    }
    pub async fn listing(&mut self) -> Result<Option<Listing>, String> {
        match self.instances().await {
            Err(e) if e == EXPIRED => Ok(None),
            other => other.map(Some),
        }
    }
    pub async fn logout(&mut self) -> Result<(), String> {
        self.pending = None;
        let entry = vault()?;
        let saved = if self.account.is_none() {
            read(&entry).ok().flatten()
        } else {
            None
        };
        forget(&entry)?;
        if let Some(a) = self
            .account
            .take()
            .or_else(|| saved.and_then(|s| Account::from_saved(s).ok()))
        {
            a.revoke().await;
        }
        Ok(())
    }
}

// This is only a local scope guard. The target Broker verifies the actual
// signature, active IAM session and fresh target roles before issuing cookies.
fn scoped_ticket(token: &str, issuer: &str, instance_id: &str) -> bool {
    if !opaque(token, 32768) { return false; }
    let parts: Vec<_> = token.split('.').collect();
    if parts.len()!=3 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b==b'-' || b==b'_')) {
        return false;
    }
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(parts[1]) else { return false; };
    let Ok(claim) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return false; };
    let audience = format!("agent-os-cloudcli-instance-{instance_id}");
    let aud = &claim["aud"];
    let exact = aud.as_str()==Some(audience.as_str()) ||
        aud.as_array().is_some_and(|v| v.len()==1 && v[0].as_str()==Some(audience.as_str()));
    let Ok(time) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else { return false; };
    let now = time.as_secs();
    exact && claim["iss"].as_str()==Some(issuer) &&
        claim["azp"].as_str()==Some("agent-os-lingmiao-instance-exchange") &&
        claim["typ"].as_str()==Some("Bearer") &&
        claim["sub"].as_str().is_some_and(|s| !s.is_empty()) &&
        claim["exp"].as_u64().is_some_and(|exp| exp>now && exp<=now+130) &&
        claim["resource_access"].as_object().is_some_and(|roles|
            roles.len()==1 && roles.get(&audience).and_then(|v| v["roles"].as_array())
                .is_some_and(|v| v.iter().any(|r| r.as_str()==Some("cloudcli-access"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Saved {
        Saved {
            issuer: "https://iam.test/realms/agent-os".into(),
            console: "https://console.test/".into(),
            username: "staff01".into(),
            refresh: "private-fixture".into(),
        }
    }

    #[test]
    fn only_one_instance_audience_leaves_the_native_host() {
        let exp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()+60;
        let issuer="https://iam.test/realms/agent-os";
        let target="agent-os-cloudcli-instance-dev-a";
        let mut claim=serde_json::json!({"iss":issuer,"azp":"agent-os-lingmiao-instance-exchange","typ":"Bearer",
            "sub":"employee","aud":target,"exp":exp,"resource_access":{(target):{"roles":["cloudcli-access"]}}});
        let encode=|v:&serde_json::Value| format!("header.{}.signature", URL_SAFE_NO_PAD.encode(v.to_string()));
        assert!(scoped_ticket(&encode(&claim),issuer,"dev-a"));
        claim["aud"]=serde_json::json!([target,"agent-os-distribution-api"]);
        assert!(!scoped_ticket(&encode(&claim),issuer,"dev-a"));
        claim["aud"]=serde_json::json!(target);
        assert!(!scoped_ticket(&encode(&claim),issuer,"dev-b"));
        claim["azp"]=serde_json::json!(CLIENT);
        assert!(!scoped_ticket(&encode(&claim),issuer,"dev-a"));
    }

    #[test]
    fn existing_browser_identity_must_match_requested_employee() {
        let p = Profile {
            username: "staff01".into(),
            display_name: "李明".into(),
        };
        assert!(p.clone().verified("STAFF01").is_ok());
        assert!(p.clone().verified("admin").is_err());
        assert!(p.verified("").is_err());
        assert!(serde_json::from_str::<Profile>(r#"{"instances":[]}"#).is_err());
        assert!(serde_json::from_str::<Profile>(
            r#"{"username":"ok","displayName":"ok","roles":[]}"#
        )
        .is_err());
    }

    #[test]
    fn vault_roundtrip_deletion_and_binding() {
        let entry =
            keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
        assert!(read(&entry).unwrap().is_none());
        entry
            .set_secret(&serde_json::to_vec(&sample()).unwrap())
            .unwrap();
        let mut saved = read(&entry).unwrap().unwrap();
        assert_eq!(saved.refresh, "private-fixture");
        saved.console = "https://iam.test".into();
        assert!(Account::from_saved(saved).is_err());
        let mut saved = sample();
        saved.issuer = "http://iam.test/realms/agent-os".into();
        assert!(Account::from_saved(saved).is_err());
        forget(&entry).unwrap();
        forget(&entry).unwrap();
        assert!(read(&entry).unwrap().is_none());
    }

    #[test]
    fn webview_projection_never_contains_credentials_or_directory() {
        tauri::async_runtime::block_on(async {
            let mut a = Account::from_saved(sample()).unwrap();
            a.access = "sensitive.session.token".into();
            a.profile.display_name = "李明".into();
            let result = serde_json::to_value(a.signed_in()).unwrap();
            assert_eq!(
                result,
                serde_json::json!({"status":"signedIn","retryAfterMs":0,
                "employee":{"username":"staff01","displayName":"李明"},
                "remembered":true,"console":"https://console.test"})
            );
        })
    }

    #[test]
    fn error_kinds_are_distinct_and_opaque_credentials_are_checked() {
        assert_ne!(rejection(StatusCode::UNAUTHORIZED, false), EXPIRED);
        assert_ne!(
            rejection(StatusCode::FORBIDDEN, true),
            rejection(StatusCode::FORBIDDEN, false)
        );
        assert_ne!(
            rejection(StatusCode::BAD_GATEWAY, false),
            rejection(StatusCode::FORBIDDEN, false)
        );
        let t = |v: &str| DeviceToken {
            access_token: Some("a.b.c".into()),
            refresh_token: Some(v.into()),
            token_type: Some("Bearer".into()),
            expires_in: Some(300),
            error: None,
        };
        assert!(credentials(t("bad credential")).is_err());
        assert!(credentials(t("valid")).is_ok());
    }
}
