// Only the trusted settings webview can access these two user-level files.
use crate::release;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use toml_edit::{value, DocumentMut, Item, Table};
use url::Url;

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Claude,
    Codex,
}
impl Agent {
    fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
    fn package(self) -> &'static str {
        match self {
            Self::Claude => "@anthropic-ai/claude-code",
            Self::Codex => "@openai/codex",
        }
    }
    fn config(self, home: &Path) -> PathBuf {
        let (var, dir, file) = match self {
            Self::Claude => ("CLAUDE_CONFIG_DIR", ".claude", "settings.json"),
            Self::Codex => ("CODEX_HOME", ".codex", "config.toml"),
        };
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(dir))
            .join(file)
    }
}
#[derive(Deserialize)]
pub struct Edit {
    revision: String,
    model: String,
    endpoint: String,
    key: String,
}
fn read(path: &Path) -> Result<String, String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Ok(m) if m.is_file() && m.len() <= 4 * 1024 * 1024 => {
            fs::read_to_string(path).map_err(|_| "无法读取配置".into())
        }
        _ => Err("配置不可读、过大或是符号链接，请在原文件中检查".into()),
    }
}
fn write(path: &Path, content: &str) -> Result<(), String> {
    let dir = path.parent().ok_or("配置路径无效")?;
    fs::create_dir_all(dir).map_err(|_| "无法创建配置目录")?;
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|_| "无法创建临时文件")?;
    temp.write_all(content.as_bytes())
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| "写入配置失败")?;
    temp.persist(path).map_err(|_| "无法替换配置，请检查权限")?;
    Ok(())
}
fn revision(raw: &str) -> String {
    Sha256::digest(raw.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn endpoint_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| "请填写完整 HTTPS 地址")?;
    if !(url.scheme() == "https" || url.scheme() == "http" && crate::is_loopback(&url))
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("仅支持 HTTPS 或本机 HTTP，地址不得包含凭据或参数".into());
    }
    Ok(url)
}
fn fields(agent: Agent, raw: &str, edit: Option<&Edit>) -> Result<(Value, String), String> {
    let bad = "配置格式不正确，已停止写入，请检查原文件";
    let mut status = json!({});
    if let Some(e) = edit {
        if e.model.len() > 200
            || e.endpoint.len() > 2048
            || e.key.len() > 4096
            || [&e.model, &e.endpoint, &e.key]
                .iter()
                .any(|s| s.chars().any(char::is_control))
        {
            return Err("字段内容无效或过长".into());
        }
        if !e.endpoint.is_empty() {
            endpoint_url(&e.endpoint)?;
        }
    }
    let content = match agent {
        Agent::Claude => {
            let mut doc: Value = if raw.is_empty() {
                json!({})
            } else {
                serde_json::from_str(raw).map_err(|_| bad)?
            };
            if !doc.is_object() || doc.get("env").is_some_and(|x| !x.is_object()) {
                return Err(bad.into());
            }
            let env = &doc["env"];
            let token = env.get("ANTHROPIC_AUTH_TOKEN").is_some();
            let old = env["ANTHROPIC_BASE_URL"].as_str().unwrap_or("");
            let model = doc["model"].as_str().unwrap_or("");
            status["model"] = json!(model);
            status["endpoint"] = json!(old);
            status["auth"] = json!(if token {
                "Auth Token 已配置"
            } else if env.get("ANTHROPIC_API_KEY").is_some() {
                "API Key 已配置"
            } else {
                "未在此文件配置密钥，可使用 CLI 登录或环境变量"
            });
            if let Some(e) = edit {
                if old != e.endpoint
                    && e.key.is_empty()
                    && (token || env.get("ANTHROPIC_API_KEY").is_some())
                {
                    return Err("更换服务地址需同时填写新密钥，以免复用旧凭据".into());
                }
                if model != e.model {
                    if e.model.is_empty() {
                        doc.as_object_mut().unwrap().remove("model");
                    } else {
                        doc["model"] = json!(e.model);
                    }
                }
                if !e.endpoint.is_empty() {
                    doc["env"]["ANTHROPIC_BASE_URL"] = json!(e.endpoint)
                } else if let Some(env) = doc.get_mut("env").and_then(Value::as_object_mut) {
                    env.remove("ANTHROPIC_BASE_URL");
                }
                if !e.key.is_empty() {
                    if token && doc["env"].get("ANTHROPIC_API_KEY").is_some() {
                        return Err("检测到多种认证字段，请先在原配置中确认".into());
                    }
                    doc["env"][if token {
                        "ANTHROPIC_AUTH_TOKEN"
                    } else {
                        "ANTHROPIC_API_KEY"
                    }] = json!(e.key);
                }
            }
            serde_json::to_string_pretty(&doc).map_err(|_| bad)? + "\n"
        }
        Agent::Codex => {
            let mut doc = raw.parse::<DocumentMut>().map_err(|_| bad)?;
            let name = doc
                .get("model_provider")
                .and_then(Item::as_str)
                .unwrap_or("openai")
                .to_owned();
            let provider = doc.get("model_providers").and_then(|m| m.get(&name));
            let old = if name == "openai" {
                doc.get("openai_base_url")
            } else {
                provider.and_then(|p| p.get("base_url"))
            }
            .and_then(Item::as_str)
            .unwrap_or("");
            let has_env = provider.is_some_and(|p| {
                p.get("env_key").is_some()
                    || p.get("auth").is_some()
                    || p.get("requires_openai_auth").and_then(Item::as_bool) == Some(true)
            });
            let has_key = provider.is_some_and(|p| p.get("experimental_bearer_token").is_some());
            status["model"] = json!(doc.get("model").and_then(Item::as_str).unwrap_or(""));
            status["endpoint"] = json!(old);
            status["auth"] = json!(if has_env {
                "供应商使用外部认证"
            } else if has_key {
                "供应商密钥已配置"
            } else {
                "使用 CLI 登录或环境变量"
            });
            if let Some(e) = edit {
                let changed = old != e.endpoint;
                if changed || !e.key.is_empty() {
                    if has_env
                        || provider.is_some_and(|p| {
                            p.get("http_headers").is_some() || p.get("env_http_headers").is_some()
                        })
                    {
                        return Err(
                            "此供应商由外部认证或自定义请求头管理，请在原配置中修改地址和密钥"
                                .into(),
                        );
                    }
                    if e.endpoint.is_empty() || changed && e.key.is_empty() {
                        return Err("切换 Codex 服务需填写完整 API 地址及新密钥".into());
                    }
                    if name == "openai"
                        && doc
                            .get("model_providers")
                            .and_then(|p| p.get("lingmiao"))
                            .is_some()
                    {
                        return Err("已有同名 lingmiao 供应商，请先在原配置确认".into());
                    }
                    let id = if name == "openai" { "lingmiao" } else { &name };
                    if !doc.contains_key("model_providers") {
                        doc["model_providers"] = Item::Table(Table::new())
                    }
                    let providers = doc["model_providers"].as_table_mut().ok_or(bad)?;
                    if !providers.contains_key(id) {
                        providers[id] = Item::Table(Table::new());
                        providers[id]["name"] = value(id);
                        providers[id]["wire_api"] = value("responses");
                    }
                    let p = providers[id].as_table_mut().ok_or(bad)?;
                    p["base_url"] = value(e.endpoint.clone());
                    if !e.key.is_empty() {
                        p["experimental_bearer_token"] = value(e.key.clone());
                    }
                    doc["model_provider"] = value(id);
                }
                if e.model.is_empty() {
                    doc.remove("model");
                } else {
                    doc["model"] = value(e.model.clone());
                }
            }
            doc.to_string()
        }
    };
    if let Some(url) = status["endpoint"].as_str().filter(|u| !u.is_empty()) {
        endpoint_url(url)?;
    }
    Ok((status, content))
}
fn config(agent: Agent, path: &Path, action: &str, edit: Option<&Edit>) -> Result<Value, String> {
    let mut raw = read(path)?;
    let backup = path.with_file_name(format!(
        "{}.lingmiao.bak",
        path.file_name().unwrap().to_string_lossy()
    ));
    if action == "save" || action == "restore" {
        let e = edit.ok_or("缺少配置")?;
        if revision(&raw) != e.revision {
            return Err("文件已变化，请重新检测后编辑".into());
        }
        let next = if action == "restore" {
            if !backup.is_file() {
                return Err("暂无备份".into());
            }
            read(&backup)?
        } else {
            fields(agent, &raw, Some(e))?.1
        };
        fields(agent, &next, None)?;
        if read(path)? != raw {
            return Err("配置已变化，请重试".into());
        }
        if next != raw {
            let empty = if agent == Agent::Claude { "{}" } else { "" };
            write(&backup, if raw.is_empty() { empty } else { &raw })?;
            write(path, &next)?;
            raw = next;
        }
    }
    let mut status = fields(agent, &raw, None)?.0;
    status["revision"] = json!(revision(&raw));
    status["backup"] = json!(backup.is_file());
    status["path"] = json!(path);
    Ok(status)
}
pub fn bin(home: &Path) -> PathBuf {
    let prefix = home.join(".lingmiao/agents");
    if cfg!(windows) {
        prefix
    } else {
        prefix.join("bin")
    }
}
fn find(agent: Agent, home: &Path) -> Option<PathBuf> {
    let names = if cfg!(windows) {
        vec![
            format!("{}.exe", agent.name()),
            format!("{}.cmd", agent.name()),
        ]
    } else {
        vec![agent.name().to_owned()]
    };
    for name in &names {
        let path = bin(home).join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    names
        .iter()
        .find_map(|name| release::executable(name, home))
}
async fn execute(mut command: Command, home: &Path, seconds: u64) -> Result<String, String> {
    command
        .current_dir(home)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let output = tokio::time::timeout(
        Duration::from_secs(seconds),
        tokio::process::Command::from(command)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "执行超时，请重新检测")?
    .map_err(|_| "无法执行，请检查程序权限")?;
    if !output.status.success() {
        return Err("命令未成功，请检查网络、权限及安装来源".into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
async fn agent_command(path: &Path, home: &Path) -> Command {
    let mut cmd = Command::new(path);
    if let Ok(Ok(node)) = tokio::time::timeout(Duration::from_secs(3), release::node_command(home)).await {
        cmd.envs(node.get_envs().filter_map(|(k, v)| v.map(|v| (k, v))));
    }
    cmd
}
// Only update a verified global npm launcher in its original Node prefix.
// An arbitrary wrapper or a different Node installation must not be replaced.
fn npm_prefix(agent: Agent, path: &Path) -> Option<PathBuf> {
    let bin = path.parent()?;
    let prefix = bin.parent()?;
    let expected = prefix
        .join("lib/node_modules")
        .join(agent.package())
        .join(match agent {
            Agent::Codex => "bin/codex.js",
            Agent::Claude => "cli.js",
        });
    if !cfg!(unix)
        || bin.file_name()? != "bin"
        || !bin.join("node").is_file()
        || !bin.join("npm").is_file()
        || path.canonicalize().ok()? != expected.canonicalize().ok()?
    {
        return None;
    }
    Some(prefix.to_owned())
}
async fn package(agent: Agent, home: &Path, action: &str) -> Result<(), String> {
    let existing = find(agent, home);
    let managed = existing
        .as_ref()
        .is_some_and(|p| p.parent() == Some(bin(home).as_path()));
    if let Some(path) = existing.filter(|_| !managed) {
        if action == "update"
            && agent == Agent::Claude
            && path
                .canonicalize()
                .is_ok_and(|p| p.starts_with(home.join(".local/share/claude/versions")))
        {
            let mut cmd = agent_command(&path, home).await;
            cmd.arg("update");
            execute(cmd, home, 240).await?;
            return Ok(());
        }
        if action == "update" {
            if let Some(prefix) = npm_prefix(agent, &path) {
                let mut npm = release::npm_command(&prefix.join("bin/node"), home)?;
                npm.args(["install", "--global", "--no-audit", "--no-fund", "--prefix"])
                    .arg(prefix)
                    .arg(format!("{}@latest", agent.package()));
                execute(npm, home, 300).await?;
                return Ok(());
            }
        }
        return Err("外部安装请通过原安装工具管理，灵妙不会覆盖或卸载".into());
    }
    if !managed && action != "install" {
        return Err("请先安装".into());
    }
    let node = release::node_command(home).await?;
    let mut npm = release::npm_command(Path::new(node.get_program()), home)?;
    let remove = action == "remove";
    npm.args([
        if remove { "uninstall" } else { "install" },
        "--global",
        "--no-audit",
        "--no-fund",
        "--prefix",
    ])
    .arg(home.join(".lingmiao/agents"))
    .arg(if remove {
        agent.package().into()
    } else {
        format!("{}@latest", agent.package())
    });
    execute(npm, home, 300).await?;
    Ok(())
}
pub async fn run(
    agent: Agent,
    home: &Path,
    action: &str,
    edit: Option<Edit>,
) -> Result<Value, String> {
    let file = agent.config(home);
    if matches!(action, "install" | "update" | "remove" | "repair") {
        package(agent, home, action).await?
    }
    if action == "test" {
        let path = find(agent, home).ok_or("未找到本机可执行程序")?;
        return probe_model(agent, agent_command(&path, home).await).await;
    }
    let mut status = config(agent, &file, action, edit.as_ref())?;
    let path = find(agent, home);
    status["executable"] = json!(path);
    status["managed"] = json!(path
        .as_ref()
        .is_some_and(|p| p.parent() == Some(bin(home).as_path())));
    status["npm"] = json!(path.as_ref().and_then(|p| npm_prefix(agent, p)).is_some());
    status["native"] = json!(
        agent == Agent::Claude
            && path
                .as_ref()
                .and_then(|p| p.canonicalize().ok())
                .is_some_and(|p| p.starts_with(home.join(".local/share/claude/versions")))
    );
    if let Some(path) = path {
        let mut cmd = agent_command(&path, home).await;
        cmd.arg("--version");
        status["version"] = json!(execute(cmd, home, 5)
            .await
            .ok()
            .and_then(|s| s
                .split_whitespace()
                .find(|x| x.contains('.')
                    && x.len() < 50
                    && x.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
                .map(str::to_owned))
            .unwrap_or_else(|| "已找到，版本检测失败".into()));
    }
    Ok(status)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_roundtrips_without_exposing_keys() {
        for (agent, raw) in [
            (
                Agent::Claude,
                r#"{"env":{"ANTHROPIC_API_KEY":"old-secret"},"hooks":{"preserved":1}}"#,
            ),
            (
                Agent::Codex,
                "# preserved\n[mcp_servers.sample]\ncommand='example'\n",
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let p = temp.path().join("settings");
            fs::write(&p, raw).unwrap();
            let mut edit = Edit {
                revision: revision(raw),
                model: "demo".into(),
                endpoint: "https://example.org/v1".into(),
                key: "new-secret".into(),
            };
            let status = config(agent, &p, "save", Some(&edit)).unwrap();
            assert_eq!(status["model"], "demo");
            assert!(!status.to_string().contains("secret"));
            assert!(read(&p).unwrap().contains("preserved"));
            assert!(read(&p).unwrap().contains("new-secret"));
            assert!(config(agent, &p, "save", Some(&edit)).is_err());
            edit.revision = status["revision"].as_str().unwrap().to_owned();
            config(agent, &p, "restore", Some(&edit)).unwrap();
            assert_eq!(read(&p).unwrap(), raw);
        }
    }
    #[cfg(unix)]
    #[test]
    fn npm_update_requires_an_exact_launcher_in_the_same_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let cli = dir
            .path()
            .join("lib/node_modules/@openai/codex/bin/codex.js");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(cli.parent().unwrap()).unwrap();
        for file in [bin.join("npm"), bin.join("node"), cli.clone()] {
            fs::write(file, "").unwrap()
        }
        std::os::unix::fs::symlink(&cli, bin.join("codex")).unwrap();
        assert_eq!(
            npm_prefix(Agent::Codex, &bin.join("codex")).as_deref(),
            Some(dir.path())
        );
        assert!(npm_prefix(Agent::Claude, &bin.join("codex")).is_none());
        assert!(npm_prefix(Agent::Codex, &bin.join("npm")).is_none());
    }
    #[test]
    fn model_only_edit_in_empty_claude_file_does_not_create_null_env() {
        let edit = Edit {
            revision: revision(""),
            model: "demo".into(),
            endpoint: String::new(),
            key: String::new(),
        };
        let (_, text) = fields(Agent::Claude, "", Some(&edit)).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({"model":"demo"})
        );
    }
    #[test]
    fn reject_invalid_and_sensitive_urls() {
        for u in [
            "http://example.org",
            "https://user:pw@example.org",
            "https://example.com?key=secret",
            "file:///tmp/a",
        ] {
            assert!(endpoint_url(u).is_err())
        }
        assert!(endpoint_url("http://127.0.0.1:4000").is_ok());
        assert!(fields(Agent::Codex, "malformed =", None).is_err());
        assert!(fields(Agent::Claude, "[]", None).is_err());
    }
}

fn check_reply(success: bool, reply: &str, diagnostic: &str) -> Result<(), String> {
    if success && reply.trim() == "OK" {
        return Ok(());
    }
    // Never forward provider responses, paths or CLI logs to the webview.
    let err = diagnostic.to_ascii_lowercase();
    let has = |items: &[&str]| items.iter().any(|s| err.contains(*s));
    Err(if has(&["operation not permitted", "permission denied", "readonly database"]) {
        "CLI 无法访问本机目录，请检查配置与缓存目录的读写权限"
    } else if has(&["401", "403", "unauthorized", "authentication", "not logged in", "api key"]) {
        "认证失败，请检查本机登录状态和密钥"
    } else if has(&["429", "quota", "rate limit", "insufficient"]) {
        "请求被限流或额度不足"
    } else if has(&["model not", "unsupported model", "model_not_found", "does not exist", "not supported"]) {
        "当前供应商不支持该测试模型，请检查模型权限"
    } else if has(&["connection refused", "network", "timeout", "certificate", "dns", "timed out", "error sending request"]) {
        "连接失败，请检查网络、代理和服务地址"
    } else if has(&["unexpected argument", "unknown option"]) {
        "本机 CLI 不支持检测参数，请先更新"
    } else {
        "未收到预期回复，请检查 CLI 登录、模型权限和本机配置"
    }.into())
}

async fn probe_model(agent: Agent, mut cmd: Command) -> Result<Value, String> {
    let tmp = tempfile::tempdir().map_err(|_| "无法创建临时检测目录")?;
    let file = tmp.path().join("reply.txt");
    let model = match agent {
        Agent::Claude => {
            cmd.args(["-p", "--model", "haiku", "--tools", "", "--strict-mcp-config",
                "--no-session-persistence", "--disable-slash-commands", "--settings",
                r#"{"disableAllHooks":true}"#, "--output-format", "text"]);
            "Haiku"
        }
        Agent::Codex => {
            cmd.args(["exec", "--ephemeral", "--skip-git-repo-check", "--sandbox", "read-only",
                "--ignore-rules", "-m", "gpt-6-luna", "-c", r#"model_reasoning_effort="low""#, "-o"]).arg(&file);
            "gpt-6-luna"
        }
    };
    cmd.current_dir(tmp.path()).stdin(Stdio::null())
        .arg("Reply with exactly OK and nothing else. Do not use tools.");
    let output = tokio::time::timeout(Duration::from_secs(30),
        tokio::process::Command::from(cmd).kill_on_drop(true).output()).await
        .map_err(|_| "模型请求超过 30 秒，请检查网络或稍后重试")?
        .map_err(|_| "无法运行本机 CLI")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let reply = if agent == Agent::Codex { fs::read_to_string(file).unwrap_or_default() } else { stdout.to_string() };
    check_reply(output.status.success(), &reply, &format!("{} {}", stdout, String::from_utf8_lossy(&output.stderr)))?;
    Ok(json!({"result":format!("{model} 检测通过，已收到模型回复 OK。")}))
}

#[test]
fn require_real_reply() {
    assert!(check_reply(true, "OK\n", "").is_ok());
    assert!(check_reply(false, "OK", "401 secret").is_err());
    assert!(check_reply(true, "HTTP 200", "").is_err());
    assert!(!check_reply(false, "", "401 secret").unwrap_err().contains("secret"));
    assert!(check_reply(false, "", "Operation not permitted").unwrap_err().contains("权限"));
}

#[cfg(unix)]
#[test]
fn headless_probes_use_selected_model_and_only_final_reply() {
    fn shell(script: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script, "fixture"]);
        cmd
    }
    tauri::async_runtime::block_on(async {
        let claude = shell(r#"test "$1 $2 $3" = "-p --model haiku" && echo OK"#);
        assert!(probe_model(Agent::Claude, claude).await.is_ok());
        let codex = shell(r##"
            test "$1" = exec || exit 1
            while [ "$#" -gt 0 ]; do
                case "$1" in
                    -m) test "$2" = gpt-6-luna || exit 1; selected=yes ;;
                    -o) test "$selected" = yes && echo OK > "$2"; exit $? ;;
                esac
                shift
            done
            exit 1
        "##);
        assert!(probe_model(Agent::Codex, codex).await.is_ok());
        assert!(probe_model(Agent::Codex, shell("echo OK")).await.is_err());
    });
}
