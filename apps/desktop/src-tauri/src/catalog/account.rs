//! The shell can request an account or the current directory, never a token.
//! Refresh credentials are bound to one IAM + Console pair inside the OS vault.
use super::*;
use reqwest::StatusCode;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::de::DeserializeOwned;

const STORAGE: &str = "无法访问系统凭据库，请解锁后重试。";
const ACCESS_REJECTED: &str = "企业服务未接受当前访问凭证，请重试验证。";
const EXPIRED: &str = "企业登录已失效，请重新登录。";
pub(super) const RECOVERY_REQUIRED: &str = "企业续期结果无法确认，为保护账号安全，请重新验证企业账号。";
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
    // Persisted before sending a rotating refresh grant. After an interruption,
    // never blindly submit that credential again. Old vault records are ready.
    #[serde(default)]
    refresh_pending: bool,
}

const SERVICE: &str = "com.lingmiaoai.cloudcli.shell.employee";
const ACCOUNT: &str = "catalog-v1";

fn vault() -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, ACCOUNT)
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
// A single refresh transaction owns this handle. Never cache it between
// rotations: the next transaction must reconcile with the latest durable grant.
enum RotationTarget {
    Entry,
    #[cfg(target_os = "macos")]
    Mac(security_framework::os::macos::keychain_item::SecKeychainItem),
}

fn load_for_rotation(entry: &keyring::Entry) -> Result<Option<(Saved, RotationTarget)>, String> {
    #[cfg(target_os = "macos")]
    if entry.get_credential().is::<keyring::macos::MacCredential>() {
        use security_framework::os::macos::keychain::{SecKeychain, SecPreferencesDomain};
        // Match keyring's default user domain and exact service/account. Its
        // set_generic_password would read the secret again before EVERY write.
        let chain = SecKeychain::default_for_domain(SecPreferencesDomain::User)
            .map_err(|_| STORAGE)?;
        return mac_rotation_record(&chain);
    }
    Ok(read(entry)?.map(|saved| (saved, RotationTarget::Entry)))
}

#[cfg(target_os = "macos")]
fn mac_rotation_record(
    chain: &security_framework::os::macos::keychain::SecKeychain,
) -> Result<Option<(Saved, RotationTarget)>, String> {
    match chain.find_generic_password(SERVICE, ACCOUNT) {
        Ok((bytes, item)) => {
            let saved = serde_json::from_slice(bytes.as_ref()).map_err(|_| STORAGE)?;
            Ok(Some((saved, RotationTarget::Mac(item))))
        }
        Err(e) if e.code() == -25300 => Ok(None), // errSecItemNotFound
        Err(_) => Err(STORAGE.into()),
    }
}

fn forget(entry: &keyring::Entry) -> Result<(), String> {
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err("企业凭据未能从系统凭据库移除，请解锁凭据库后重试退出。".into()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefreshState { Ready, Retry, Persist, Uncertain, Expired }

impl RefreshState {
    fn terminal(self) -> Option<&'static str> {
        match self {
            Self::Uncertain => Some(RECOVERY_REQUIRED),
            Self::Expired => Some(EXPIRED),
            _ => None,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Retry => "retry",
            Self::Persist => "storage",
            Self::Uncertain => "reauth",
            Self::Expired => "expired",
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all="camelCase")]
pub struct Diagnostics {
    state: &'static str,
    remembered: bool,
    last_refresh_at: Option<u64>,
    profile_verified: bool,
}

fn unix_seconds() -> Option<u64> {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|t| t.as_secs())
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
    refresh_state: RefreshState,
    profile_pending: bool,
    last_refresh_at: Option<u64>,
    retry_after: Option<Instant>,
    storage_paused: bool,
    offline_access: bool,
    last_demand: std::time::SystemTime,
    #[cfg(test)]
    test_vault: Option<keyring::Entry>,
    #[cfg(test)]
    fail_rotation_write_once: bool,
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
            refresh_state: if saved.refresh_pending { RefreshState::Uncertain } else { RefreshState::Ready },
            profile_pending: true,
            last_refresh_at: None,
            retry_after: None,
            storage_paused: false,
            offline_access: false,
            last_demand: std::time::SystemTime::now(),
            #[cfg(test)]
            test_vault: None,
            #[cfg(test)]
            fail_rotation_write_once: false,
        })
    }
    fn with_vault<T>(&self, action: impl FnOnce(&keyring::Entry) -> Result<T, String>) -> Result<T, String> {
        #[cfg(test)]
        if let Some(entry) = &self.test_vault { return action(entry); }
        action(&vault()?)
    }

    fn persist(&mut self, pending: bool) -> Result<(), String> {
        self.persist_to(pending, &mut RotationTarget::Entry)
    }

    fn persist_to(&mut self, pending: bool, target: &mut RotationTarget) -> Result<(), String> {
        #[cfg(test)]
        if !pending && self.refresh_state == RefreshState::Persist && self.fail_rotation_write_once {
            self.fail_rotation_write_once = false;
            return Err(STORAGE.into());
        }
        let Some(refresh) = &self.refresh else {
            self.remembered = false;
            return Ok(());
        };
        let saved = Saved {
            issuer: self.issuer.to_string(),
            console: self.console.to_string(),
            username: self.profile.username.clone(),
            refresh: refresh.clone(),
            refresh_pending: pending,
        };
        let bytes = serde_json::to_vec(&saved).map_err(|_| STORAGE)?;
        // Never erase the last durable record on a write failure. In particular,
        // keep the pending marker if a rotation succeeded but cannot be saved.
        match target {
            RotationTarget::Entry => self.with_vault(|entry| entry.set_secret(&bytes).map_err(|_| STORAGE.into()))?,
            #[cfg(target_os = "macos")]
            RotationTarget::Mac(item) => item.set_password(&bytes).map_err(|_| STORAGE)?,
        }
        self.remembered = true;
        Ok(())
    }

    fn reconcile_vault(&mut self) -> Result<RotationTarget, String> {
        if !self.remembered { return Ok(RotationTarget::Entry); }
        let Some((saved, target)) = self.with_vault(load_for_rotation)? else {
            self.refresh_state = RefreshState::Expired;
            return Err(EXPIRED.into());
        };
        if saved.issuer != self.issuer.as_str() || saved.console != self.console.as_str()
            || !saved.username.eq_ignore_ascii_case(&self.profile.username) {
            self.refresh_state = RefreshState::Expired;
            return Err(EXPIRED.into());
        }
        if !opaque(&saved.refresh, 32768) || saved.refresh_pending {
            self.refresh_state = RefreshState::Uncertain;
            return Err(RECOVERY_REQUIRED.into());
        }
        // A newer durable credential for this exact identity wins over a stale
        // in-memory copy. Do not compare or expose credentials in the WebView.
        if self.refresh.as_deref() != Some(saved.refresh.as_str()) {
            self.refresh = Some(saved.refresh);
        }
        Ok(target)
    }

    fn retry_later(&mut self) {
        self.refresh_state = RefreshState::Retry;
        self.retry_after = Some(Instant::now() + Duration::from_secs(15));
    }

    fn offline_idle(&self) -> bool {
        self.offline_access && self.refresh_state == RefreshState::Ready && !self.profile_pending
            && !self.storage_paused && self.last_demand.elapsed().is_ok_and(|d| d >= Duration::from_secs(600))
    }

    async fn ensure_access(&mut self, early: bool) -> Result<(), String> {
        if let Some(err) = self.refresh_state.terminal() { return Err(err.into()); }
        if self.storage_paused { return Err(STORAGE.into()); }
        if !early {
            // On macOS Instant can pause during sleep. After a long idle the
            // bearer (at most 300s) must be renewed before serving a request.
            if self.offline_idle() { self.renewed_by = Instant::now(); }
            self.last_demand = std::time::SystemTime::now();
        }
        let threshold = if early { Duration::from_secs(45) } else { Duration::ZERO };
        if self.refresh_state == RefreshState::Persist || self.profile_pending
            || Instant::now() + threshold >= self.renewed_by {
            self.renew().await?;
        }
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
        self.profile_pending = false;
        Ok(())
    }
    async fn renew(&mut self) -> Result<(), String> {
        self.renew_from(None).await
    }

    async fn renew_from(&mut self, fresh: Option<RotationTarget>) -> Result<(), String> {
        if self.storage_paused { return Err(STORAGE.into()); }
        let result = self.rotate(fresh).await;
        if result.as_ref().err().map(String::as_str) == Some(STORAGE) {
            self.storage_paused = true;
        }
        result
    }

    async fn rotate(&mut self, fresh: Option<RotationTarget>) -> Result<(), String> {
        if let Some(err) = self.refresh_state.terminal() { return Err(err.into()); }
        if self.retry_after.is_some_and(|until| Instant::now() < until) {
            return Err(OFFLINE.into());
        }
        self.retry_after = None;
        if self.refresh_state == RefreshState::Persist {
            // A network response already rotated the credential. Retry only
            // the vault write, never the refresh request with the old token.
            self.persist(false)?;
            self.refresh_state = RefreshState::Ready;
            self.last_refresh_at = unix_seconds();
            if Instant::now() < self.renewed_by {
                return self.verify().await;
            }
        }
        if self.profile_pending && !self.access.is_empty() && Instant::now() < self.renewed_by {
            // A transient profile error is not a failed rotation. Retry profile
            // validation with this same access token.
            return self.verify().await;
        }
        // A cold restore has just validated this record under Host.catalog,
        // with no await or intervening operation. Later renewals always reload.
        let mut target = match fresh {
            Some(target) => target,
            None => self.reconcile_vault()?,
        };
        let Some(refresh) = self.refresh.clone() else {
            self.refresh_state = RefreshState::Expired;
            return Err(EXPIRED.into());
        };
        // Journal BEFORE dispatch. If the process crashes after IAM consumes
        // the old grant, a future process must not replay it.
        self.persist_to(true, &mut target)?;
        self.refresh_state = RefreshState::Uncertain;
        let endpoint = format!("{}/protocol/openid-connect/token", self.issuer);
        let response = match self.client.post(endpoint).form(&[
            ("grant_type", "refresh_token"),
            ("client_id", CLIENT),
            ("refresh_token", refresh.as_str()),
        ]).send().await {
            Ok(response) => response,
            Err(error) if error.is_connect() => {
                // Establishing the connection failed, so no grant was sent.
                // Clear the journal durably before permitting any retry.
                self.refresh_state = RefreshState::Persist;
                self.persist_to(false, &mut target)?;
                self.retry_later();
                return Err(OFFLINE.into());
            }
            Err(_) => return Err(RECOVERY_REQUIRED.into()),
        };
        let status = response.status();
        // A proxy timeout, 5xx, malformed/truncated body or other ambiguous
        // outcome may occur after a successful server-side rotation.
        let token: DeviceToken = json(response).await.map_err(|_| RECOVERY_REQUIRED)?;
        if !status.is_success() {
            if token.error.as_deref() == Some("invalid_grant") {
                self.refresh_state = RefreshState::Expired;
                return Err(EXPIRED.into());
            }
            return Err(RECOVERY_REQUIRED.into());
        }
        if token.scope.is_some() { self.offline_access = token.offline_access(); }
        let (value, rotated, expiry) = credentials(token).map_err(|_| RECOVERY_REQUIRED)?;
        self.access = value;
        if rotated.is_some() { self.refresh = rotated; }
        self.renewed_by = expiry;
        self.profile_pending = true;
        self.refresh_state = RefreshState::Persist;
        // Save the replacement before the independently fallible profile API.
        self.persist_to(false, &mut target)?;
        self.refresh_state = RefreshState::Ready;
        self.last_refresh_at = unix_seconds();
        self.verify().await?;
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
    last_terminal: Option<Diagnostics>,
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
        let offline_access = token.offline_access();
        let (value, refresh, expiry) = credentials(token)?;
        if refresh.is_none() { return Err("企业 IAM 未返回续期凭据，请联系管理员检查离线授权。".into()); }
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
            refresh_state: RefreshState::Ready,
            profile_pending: true,
            last_refresh_at: None,
            retry_after: None,
            storage_paused: false,
            offline_access,
            last_demand: std::time::SystemTime::now(),
            #[cfg(test)]
            test_vault: None,
            #[cfg(test)]
            fail_rotation_write_once: false,
        };
        if let Err(e) = account.verify().await.and_then(|_| account.persist(false)) {
            account.revoke().await;
            return Err(e);
        }
        let result = account.signed_in();
        self.account = Some(account);
        self.last_terminal = None;
        Ok(result)
    }
    pub async fn restore(&mut self) -> Result<Option<Poll>, String> {
        if self.pending.is_some() { return Ok(None); }
        let result = if let Some(a) = self.account.as_mut() {
            a.storage_paused = false;
            a.ensure_access(false).await.map(|_| a.signed_in())
        } else {
            let loaded = vault().and_then(|entry| load_for_rotation(&entry));
            let (saved, target) = match loaded {
                Ok(Some(record)) => record,
                other => {
                    self.last_terminal = Some(Diagnostics {
                        state: if other.is_err() { "locked" } else { "missing" },
                        remembered: false, last_refresh_at: None, profile_verified: false,
                    });
                    return other.map(|_| None);
                }
            };
            let a = self.account.insert(Account::from_saved(saved)?);
            a.renew_from(Some(target)).await.map(|_| a.signed_in())
        };
        match result {
            Ok(poll) => { self.last_terminal = None; Ok(Some(poll)) },
            Err(err) if err == EXPIRED || err == RECOVERY_REQUIRED => {
                self.discard_terminal().await?;
                Err(err)
            }
            Err(err) => Err(err), // keep even a rotated, not-yet-persisted grant in memory
        }
    }
    // Native only; bind the distribution API to this exact identity deployment.
    pub(crate) async fn distribution_access(&mut self, issuer: &str, console: &str) -> Result<&str, String> {
        let expected_issuer = exact_https(issuer, REALM)?;
        let expected_console = exact_https(console, "/")?;
        let a = self.account.as_mut().ok_or(EXPIRED)?;
        if a.issuer != expected_issuer || a.console != expected_console {
            return Err("当前企业账号与工作台发行服务不匹配，请联系管理员。".into());
        }
        a.ensure_access(false).await?;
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
        let Some(a)=self.account.as_mut() else { return Ok("inactive") };
        // A confirmed offline grant can wait for demand. Don't rotate it
        // every few minutes overnight just because the tray timer is running.
        if a.offline_idle() { return Ok("idle"); }
        match a.ensure_access(true).await {
            Ok(()) => Ok("ready"),
            Err(e) if e == EXPIRED => Ok("expired"),
            Err(e) if e == RECOVERY_REQUIRED => Ok("reauth"),
            Err(e) => Err(e),
        }
    }

    pub fn diagnostics(&self) -> Diagnostics {
        match self.account.as_ref() {
            Some(a) => Diagnostics {
                state: if a.storage_paused { "locked" } else if a.refresh_state == RefreshState::Ready && a.profile_pending { "checking" } else { a.refresh_state.label() }, remembered: a.remembered,
                last_refresh_at: a.last_refresh_at, profile_verified: !a.profile_pending,
            },
            None => self.last_terminal.clone().unwrap_or(Diagnostics { state: "inactive", remembered: false, last_refresh_at: None, profile_verified: false }),
        }
    }

    // Automatic expiry/recovery must never submit a revoke for an old grant:
    // explicit sign-out is the only path that asks IAM to revoke it.
    pub async fn discard_terminal(&mut self) -> Result<(), String> {
        let Some(a) = self.account.as_ref() else { return Ok(()); };
        if a.refresh_state.terminal().is_none() {
            return Err("企业会话仍可恢复，请重试或主动退出。".into());
        }
        // The pending record is durable evidence of a possibly consumed grant.
        // Leave it quarantined across restarts until explicit login or logout.
        // Never submit it to IAM again, or delete a newer credential over it.
        let uncertain = a.refresh_state == RefreshState::Uncertain;
        if !uncertain {
            a.with_vault(|entry| {
                if let Some(saved) = read(entry)? {
                    if saved.issuer == a.issuer.as_str() && saved.console == a.console.as_str()
                        && saved.username.eq_ignore_ascii_case(&a.profile.username)
                        && Some(saved.refresh.as_str()) == a.refresh.as_deref() {
                        forget(entry)?;
                    }
                }
                Ok(())
            })?;
        }
        self.last_terminal = Some(Diagnostics { state: a.refresh_state.label(), remembered: uncertain && a.remembered, last_refresh_at: a.last_refresh_at, profile_verified: false });
        self.account = None;
        self.pending = None;
        Ok(())
    }

    pub async fn instances(&mut self) -> Result<Listing, String> {
        let a = self.account.as_mut().ok_or(EXPIRED)?;
        a.ensure_access(false).await?;
        let rows: Directory = match a.fetch(false).await {
            Err(e) if e == ACCESS_REJECTED && !a.last_refresh_at.zip(unix_seconds()).is_some_and(|(last, now)| now.saturating_sub(last)<30) => {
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
    pub async fn listing(&mut self, manual: bool) -> Result<Option<Listing>, String> {
        if manual {
            if let Some(a) = self.account.as_mut() { a.storage_paused = false; }
        }
        match self.instances().await {
            Err(e) if e == EXPIRED => Ok(None),
            other => other.map(Some),
        }
    }
    pub async fn logout(&mut self) -> Result<(), String> {
        self.pending = None;
        self.last_terminal = None;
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
            refresh_pending: false,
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
    fn legacy_vault_is_readable_but_pending_grant_is_terminal_after_restart() {
        let legacy: Saved = serde_json::from_str(r#"{"issuer":"https://iam.test/realms/agent-os","console":"https://console.test/","username":"staff01","refresh":"legacy-fixture"}"#).unwrap();
        assert!(!legacy.refresh_pending);
        let mut saved = legacy;
        saved.refresh_pending = true;
        tauri::async_runtime::block_on(async {
            let mut a = Account::from_saved(saved).unwrap();
            // No network or real vault access before returning recovery_required.
            assert_eq!(a.ensure_access(true).await.unwrap_err(), RECOVERY_REQUIRED);
            assert_eq!(a.refresh_state, RefreshState::Uncertain);
            assert_eq!(a.renew().await.unwrap_err(), RECOVERY_REQUIRED);
        });
    }

    // Scripted loopback HTTP server. Production issuer validation remains HTTPS;
    // only the account fixture below replaces its URL and vault under cfg(test).
    fn scripted_http(responses: Vec<Option<(&'static str, &'static str)>>) -> (Url, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin=Url::parse(&format!("http://{}/",listener.local_addr().unwrap())).unwrap();
        let handle=std::thread::spawn(move || {
            let mut requests=Vec::new();
            for response in responses {
                let until=Instant::now()+Duration::from_secs(8);
                let mut stream=loop {
                    match listener.accept() {
                        Ok((s,_))=>break s,
                        Err(e) if e.kind()==std::io::ErrorKind::WouldBlock && Instant::now()<until=>
                            std::thread::sleep(Duration::from_millis(10)),
                        _=>return requests,
                    }
                };
                // BSD/macOS may inherit O_NONBLOCK from the listener.
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader=BufReader::new(&mut stream);
                let mut first=String::new();
                reader.read_line(&mut first).unwrap();
                let mut length=0usize;
                loop {
                    let mut line=String::new();
                    if reader.read_line(&mut line).unwrap()==0 || line=="\r\n" {break;}
                    if let Some((name,value))=line.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {length=value.trim().parse().unwrap();}
                    }
                }
                let mut body=vec![0;length];
                reader.read_exact(&mut body).unwrap();
                // Synthetic fixture only; never print real credentials.
                requests.push(format!("{} {}",first.trim(),String::from_utf8_lossy(&body)));
                drop(reader);
                if let Some((status,body))=response {
                    write!(stream,"HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",status,body.len(),body).unwrap();
                }
                // None simulates a consumed grant whose response is lost.
            }
            requests
        });
        (origin,handle)
    }

    fn http_fixture(origin: &Url) -> Account {
        let mut a=Account::from_saved(sample()).unwrap();
        a.issuer=origin.join("realms/agent-os").unwrap();
        a.console=origin.clone();
        a.client=reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5))
            .retry(reqwest::retry::never()).build().unwrap();
        a.test_vault=Some(keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default())));
        a.persist(false).unwrap();
        a
    }

    #[test]
    fn rotation_survives_profile_failure_without_rotating_again() {
        let (origin, server)=scripted_http(vec![
            Some(("200 OK",r#"{"access_token":"a.b.c","refresh_token":"new-fixture","expires_in":300,"token_type":"Bearer"}"#)),
            Some(("503 Service Unavailable","{}")),
            Some(("200 OK",r#"{"username":"staff01","displayName":"员工"}"#)),
        ]);
        tauri::async_runtime::block_on(async {
            let mut a=http_fixture(&origin);
            assert!(a.ensure_access(false).await.is_err());
            let saved=a.with_vault(read).unwrap().unwrap();
            assert_eq!(saved.refresh,"new-fixture");
            assert!(!saved.refresh_pending);
            assert!(a.profile_pending);
            a.ensure_access(false).await.unwrap();
            assert!(!a.profile_pending);
            // Concurrent callers are already serialized by Host.catalog;
            // each ensure after a verified refresh uses the existing access token.
            a.ensure_access(true).await.unwrap();
        });
        let requests=server.join().unwrap();
        assert_eq!(requests.len(),3);
        assert_eq!(requests.iter().filter(|v|v.starts_with("POST ")).count(),1);
        assert!(requests[0].contains("refresh_token=private-fixture"));
    }

    #[test]
    fn rotated_grant_after_vault_write_failure_is_saved_without_replaying_old_grant() {
        let (origin, server)=scripted_http(vec![
            Some(("200 OK",r#"{"access_token":"a.b.c","refresh_token":"new-fixture","expires_in":300,"token_type":"Bearer"}"#)),
            Some(("200 OK",r#"{"username":"staff01","displayName":"员工"}"#)),
        ]);
        tauri::async_runtime::block_on(async {
            let mut a=http_fixture(&origin);
            a.fail_rotation_write_once=true;
            assert_eq!(a.ensure_access(false).await.unwrap_err(),STORAGE);
            let saved=a.with_vault(read).unwrap().unwrap();
            assert_eq!(saved.refresh,"private-fixture");
            assert!(saved.refresh_pending);
            assert_eq!(a.refresh.as_deref(),Some("new-fixture"));
            let mut session=Session { account: Some(a), ..Session::default() };
            assert_eq!(session.keepalive().await.unwrap_err(), STORAGE);
            assert_eq!(session.diagnostics().state, "locked");
            assert!(session.listing(false).await.is_err());
            session.restore().await.unwrap().unwrap();
            let saved=session.account.as_ref().unwrap().with_vault(read).unwrap().unwrap();
            assert_eq!(saved.refresh,"new-fixture");
            assert!(!saved.refresh_pending);
        });
        let requests=server.join().unwrap();
        assert_eq!(requests.len(),2);
        assert_eq!(requests.iter().filter(|v|v.starts_with("POST ")).count(),1);
    }

    #[test]
    fn latest_durable_grant_is_used_instead_of_stale_memory() {
        let (origin, server)=scripted_http(vec![
            Some(("200 OK",r#"{"access_token":"a.b.c","refresh_token":"new-fixture","expires_in":300,"token_type":"Bearer"}"#)),
            Some(("200 OK",r#"{"username":"staff01","displayName":"员工"}"#)),
        ]);
        tauri::async_runtime::block_on(async {
            let mut a=http_fixture(&origin);
            let mut saved=a.with_vault(read).unwrap().unwrap();
            saved.refresh="latest-fixture".into();
            a.with_vault(|entry|entry.set_secret(&serde_json::to_vec(&saved).unwrap()).map_err(|_|STORAGE.into())).unwrap();
            a.ensure_access(false).await.unwrap();
        });
        let requests=server.join().unwrap();
        assert_eq!(requests.len(),2);
        assert!(requests[0].contains("refresh_token=latest-fixture"));
        assert!(!requests[0].contains("private-fixture"));
    }

    #[test]
    fn lost_refresh_response_is_never_replayed() {
        let (origin,server)=scripted_http(vec![None]);
        tauri::async_runtime::block_on(async {
            let mut a=http_fixture(&origin);
            assert_eq!(a.ensure_access(false).await.unwrap_err(),RECOVERY_REQUIRED);
            assert!(a.with_vault(read).unwrap().unwrap().refresh_pending);
            assert_eq!(a.ensure_access(true).await.unwrap_err(),RECOVERY_REQUIRED);
        });
        assert_eq!(server.join().unwrap().len(),1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_keychain_cold_rotation_updates_the_original_item_without_rereading() {
        use security_framework::os::macos::keychain::CreateOptions;
        let dir = tempfile::tempdir().unwrap();
        let chain = CreateOptions::new().password("temporary-test-only")
            .create(dir.path().join("fixture.keychain")).unwrap();
        assert!(mac_rotation_record(&chain).unwrap().is_none());
        chain.add_generic_password(SERVICE, ACCOUNT, &serde_json::to_vec(&sample()).unwrap()).unwrap();
        let (saved, target) = mac_rotation_record(&chain).unwrap().unwrap();
        let (origin, server) = scripted_http(vec![
            Some(("200 OK",r#"{"access_token":"a.b.c","refresh_token":"changed","token_type":"Bearer"}"#)),
            Some(("200 OK",r#"{"username":"staff01","displayName":"员工"}"#)),
        ]);
        tauri::async_runtime::block_on(async {
            let mut a = http_fixture(&origin);
            // An empty mock ensures a second reconcile fails, and fallback
            // writes cannot accidentally reach the user's login keychain.
            a.test_vault = Some(keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default())));
            a.refresh = Some(saved.refresh);
            a.renew_from(Some(target)).await.unwrap();
            assert!(a.with_vault(read).unwrap().is_none());
        });
        let (updated, _) = mac_rotation_record(&chain).unwrap().unwrap();
        assert_eq!(updated.refresh, "changed");
        assert!(!updated.refresh_pending);
        assert_eq!(server.join().unwrap().len(), 2);
    }

    #[test]
    fn uncertain_rotation_keeps_pending_evidence_and_cannot_auto_replay() {
        let (origin,server)=scripted_http(vec![None]);
        tauri::async_runtime::block_on(async {
            let mut a=http_fixture(&origin);
            assert_eq!(a.ensure_access(false).await.unwrap_err(),RECOVERY_REQUIRED);
            assert!(a.with_vault(read).unwrap().unwrap().refresh_pending);
            let mut session=Session { account: Some(a), ..Session::default() };
            session.discard_terminal().await.unwrap();
            assert_eq!(session.diagnostics().state,"reauth");
            assert!(session.diagnostics().remembered);
            assert_eq!(session.keepalive().await.unwrap(),"inactive");
        });
        assert_eq!(server.join().unwrap().len(),1);
    }

    #[test]
    fn offline_access_suspends_idle_rotation_and_resumes_on_demand() {
        let (origin,server)=scripted_http(vec![
            Some(("200 OK",r#"{"access_token":"a.b.c","refresh_token":"new-fixture","token_type":"Bearer","scope":"openid offline_access"}"#)),
            Some(("200 OK",r#"{"username":"staff01","displayName":"员工"}"#)),
            Some(("200 OK",r#"{"access_token":"x.y.z","refresh_token":"next-fixture","token_type":"Bearer","scope":"openid offline_access"}"#)),
            Some(("200 OK",r#"{"username":"staff01","displayName":"员工"}"#)),
        ]);
        tauri::async_runtime::block_on(async {
            let mut a=http_fixture(&origin);
            a.ensure_access(false).await.unwrap();
            // Simulate a sleeping Mac whose monotonic bearer timer still looks valid.
            assert!(a.renewed_by>Instant::now());
            a.last_demand=std::time::SystemTime::now()-Duration::from_secs(3600);
            let mut session=Session { account: Some(a), ..Session::default() };
            for _ in 0..10 { assert_eq!(session.keepalive().await.unwrap(),"idle"); }
            let a=session.account.as_mut().unwrap();
            assert_eq!(a.access,"a.b.c");
            a.ensure_access(false).await.unwrap();
            assert_eq!(a.access,"x.y.z");
        });
        assert_eq!(server.join().unwrap().len(),4);
    }

    #[test]
    fn invalid_grant_is_terminal_not_transport_retry() {
        let (origin,server)=scripted_http(vec![Some(("400 Bad Request",r#"{"error":"invalid_grant"}"#))]);
        tauri::async_runtime::block_on(async {
            let mut a=http_fixture(&origin);
            assert_eq!(a.ensure_access(false).await.unwrap_err(),EXPIRED);
            assert_eq!(a.ensure_access(true).await.unwrap_err(),EXPIRED);
            assert_eq!(a.refresh_state,RefreshState::Expired);
        });
        assert_eq!(server.join().unwrap().len(),1);
    }

    #[test]
    fn connection_failure_does_not_destroy_durable_credential() {
        let socket=std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin=Url::parse(&format!("http://{}/",socket.local_addr().unwrap())).unwrap();
        drop(socket);
        tauri::async_runtime::block_on(async {
            let mut a=http_fixture(&origin);
            assert_eq!(a.ensure_access(false).await.unwrap_err(),OFFLINE);
            let saved=a.with_vault(read).unwrap().unwrap();
            assert!(!saved.refresh_pending);
            assert_eq!(saved.refresh,"private-fixture");
            assert_eq!(a.refresh_state,RefreshState::Retry);
        });
    }

    #[test]
    fn diagnostic_projection_contains_only_status_metadata() {
        let mut a=Account::from_saved(sample()).unwrap();
        a.access="synthetic.access.secret".into();
        let session=Session {pending:None,account:Some(a),last_terminal:None};
        let projection=serde_json::to_value(session.diagnostics()).unwrap();
        assert_eq!(projection,serde_json::json!({
            "state":"checking","remembered":true,"lastRefreshAt":null,"profileVerified":false
        }));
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
            scope: None,
        };
        assert!(credentials(t("bad credential")).is_err());
        assert!(credentials(t("valid")).is_ok());
    }
}

