// No password or launch key is returned to the renderer.
use super::connection::{self, Credentials};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::process::Command;
use url::Url;

const LOCAL: &str = "http://127.0.0.1:3001/";
const OWNER: &str = "owner-v1";
const LAUNCH: &str = "launch-v1";
const STORE_ERROR: &str = "无法使用系统凭据库，请允许访问或手动登录";
fn entry(name: &str) -> Result<keyring::Entry, String> {
    if !cfg!(any(target_os = "macos", target_os = "windows")) {
        return Err(STORE_ERROR.into());
    }
    keyring::Entry::new("com.lingmiaoai.cloudcli.shell", name).map_err(|_| STORE_ERROR.into())
}
fn random() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "无法生成本机凭据")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}
pub fn prepare(command: &mut Command) -> Result<(), String> {
    let key = random()?;
    entry(LAUNCH)?.set_password(&key).map_err(|_| STORE_ERROR)?;
    command.env("LINGMIAO_LAUNCH_KEY", key);
    Ok(())
}
fn valid(key: &str, challenge: &str, proof: &str) -> bool {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key.as_bytes()) else {
        return false;
    };
    mac.update(format!("lingmiao-v1:{challenge}").as_bytes());
    let expected: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    expected == proof
}
async fn verified(base: &Url) -> bool {
    if base.as_str() != LOCAL {
        return false;
    }
    let Ok(key) = entry(LAUNCH).and_then(|e| e.get_password().map_err(|_| STORE_ERROR.to_owned()))
    else {
        return false;
    };
    let Ok(challenge) = random() else {
        return false;
    };
    let Ok(client) = connection::client(base) else {
        return false;
    };
    let Ok(response) = client
        .post(format!("{LOCAL}api/auth/desktop-proof"))
        .json(&serde_json::json!({"challenge":challenge}))
        .send()
        .await
    else {
        return false;
    };
    if !response.status().is_success() {
        return false;
    }
    let Ok(data) = connection::read_json::<serde_json::Value>(response).await else {
        return false;
    };
    valid(&key, &challenge, data["proof"].as_str().unwrap_or_default())
}
fn store(creds: &Credentials) -> Result<(), String> {
    entry(OWNER)?
        .set_password(&serde_json::to_string(creds).map_err(|_| STORE_ERROR)?)
        .map_err(|_| STORE_ERROR.into())
}
pub async fn remember(base: &Url, creds: Credentials) -> Result<String, String> {
    if !verified(base).await {
        return Err("仅允许记住由灵妙启动、支持身份验证的本机实例".into());
    }
    let token = connection::login(base, creds.clone()).await?;
    store(&creds)?;
    Ok(token)
}
pub async fn session(base: &Url, resume: bool) -> Result<Option<String>, String> {
    if !verified(base).await {
        return if resume {
            Err("请从灵妙启动支持自动登录的新版托管实例".into())
        } else {
            Ok(None)
        };
    }
    let status = connection::check(base).await?;
    if status.enterprise_sso {
        return Ok(None);
    }
    let stored = match entry(OWNER)?.get_password() {
        Ok(value) => Some(serde_json::from_str::<Credentials>(&value).map_err(|_| STORE_ERROR)?),
        Err(keyring::Error::NoEntry) => None,
        Err(_) => return Err(STORE_ERROR.into()),
    };
    if status.needs_setup {
        // Persist before registration so an interrupted response cannot lock the owner out.
        // Never reuse an existing account's password when a database is replaced.
        if stored.is_some() {
            return Err("本机数据库为空，但凭据库已有账号。请核对数据库后手动初始化。".into());
        }
        let creds = Credentials {
            username: "lingmiao".into(),
            password: random()?,
        };
        store(&creds)?;
        return connection::authenticate(base, creds, true).await.map(Some);
    }
    match stored {
        Some(creds) => connection::login(base, creds).await.map(Some),
        None if resume => Err("尚未记住账号。请编辑本机连接并勾选记住登录。".into()),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn challenge_is_bound_to_launch_and_nonce() {
        let key = "a".repeat(64);
        let challenge = "b".repeat(64);
        let proof = "efab42366119303bd52caace9b1fe2754dc98c9526ce4be120514bcec97020ad";
        assert!(valid(&key, &challenge, proof));
        assert!(!valid(&key, &key, proof));
        assert!(!valid(&challenge, &challenge, proof));
    }
    #[test]
    fn never_auto_login_to_other_origins() {
        for url in [
            "https://example.org/",
            "http://localhost:3001/",
            "http://127.0.0.1:3002/",
            "http://127.0.0.1:3001/team/",
        ] {
            assert!(!tauri::async_runtime::block_on(verified(
                &Url::parse(url).unwrap()
            )));
        }
    }
}
