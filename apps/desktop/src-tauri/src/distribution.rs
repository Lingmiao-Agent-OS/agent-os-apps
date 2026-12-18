//! Native-only delivery credentials. No URL, bearer or signing key supplied by the webview.
mod transport;
use crate::{catalog, error, release};
use reqwest::{Method, Response};
use ring::signature::{Ed25519KeyPair, UnparsedPublicKey, ED25519};
#[cfg(test)]
use ring::signature::KeyPair;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fs, path::Path, time::Duration};
use tauri::{AppHandle, Manager, Webview};

const BASE: &str = "/api/distribution/v1";
const PRODUCT_SCOPE: &str = "product-cloudcli";
const AUTH: &str = "请先登录企业账号并检查工作台授权。已安装的工作台和灵妙 APP 可继续使用。";
const CONFIG: &str = "此客户端未配置发行服务，请联系管理员。仍可连接已有工作台。";
const INVALID: &str = "工作台签名或发行范围不匹配，已停止安装。";
const STORE: &str = "无法安全访问系统凭据库，未写入本地明文。";

#[derive(Deserialize)]
struct Config {
    issuer: String,
    console: String,
    keys: HashMap<String, String>,
}
fn config() -> Result<Config, String> {
    // The public client can authenticate and activate without a package trust anchor.
    // Installer trust is checked separately, before requesting any release.
    let Some(raw) = option_env!("LINGMIAO_DISTRIBUTION").filter(|s| !s.is_empty()) else {
        return Ok(Config {
            issuer: "https://auth.agent-os.lingmiaoai.com/realms/agent-os".into(),
            console: "https://console.agent-os.lingmiaoai.com".into(),
            keys: HashMap::new(),
        });
    };
    let profile: Config = serde_json::from_str(raw).map_err(|_| CONFIG)?;
    if profile.keys.values().any(|k| !valid(k, 64)) {
        return Err(CONFIG.into());
    }
    Ok(profile)
}

fn direct_url(ticket: &Value, channel: &str, digest: &str) -> Result<reqwest::Url, String> {
    checked_ticket(ticket,channel,digest,digest)
}

fn checked_ticket(ticket:&Value, channel:&str, digest:&str, object:&str) -> Result<reqwest::Url,String> {
    let url = reqwest::Url::parse(ticket["url"].as_str().ok_or(INVALID)?).map_err(|_| INVALID)?;
    if url.scheme() != "https" || url.host_str() != Some("cloud-cli.oss-cn-beijing.aliyuncs.com")
        || url.port().is_some() || !url.username().is_empty() || url.password().is_some()
        || url.fragment().is_some() || url.query().unwrap_or_default().is_empty()
        || url.path() != format!("/workbench/v1/product-cloudcli/{channel}/objects/{object}")
        || ticket["sha256"].as_str() != Some(digest) || ticket["expiresIn"].as_u64() != Some(300)
    { return Err(INVALID.into()); }
    Ok(url)
}

#[test]
fn direct_ticket_binds_host_channel_and_digest() {
    let mut t = json!({"url":"https://cloud-cli.oss-cn-beijing.aliyuncs.com/workbench/v1/product-cloudcli/stable/objects/abc?sig=test","sha256":"abc","expiresIn":300});
    assert!(direct_url(&t,"stable","abc").is_ok());
    assert!(direct_url(&t,"preview","abc").is_err());
    assert!(direct_url(&t,"stable","def").is_err());
    t["url"] = json!("https://example.org/workbench/v1/product-cloudcli/stable/objects/abc?sig=test");
    assert!(direct_url(&t,"stable","abc").is_err());
}

fn package_keys(profile: &Config) -> Result<&HashMap<String, String>, String> {
    if profile.keys.is_empty() {
        return Err("此版本未配置工作台验签公钥，已停止下载。企业登录、设备激活和已有工作台不受影响。".into());
    }
    Ok(&profile.keys)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn valid(value: &str, n: usize) -> bool {
    value.len() == n
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn decode(s: &str, n: usize) -> Result<Vec<u8>, String> {
    if !valid(s, n * 2) {
        return Err(INVALID.into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| INVALID.into()))
        .collect()
}
fn device() -> Result<Ed25519KeyPair, String> {
    device_for("com.lingmiaoai.workbench.delivery")
}

fn device_for(service: &str) -> Result<Ed25519KeyPair, String> {
    let entry = keyring::Entry::new(service, "device-v1").map_err(|_| STORE)?;
    let bytes = match entry.get_secret() {
        Ok(key) => key,
        Err(keyring::Error::NoEntry) => {
            let key = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                .map_err(|_| STORE)?;
            entry.set_secret(key.as_ref()).map_err(|_| STORE)?;
            entry.get_secret().map_err(|_| STORE)?
        }
        Err(_) => return Err(STORE.into()),
    };
    Ed25519KeyPair::from_pkcs8(&bytes).map_err(|_| STORE.into())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Envelope {
    key_id: String,
    payload: String,
    signature: String,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Item {
    key_id: String,
    tenant: String,
    channel: String,
    sequence: u64,
    package: String,
    version: String,
    commit: String,
    sha256: String,
    source_sha256: String,
    release_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    published_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release_notes: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Details {
    version: String,
    release_id: String,
    published_at: Option<String>,
    release_notes: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Selection {
    pub version: String,
    tenant: String,
    channel: String,
    release_id: String,
    pub downgrade_from: Option<String>,
}
impl Selection {
    #[cfg(test)]
    fn matches(&self, item: &Item) -> bool {
        self.matches_scope(item, &item.tenant)
    }
    fn matches_scope(&self, item: &Item, tenant: &str) -> bool {
        self.tenant == tenant && self.channel == item.channel
            && (item.tenant == tenant || item.tenant == PRODUCT_SCOPE)
            && self.version == item.version && self.release_id == item.release_id
            && (self.downgrade_from.is_none() || self.channel == "stable")
    }
}
fn scope(tenant: &str, channel: &str) -> Result<(), String> {
    if tenant.is_empty()
        || tenant == PRODUCT_SCOPE
        || tenant.starts_with('-')
        || tenant.len() > 48
        || !tenant
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || !matches!(channel, "stable" | "preview")
    {
        return Err(INVALID.into());
    }
    Ok(())
}
#[cfg(test)]
fn verify(env: Envelope, keys: &HashMap<String, String>, tenant: &str, channel: &str) -> Result<Item, String> {
    verify_scope(env, keys, tenant, channel, false)
}

fn product_sequence(item: &Item) -> Result<u64, String> {
    let (base, suffix) = item.version.split_once('-').map_or((item.version.as_str(), None), |(base, suffix)| (base, Some(suffix)));
    let mut value = 0u64;
    let parts: Vec<_> = base.split('.').collect();
    if parts.len() != 4 { return Err(INVALID.into()); }
    for part in parts {
        let number: u64 = part.parse().map_err(|_| INVALID)?;
        if number > 999 || part != number.to_string() { return Err(INVALID.into()); }
        value = value * 1000 + number;
    }
    let rank = if let Some(suffix) = suffix {
        let (kind, n) = suffix.split_once('.').ok_or(INVALID)?;
        let number: u64 = n.parse().map_err(|_| INVALID)?;
        if item.channel != "preview" || number == 0 || number > 999 || n != number.to_string() {
            return Err(INVALID.into());
        }
        match kind { "beta" => number, "rc" => 1000 + number, _ => return Err(INVALID.into()) }
    } else {
        if item.channel != "stable" { return Err(INVALID.into()); }
        2000
    };
    Ok(value * 3000 + rank)
}

fn verify_scope(
    env: Envelope,
    keys: &HashMap<String, String>,
    tenant: &str,
    channel: &str,
    product: bool,
) -> Result<Item, String> {
    scope(tenant, channel)?;
    let key = keys.get(&env.key_id).ok_or(INVALID)?;
    UnparsedPublicKey::new(&ED25519, decode(key, 32)?)
        .verify(env.payload.as_bytes(), &decode(&env.signature, 64)?)
        .map_err(|_| INVALID)?;
    let item: Item = serde_json::from_str(&env.payload).map_err(|_| INVALID)?;
    let base = item.version.split('-').next().ok_or(INVALID)?;
    if item.package != "@cloudcli-ai/cloudcli"
        || item.key_id != env.key_id
        || (item.tenant != tenant && !(product && item.tenant == PRODUCT_SCOPE))
        || item.channel != channel
        || !valid(&item.sha256, 64)
        || !valid(&item.source_sha256, 64)
        || !valid(&item.commit, 40)
        || !valid(&item.release_id, 64)
        || item.published_at.as_ref().is_some_and(|v| v.len() > 64)
        || item.release_notes.as_ref().is_some_and(|v| v.len() > 16384)
        || item.sequence == 0
        || item.sequence >= (1 << 53)
        || base.split('.').count() != 4
        || base
            .split('.')
            .any(|v| v.len() > 9 || v.len() > 1 && v.starts_with('0'))
        || release::version_parts(&item.version).is_none()
        || channel == "stable"
            && (item.version.contains('-')
                || item.key_id != format!("stable-{}", &hex(&Sha256::digest(key.as_bytes()))[..16])
                || keys.values().filter(|v| *v == key).count() != 1)
    {
        return Err(INVALID.into());
    }
    if item.tenant == PRODUCT_SCOPE {
        let suffix = format!(",\"releaseId\":\"{}\"}}", item.release_id);
        let fields = env.payload.strip_suffix(&suffix).ok_or(INVALID)?;
        let canonical = format!("{fields}}}");
        if item.key_id != format!("stable-{}", &hex(&Sha256::digest(key.as_bytes()))[..16])
            || keys.values().filter(|v| *v == key).count() != 1
            || product_sequence(&item)? != item.sequence
            || hex(&Sha256::digest(canonical.as_bytes())) != item.release_id {
            return Err(INVALID.into());
        }
    }
    Ok(item)
}

#[cfg(test)]
fn remember(root: &Path, item: &Item) -> Result<(), String> {
    remember_scope(root, item, &item.tenant)
}

fn remember_scope(root: &Path, item: &Item, tenant: &str) -> Result<(), String> {
    fs::create_dir_all(root).map_err(error)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("delivery.lock"))
        .map_err(error)?;
    lock.try_lock().map_err(|_| "正在检查工作台版本")?;
    // On Unix a simultaneous child launch can inherit this file description until exec.
    // Explicitly release the lock even for an idempotent check or refused rollback.
    let result = (|| {
        // The new product sequence is independent of legacy per-tenant
        // counters, but must never roll back the already observed version.
        let other = if item.tenant == PRODUCT_SCOPE { tenant } else { PRODUCT_SCOPE };
        let path = root.join(format!("delivery-{other}-{}.json", item.channel));
        match fs::read(path) {
            Ok(data) => {
                let last: Item = serde_json::from_slice(&data).map_err(|_| INVALID)?;
                let current_version = release::version_parts(&item.version).ok_or(INVALID)?;
                let last_version = release::version_parts(&last.version).ok_or(INVALID)?;
                if current_version < last_version || (current_version == last_version
                    && (item.sha256 != last.sha256 || item.source_sha256 != last.source_sha256)) {
                    return Err("拒绝切换到较旧或内容不同的发行版本。".into());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(error(e)),
        }
        update_record(root, item)
    })();
    lock.unlock().map_err(error)?;
    result
}

fn update_record(root: &Path, item: &Item) -> Result<(), String> {
    let path = root.join(format!("delivery-{}-{}.json", item.tenant, item.channel));
    match fs::read(&path) {
        Ok(data) => {
            let last: Item = serde_json::from_slice(&data).map_err(|_| INVALID)?;
            if &last == item {
                return Ok(());
            }
            if item.sequence <= last.sequence
                || release::version_parts(&item.version) <= release::version_parts(&last.version)
            {
                return Err("拒绝安装回退或重复签发的版本。".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(error(e)),
    }
    let mut record = tempfile::NamedTempFile::new_in(root).map_err(error)?;
    serde_json::to_writer(&mut record, item).map_err(error)?;
    record.as_file().sync_all().map_err(error)?;
    record.persist(path).map_err(error)?;
    Ok(())
}

#[derive(Default)]
pub(crate) struct Session {
    transport: std::sync::OnceLock<Result<transport::Transport, &'static str>>,
    selected: Option<Item>,
    selected_tenant: Option<String>,
}
impl Session {
    async fn signed(&self, token: &str, method: Method, path: &str, body: Vec<u8>) -> Result<Response, String> {
        let key = device()?;
        let transport = self.transport.get_or_init(transport::Transport::new)
            .as_ref().map_err(|message| message.to_string())?;
        transport.signed(token, &key, method, path, body).await
    }

    async fn item(&self, token: &str, tenant: &str, channel: &str) -> Result<Item, String> {
        scope(tenant, channel)?;
        let profile = config()?;
        let keys = package_keys(&profile)?;
        let account: Value = catalog::json(self.signed(token, Method::GET, &format!("{BASE}/me"), vec![]).await?).await?;
        let product = account["productTenants"].as_array()
            .is_some_and(|rows| rows.iter().any(|row| row.as_str() == Some(tenant)));
        let path = format!("{BASE}/releases?tenant={tenant}&channel={channel}{}", if product { "&scope=product" } else { "" });
        let env = catalog::json(self.signed(token, Method::GET, &path, vec![]).await?).await?;
        verify_scope(env, keys, tenant, channel, product)
    }

    pub(crate) async fn latest(
        &mut self,
        token: &str,
        root: &Path,
        tenant: &str,
        channel: &str,
    ) -> Result<Details, String> {
        self.selected = None;
        let item = self.item(token, tenant, channel).await?;
        remember_scope(root, &item, tenant)?;
        let release = Details {
            version: item.version.clone(),
            release_id: item.release_id.clone(),
            published_at: item.published_at.clone(),
            release_notes: item.release_notes.clone(),
        };
        self.selected_tenant = Some(tenant.to_string());
        self.selected = Some(item);
        Ok(release)
    }

    pub(crate) async fn package(
        &self,
        token: &str,
        root: &Path,
        selection: &Selection,
    ) -> Result<(release::Release, Response), String> {
        let picked = self.selected.as_ref().ok_or(AUTH)?;
        let tenant = self.selected_tenant.as_deref().ok_or(AUTH)?;
        if !selection.matches_scope(picked, tenant) {
            return Err("企业、渠道或安装包已变化，请重新检查。".into());
        }
        let current = self.item(token, tenant, &picked.channel).await?;
        if current != *picked {
            return Err("可安装版本发生变化，请重新检查。".into());
        }
        remember_scope(root, &current, tenant)?;
        let response = self
            .signed(
                token,
                Method::GET,
                &format!("{BASE}/releases/{}/package{}", current.release_id,
                    if current.tenant == PRODUCT_SCOPE { format!("?tenant={tenant}") } else { String::new() }),
                vec![],
            )
            .await?;
        let response = if current.tenant == PRODUCT_SCOPE
            && response.headers().get("content-type").and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next()) == Some("application/json")
        {
            let ticket: Value = catalog::json(response).await?;
            let url = direct_url(&ticket, &current.channel, &current.sha256)?;
            let reply = reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(180))
                .build().map_err(|_| CONFIG)?
                .get(url).send().await.map_err(|e| { crate::diagnostics::http_error("enterprise-package", &e); "下载失败，请重新检查更新。" })?;
            crate::diagnostics::http_response("enterprise-package", &reply);
            if reply.status().as_u16() != 200 { return Err(INVALID.into()); }
            reply
        } else { response };
        Ok((
            release::Release {
                version: current.version,
                sha256: current.sha256,
            },
            response,
        ))
    }
}

pub(crate) async fn platform_url(app:&AppHandle, selection:&Selection, primary:&str,
    platform:&str, digest:&str, size:u64) -> Result<Option<reqwest::Url>,String> {
    if !release::PLATFORMS.contains(&platform) { return Err(INVALID.into()); }
    let state=app.state::<crate::Host>();
    let mut employee=state.catalog.lock().await;
    let token=employee_access(&mut employee).await?;
    let delivery=state.delivery.lock().await;
    let item=delivery.selected.as_ref().ok_or(AUTH)?;
    let tenant=delivery.selected_tenant.as_deref().ok_or(AUTH)?;
    if !selection.matches_scope(item,tenant) || item.sha256!=primary { return Err(INVALID.into()); }
    if item.tenant!=PRODUCT_SCOPE { return Ok(None); }
    let path=format!("{BASE}/releases/{}/package?tenant={tenant}&platform={platform}",item.release_id);
    let response=match delivery.signed(token,Method::GET,&path,vec![]).await {
        Ok(response)=>response,
        Err(e) if e==transport::NOT_FOUND => return Ok(None),
        Err(e)=>return Err(e),
    };
    let ticket:Value=catalog::json(response).await?;
    if ticket["size"].as_u64()!=Some(size) {return Err(INVALID.into());}
    checked_ticket(&ticket,&item.channel,digest,&format!("{primary}.{platform}.tgz")).map(Some)
}

#[test]
fn platform_ticket_cannot_swap_primary_or_architecture() {
    let t=json!({"url":"https://cloud-cli.oss-cn-beijing.aliyuncs.com/workbench/v1/product-cloudcli/stable/objects/abc.darwin-arm64.tgz?sig=x","sha256":"def","expiresIn":300});
    assert!(checked_ticket(&t,"stable","def","abc.darwin-arm64.tgz").is_ok());
    assert!(checked_ticket(&t,"stable","def","abc.darwin-x64.tgz").is_err());
    assert!(checked_ticket(&t,"stable","def","def.darwin-arm64.tgz").is_err());
    assert!(checked_ticket(&t,"stable","abc","abc.darwin-arm64.tgz").is_err());
}

// Callers hold the catalog lock throughout authorization; no second token cache.
pub(crate) async fn employee_access(session: &mut catalog::Session) -> Result<&str, String> {
    let cfg = config()?;
    session.distribution_access(&cfg.issuer, &cfg.console).await
}

#[tauri::command]
pub(crate) async fn distribution_account(
    webview: Webview,
    app: AppHandle,
    action: String,
    tenant: Option<String>,
    serial: Option<String>,
    label: Option<String>,
) -> Result<Value, String> {
    crate::trusted(&webview)?;
    if !matches!(action.as_str(), "me" | "activate") {
        return Err("工作台授权使用连接管理中的企业账号。".into());
    }
    let verb = if action == "me" {"check"} else {"activate"};
    crate::diagnostics::operation(crate::diagnostic_root(&app).ok(), "auth", verb, async {
        let state = app.state::<crate::Host>();
        let mut employee = state.catalog.lock().await;
        let token = employee_access(&mut employee).await?;
        let mut s = state.delivery.lock().await;
        // Keep the previous pick only for a failed, read-only refresh. package()
        // still checks the live tenant, channel and signed release on every install.
        if action == "me" {
            let result = s.signed(token, Method::GET, &format!("{BASE}/me"), vec![]).await;
            if !matches!(&result, Err(e) if transport::temporary(e)) {
                s.selected = None;
            }
            return catalog::json(result?).await;
        }
        s.selected = None;
        let body = json!({"tenant":tenant.ok_or(INVALID)?,"serial":serial.ok_or(INVALID)?,"label":label.ok_or(INVALID)?});
        catalog::json(
            s.signed(token, Method::POST, &format!("{BASE}/activations"), body.to_string().into_bytes()).await?,
        ).await
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_without_trust_anchor_cannot_start_a_download() {
        let profile = Config {
            issuer: "https://iam.example.test/realms/agent-os".into(),
            console: "https://console.example.test".into(),
            keys: HashMap::new(),
        };
        assert!(package_keys(&profile).is_err());
    }

    // Only exercise the system vault on disposable runners or by explicit local opt-in.
    // Use a random namespace, even when several binaries test concurrently.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn native_vault_reopens_device_and_refuses_corrupt_key() {
        if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            && std::env::var("LINGMIAO_TEST_NATIVE_VAULT").as_deref() != Ok("1")
        {
            return;
        }
        struct Cleanup(keyring::Entry);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = self.0.delete_credential();
            }
        }
        let mut id = [0_u8; 16];
        getrandom::fill(&mut id).unwrap();
        let service = format!("com.lingmiaoai.test.delivery.{}", hex(&id));
        let entry = keyring::Entry::new(&service, "device-v1").unwrap();
        assert!(matches!(entry.get_secret(), Err(keyring::Error::NoEntry)));
        let cleanup = Cleanup(entry);
        let first = device_for(&service).unwrap();
        let proof = first.sign(b"test challenge");
        let reopened = device_for(&service).unwrap();
        UnparsedPublicKey::new(&ED25519, reopened.public_key().as_ref())
            .verify(b"test challenge", proof.as_ref())
            .unwrap();

        cleanup.0.set_secret(b"invalid").unwrap();
        assert!(matches!(device_for(&service), Err(e) if e == STORE));
        assert!(cleanup.0.get_secret().unwrap() == b"invalid");
        cleanup.0.delete_credential().unwrap();
        assert!(matches!(
            cleanup.0.get_secret(),
            Err(keyring::Error::NoEntry)
        ));
    }

    // Generated by the offline Node signer using a throwaway key, then served by the Python gateway.
    fn fixture() -> (Envelope, HashMap<String, String>) {
        let mut data: Value =
            serde_json::from_str(include_str!("../../../../tests/distribution-fixture.json"))
                .unwrap();
        let key = data["publicKey"].as_str().unwrap().to_owned();
        (
            serde_json::from_value(data["envelope"].take()).unwrap(),
            HashMap::from([("test".into(), key)]),
        )
    }

    #[test]
    fn signer_gateway_and_desktop_agree() {
        let (env, keys) = fixture();
        let item = verify(env, &keys, "demo", "preview").unwrap();
        assert_eq!(item.sha256, hex(&Sha256::digest(b"test-pkg")));
        assert_eq!(item.source_sha256, hex(&Sha256::digest(b"test-src")));
        assert!(verify(fixture().0, &keys, "other", "preview").is_err());
        assert!(verify(fixture().0, &keys, "demo", "stable").is_err());
        assert!(verify(fixture().0, &HashMap::new(), "demo", "preview").is_err());
        let (mut bad, _) = fixture();
        bad.payload = bad.payload.replace("rc.1", "rc.2");
        assert!(verify(bad, &keys, "demo", "preview").is_err());
    }

    #[test]
    fn pilot_cannot_sign_a_stable_version() {
        let mut data: Value = serde_json::from_str(&fixture().0.payload).unwrap();
        data["version"] = json!("1.37.12.8");
        data["channel"] = json!("stable");
        let key = Ed25519KeyPair::from_seed_unchecked(&[23;32]).unwrap();
        let public = hex(key.public_key().as_ref());
        let stable = format!("stable-{}", &hex(&Sha256::digest(public.as_bytes()))[..16]);
        for id in ["pilot-test", "stable-test", "other", stable.as_str()] {
            data["keyId"] = json!(id);
            let payload = serde_json::to_string(&data).unwrap();
            let env = Envelope {
                key_id: id.into(), signature: hex(key.sign(payload.as_bytes()).as_ref()), payload,
            };
            let keys = HashMap::from([(id.into(), public.clone())]);
            assert_eq!(verify(env, &keys, "demo", "stable").is_ok(), id == stable.as_str());
        }
    }

    #[test]
    fn signed_release_notes_are_read_only_after_verification() {
        let (original, _) = fixture();
        let mut data: Value = serde_json::from_str(&original.payload).unwrap();
        data["publishedAt"] = json!("2026-12-12T08:00:00Z");
        data["releaseNotes"] = json!("支持正式版与预览版");
        let payload = serde_json::to_string(&data).unwrap();
        let key = Ed25519KeyPair::from_seed_unchecked(&[19;32]).unwrap();
        let keys = HashMap::from([("test".into(),hex(key.public_key().as_ref()))]);
        let envelope = |body: String| Envelope {
            key_id: "test".into(), payload: body, signature: hex(key.sign(payload.as_bytes()).as_ref()),
        };
        let item = verify(envelope(payload.clone()), &keys, "demo", "preview").unwrap();
        assert_eq!(item.published_at.as_deref(), Some("2026-12-12T08:00:00Z"));
        assert_eq!(item.release_notes.as_deref(), Some("支持正式版与预览版"));
        assert!(verify(envelope(payload.replace("预览版","其他")), &keys, "demo", "preview").is_err());
    }

    #[test]
    fn bind_selection_to_verified_tenant_channel_and_release() {
        let (env, keys) = fixture();
        let item = verify(env, &keys, "demo", "preview").unwrap();
        let mut selection = Selection {
            version:item.version.clone(), tenant:item.tenant.clone(),
            channel:item.channel.clone(), release_id:item.release_id.clone(), downgrade_from:None,
        };
        assert!(selection.matches(&item));
        selection.downgrade_from = Some("1.37.12.7-rc.1".into());
        assert!(!selection.matches(&item));
        selection.downgrade_from = None;
        selection.tenant = "other".into();
        assert!(!selection.matches(&item));
        selection.tenant = item.tenant.clone();
        selection.release_id = "0".repeat(64);
        assert!(!selection.matches(&item));
    }


    #[test]
    fn shared_product_requires_explicit_scope_and_real_tenant_selection() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[17;32]).unwrap();
        let public = hex(key.public_key().as_ref());
        let id = format!("stable-{}", &hex(&Sha256::digest(public.as_bytes()))[..16]);
        let keys = HashMap::from([(id.clone(), public)]);
        let fields = json!({
            "keyId":id, "tenant":PRODUCT_SCOPE, "channel":"stable",
            "sequence":1037012015_u64*3000+2000,
            "package":"@cloudcli-ai/cloudcli", "version":"1.37.12.15", "commit":"a".repeat(40),
            "sha256":"b".repeat(64), "sourceSha256":"c".repeat(64)
        });
        let raw = serde_json::to_string(&fields).unwrap();
        let rid = hex(&Sha256::digest(raw.as_bytes()));
        let payload = format!("{},\"releaseId\":\"{rid}\"}}", raw.trim_end_matches('}'));
        let make = || Envelope { key_id: id.clone(), payload: payload.clone(),
            signature: hex(key.sign(payload.as_bytes()).as_ref()) };
        assert!(verify(make(), &keys, "demo", "stable").is_err());
        let first = verify_scope(make(), &keys, "demo", "stable", true).unwrap();
        assert_eq!(first, verify_scope(make(), &keys, "other", "stable", true).unwrap());
        assert!(verify_scope(make(), &keys, PRODUCT_SCOPE, "stable", true).is_err());
        let selection = Selection { version:first.version.clone(), tenant:"demo".into(),
            channel:"stable".into(), release_id:rid, downgrade_from:None };
        assert!(selection.matches_scope(&first, "demo"));
        assert!(!selection.matches_scope(&first, "other"));
    }

    #[test]
    fn refuse_replay_and_replacement() {
        let (env, keys) = fixture();
        let mut item = verify(env, &keys, "demo", "preview").unwrap();
        let root = tempfile::tempdir().unwrap();
        for _ in 0..32 {
            remember(root.path(), &item).unwrap();
        }
        item.sha256 = "b".repeat(64);
        assert!(remember(root.path(), &item).is_err());
        item.sequence += 1;
        item.version = "1.37.12.6-beta.3".into();
        assert!(remember(root.path(), &item).is_err());
        item.version = "1.37.12.6".into();
        remember(root.path(), &item).unwrap();
        assert!(scope("../demo", "stable").is_err());
    }
}
