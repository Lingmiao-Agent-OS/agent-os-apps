mod prebuild;
mod platform;
pub(crate) use platform::TARGETS as PLATFORMS;
mod platform_lock;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[cfg(test)]
const OSS: &str = "https://lingmiao-website.oss-cn-beijing.aliyuncs.com/download/cloudcli";
const PACKAGE: &str = "@cloudcli-ai/cloudcli";
const ENTRY: &str = "dist-server/server/modules/cli/cli.js";

pub(crate) fn version_parts(version: &str) -> Option<[u64; 6]> {
    let (version, suffix) = match version.split_once('-') {
        Some((base, pre)) => {
            if base.split('.').count()!=4 {return None;}
            let (name,n)=pre.split_once('.')?;
            let rank=match name {"beta"=>0,"rc"=>1,_=>return None};
            if n.starts_with('0') || n.len()>9 || !n.bytes().all(|b|b.is_ascii_digit()) {return None;}
            (base,[rank,n.parse().ok()?])
        },
        None => (version,[2,0]),
    };
    let parts: Vec<_> = version.split('.').collect();
    if !(3..=4).contains(&parts.len()) {
        return None;
    }
    let mut result = [0; 6];
    result[4..].copy_from_slice(&suffix);
    for (i, part) in parts.into_iter().enumerate() {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        result[i] = part.parse().ok()?;
    }
    Some(result)
}

#[derive(Debug, Serialize)]
pub struct Release {
    pub version: String,
    #[serde(skip)]
    pub(crate) sha256: String,
}

#[cfg(test)]
impl Release {
    fn url(&self) -> String {
        format!("{OSS}/cloudcli-ai-cloudcli-{}.tgz", self.version)
    }
}

#[cfg(test)]
fn select(index: &Value) -> Result<Release, String> {
    let (version, digest) = match index["schemaVersion"].as_u64() {
        Some(2) if index["product"] == PACKAGE => {
            let latest = &index["channels"]["stable"]["latest"];
            let component = &latest["component"];
            let channel = &latest["channel"];
            if !(component.is_null() || component == "cloudcli-package")
                || !(channel.is_null() || channel == "stable")
            {
                return Err("OSS 正式通道没有 CloudCLI 安装包".into());
            }
            let digest = latest
                .get("sha256")
                .unwrap_or(&latest["artifact"]["sha256"]);
            if !digest
                .as_str()
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err("OSS 正式版本缺少有效的 SHA-256".into());
            }
            (
                &latest["version"],
                digest.as_str().unwrap().to_ascii_lowercase(),
            )
        }
        None | Some(1) if index["name"] == PACKAGE && (index.get("schemaVersion").is_none() || index["schemaVersion"]==1) => {
            let latest=&index["latest"];
            let mut entries=index["versions"].as_array().ok_or("缺少版本摘要")?.iter().filter(|v| v["version"]==*latest);
            let entry=entries.next().ok_or("找不到对应版本")?;
            let digest=entry["sha256"].as_str().filter(|d| d.len()==64 && d.bytes().all(|b| b.is_ascii_hexdigit())).ok_or("缺少有效版本摘要")?;
            if entries.next().is_some() || entry.get("name").is_some_and(|v|v!=PACKAGE) ||
                index.get("sha256").is_some_and(|d|d!=digest) || entry.get("artifact").and_then(|a|a.get("sha256")).is_some_and(|d|d!=digest) {
                return Err("历史索引重复或摘要冲突".into());
            }
            (latest,digest.to_ascii_lowercase())
        },
        _ => return Err("OSS 版本索引格式或包名无效".into()),
    };
    let version = version
        .as_str()
        .filter(|v| !v.contains('-') && version_parts(v).is_some())
        .ok_or("OSS 正式版本号无效")?;
    Ok(Release {
        version: version.into(),
        sha256: digest,
    })
}

#[cfg(test)]
async fn request(url: String, timeout: Duration) -> Result<reqwest::Response, String> {
    let response = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|_| "无法初始化 OSS 下载")?
        .get(url)
        .header("Cache-Control", "no-cache")
        .send()
        .await
        .map_err(|_| "无法连接灵妙 OSS，请检查网络后重试")?;
    if !response.status().is_success() {
        return Err(format!("灵妙 OSS 返回 HTTP {}", response.status().as_u16()));
    }
    Ok(response)
}

#[cfg(test)]
pub async fn latest() -> Result<Release, String> {
    let mut response = request(format!("{OSS}/versions.json"), Duration::from_secs(10)).await?;
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "读取 OSS 版本索引失败")?
    {
        if body.len() + chunk.len() > 1024 * 1024 {
            return Err("OSS 版本索引过大".into());
        }
        body.extend_from_slice(&chunk);
    }
    select(&serde_json::from_slice(&body).map_err(|_| "OSS 版本索引无效")?)
}

pub(crate) fn package_dir(prefix: &Path) -> PathBuf {
    let modules = if cfg!(windows) {
        "node_modules"
    } else {
        "lib/node_modules"
    };
    prefix.join(modules).join(PACKAGE)
}

pub(crate) fn verify_package(prefix: &Path, version: &str) -> Result<PathBuf, String> {
    let package = package_dir(prefix);
    let manifest: Value = serde_json::from_slice(
        &fs::read(package.join("package.json")).map_err(|_| "找不到 CloudCLI 安装清单")?,
    )
    .map_err(|_| "CloudCLI 安装清单无效")?;
    let entry = package.join(ENTRY);
    if manifest["name"] != PACKAGE
        || manifest["version"] != version
        || manifest["bin"]["cloudcli"] != ENTRY
        || !entry.is_file()
        || !package.join("dist/index.html").is_file()
        || !package.join("dist-server/server/index.js").is_file()
    {
        return Err("CloudCLI 安装内容与选定版本不匹配".into());
    }
    Ok(entry)
}

#[derive(Deserialize, Serialize)]
pub struct Installed {
    pub version: String,
    directory: String,
}

impl Installed {
    pub fn entry(&self, root: &Path) -> Result<PathBuf, String> {
        if !self.directory.starts_with("package-")
            || !self
                .directory
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || version_parts(&self.version).is_none()
        {
            return Err("CloudCLI 安装记录无效".into());
        }
        verify_package(&root.join(&self.directory), &self.version)
    }
}

pub fn installed(root: &Path) -> Result<Option<Installed>, String> {
    match fs::read(root.join("active.json")) {
        Ok(bytes) => {
            let active: Installed =
                serde_json::from_slice(&bytes).map_err(|_| "CloudCLI 安装记录损坏")?;
            active.entry(root)?;
            Ok(Some(active))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("无法读取 CloudCLI 安装记录：{e}")),
    }
}

pub(crate) fn executable_paths(name: &str, home: &Path) -> Vec<PathBuf> {
    let inherited = env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<_> = env::split_paths(&inherited)
        .filter(|p| p.is_absolute())
        .collect();
    #[cfg(unix)]
    {
        if name == "claude" {
            dirs.push(home.join(".npm-global/bin"));
        }
        dirs.extend([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            home.join(".local/bin"),
        ]);
    }
    #[cfg(windows)]
    {
        if let Some(program_files) = env::var_os("ProgramFiles") {
            dirs.push(PathBuf::from(program_files).join("nodejs"));
        }
        dirs.push(home.join("AppData/Roaming/npm"));
    }
    #[cfg(unix)]
    {
        for prefix in ["/opt/homebrew", "/usr/local"] {
            dirs.extend(
                [22, 24, 26].map(|major| PathBuf::from(format!("{prefix}/opt/node@{major}/bin"))),
            );
        }
        // A Finder-launched app does not inherit the Node path selected by nvm.
        let nvm = env::var_os("NVM_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".nvm"));
        if let Ok(entries) = fs::read_dir(nvm.join("versions/node")) {
            let mut versions: Vec<_> = entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name();
                    let version = version_parts(name.to_str()?.strip_prefix('v')?)?;
                    Some((version, entry.path().join("bin")))
                })
                .collect();
            versions.sort_by(|a, b| b.0.cmp(&a.0));
            dirs.extend(versions.into_iter().map(|(_, path)| path));
        }
    }
    if name == "node" {
        // Verified, user-scoped installs are usable even when the GUI inherited
        // an outdated PATH. Never write a global PATH or override other tools.
        let mut managed: Vec<_> = fs::read_dir(runtime_root(home)).into_iter()
            .flatten().flatten().filter_map(|entry| {
                let name = entry.file_name();
                let version = name.to_str()?.strip_prefix("node-v")?.split('-').next()?;
                let version = version_parts(version)?;
                Some((version, entry.path()))
            }).collect();
        managed.sort_by(|a,b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        let managed = managed.into_iter().map(|(_, path)| if cfg!(windows) { path } else { path.join("bin") });
        dirs.splice(0..0, managed);
    }
    let name = if cfg!(windows) && name == "node" {
        "node.exe"
    } else {
        name
    };
    let mut seen = std::collections::HashSet::new();
    dirs.into_iter()
        .map(|p| p.join(name))
        .filter(|p| p.is_file() && seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone())))
        .collect()
}

pub fn executable(name: &str, home: &Path) -> Option<PathBuf> {
    executable_paths(name, home).into_iter().next()
}

pub async fn external_version(mut command: Command) -> Option<String> {
    command.arg("--version");
    run(command, Duration::from_secs(4), "检测已有 CloudCLI")
        .await
        .ok()
        .filter(|v| version_parts(v).is_some())
}

const MIN_NODE_MAJOR: u64 = 22;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatus {
    platform: Option<&'static str>,
    node_version: Option<String>,
    npm_version: Option<String>,
    problem: Option<String>,
}

impl RuntimeStatus {
    pub fn has_problem(&self) -> bool { self.problem.is_some() }
    fn problem(node_version: Option<String>, message: impl Into<String>) -> Self {
        Self {
            platform: None, node_version,
            npm_version: None,
            problem: Some(message.into()),
        }
    }

    fn into_error(self) -> String {
        self.problem.unwrap_or_else(|| "Node.js 环境不可用".into())
    }
}

async fn detected_node(home: &Path) -> Result<(PathBuf, String), RuntimeStatus> {
    detected_node_from(executable_paths("node", home)).await
}

async fn detected_node_from(paths: Vec<PathBuf>) -> Result<(PathBuf, String), RuntimeStatus> {
    crate::diagnostics::note("runtime-candidates",format!("component=node; count={}",paths.len()));
    let mut old = None;
    for path in &paths {
        let mut command = Command::new(path);
        command.arg("--version");
        if let Ok(version) = run(command, Duration::from_secs(3), "检测 Node.js").await {
            if let Some(parts) = version_parts(version.trim_start_matches('v')) {
                if parts[0] >= MIN_NODE_MAJOR {
                    return Ok((path.clone(), version));
                }
                if old.is_none() {
                    old = Some(version);
                }
            }
        }
    }
    if let Some(version) = old {
        return Err(RuntimeStatus::problem(
            Some(version.clone()),
            format!("当前 Node.js 为 {version}，需要 Node.js {MIN_NODE_MAJOR} 或更新版本。"),
        ));
    }
    let message = if paths.is_empty() {
        "未检测到 Node.js。"
    } else {
        "检测到 Node.js，但无法运行。"
    };
    Err(RuntimeStatus::problem(None, message))
}

fn command_for_node(node: &Path) -> Result<Command, String> {
    let parent = node.parent().ok_or("Node.js 路径无效")?;
    let mut command = Command::new(node);
    let inherited = env::var_os("PATH").unwrap_or_default();
    let path =
        env::join_paths(std::iter::once(parent.to_owned()).chain(env::split_paths(&inherited)))
            .map_err(|_| "系统 PATH 无效")?;
    command.env("PATH", path);
    Ok(command)
}

pub async fn node_command(home: &Path) -> Result<Command, String> {
    let (node, _, _) = installation_runtime(home)
        .await
        .map_err(RuntimeStatus::into_error)?;
    service_command(home,&node).await
}

pub(crate) async fn managed_node_command(home:&Path,root:&Path,active:&Installed) -> Result<Command,String> {
    active.entry(root)?;
    let marker=root.join(&active.directory).join("node-identity");
    if !marker.try_exists().map_err(crate::error)? { return node_command(home).await; }
    let identity=fs::read_to_string(marker).map_err(crate::error)?;
    let (node,_,_)=matching_runtime(home,Some(&identity)).await
        .ok_or("未找到与已安装工作台架构及 ABI 匹配的 Node.js，请修复安装。")?;
    service_command(home,&node).await
}

async fn service_command(home:&Path,node:&Path) -> Result<Command,String> {
    let mut command = command_for_node(node)?;
    // GUI launches do not inherit shell startup files. Keep Node and inherited
    // paths first and extend only the service environment, never npm installs.
    let mut dirs = vec![node.parent().ok_or("Node.js 路径无效")?.to_owned()];
    dirs.insert(0, crate::agents::bin(home));
    // The detached workbench and native agents inherit the same portable Git.
    // No machine-wide PATH or Git settings are written.
    #[cfg(windows)]
    if let Some((git, bash, _)) = verified_windows_git(home).await {
        if let Some(parent) = git.parent() { dirs.push(parent.to_owned()); }
        if env::var_os("CLAUDE_CODE_GIT_BASH_PATH").is_none() {
            command.env("CLAUDE_CODE_GIT_BASH_PATH", bash);
        }
    }
    dirs.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()).filter(|p| p.is_absolute()));
    #[cfg(unix)]
    dirs.extend([home.join(".local/bin"), PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin"), PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
    #[cfg(windows)]
    dirs.push(home.join("AppData/Roaming/npm"));
    command.env("PATH", env::join_paths(dirs).map_err(|_| "系统 PATH 无效")?);
    Ok(command)
}

async fn run(command: Command, timeout: Duration, step: &str) -> Result<String, String> {
    crate::diagnostics::command_start(&command, step);
    let mut command = tokio::process::Command::from(command);
    // Keep the same child future while emitting safe liveness records during long-running commands.
    let started = Instant::now();
    let mut output = Box::pin(command.stdin(Stdio::null()).kill_on_drop(true).output());
    let result = loop {
        let remaining = timeout.saturating_sub(started.elapsed());
        match tokio::time::timeout(remaining.min(Duration::from_secs(5)), &mut output).await {
            Ok(result) => break result,
            Err(_) if started.elapsed() >= timeout => {
                crate::diagnostics::note("command-timeout", format!("step={step}; timeoutMs={}",timeout.as_millis()));
                return Err(format!("{step}超时，请重试"));
            }
            Err(_) => crate::diagnostics::note("command-running", format!("step={step}; elapsedMs={}",started.elapsed().as_millis())),
        }
    }.map_err(|e| { crate::diagnostics::io_error("subprocess", &e); format!("{step}无法执行：{e}") })?;
    crate::diagnostics::process_result(step, &result);
    if !result.status.success() {
        let details = String::from_utf8_lossy(&result.stderr);
        let excerpt: Vec<_> = details
            .lines()
            .filter(|line| line.contains("npm error code") || line.contains("Error:"))
            .take(4)
            .collect();
        return Err(format!(
            "{step}失败（{}）{}",
            result.status,
            excerpt.join(" ")
        ));
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

fn configure_cached_fetch(npm: &mut Command) {
    npm.args(["--prefer-offline", "--prefer-online=false", "--offline=false",
        "--fetch-timeout=30000", "--fetch-retries=2", "--fetch-retry-mintimeout=1500",
        "--fetch-retry-maxtimeout=5000"]);
}

// Apply only to this installation. Revalidate package metadata so newly
// published dependencies do not fail with ETARGET due to stale cache entries.
// Retain the user's registry and network settings; do not clear the cache.
fn configure_registry_fetch(npm: &mut Command) {
    npm.args([
        "--prefer-online",
        "--prefer-offline=false",
        "--offline=false",
        "--fetch-timeout=60000",
        "--fetch-retries=2",
        "--fetch-retry-mintimeout=2000",
        "--fetch-retry-maxtimeout=10000",
    ]);
}

// Scope the limiter to CloudCLI installation, never npm version checks or rebuilds.
fn install_npm_command(node: &Path, home: &Path, serial: bool) -> Result<Command,String> {
    if !cfg!(windows) { return npm_command(node, home); }
    let cli = node.with_file_name("node_modules").join("npm/bin/npm-cli.js");
    if !cli.is_file() { return Err("未检测到 npm。".into()); }
    let mut cmd = command_for_node(node)?;
    cmd.args(["--input-type=commonjs", "-e", include_str!("npm_memory.cjs"), "--"])
        .arg(cli).arg(if serial { "1" } else { "4" });
    Ok(cmd)
}

fn memory_sample(bytes: &[u8]) -> Option<[u32;5]> {
    let mut fields = std::str::from_utf8(bytes).ok()?.strip_prefix("LM_NPM_MEMORY ")?.split_ascii_whitespace();
    let mut values = [0u32;5];
    for v in &mut values { *v = fields.next()?.parse().ok()?; }
    if fields.next().is_some() || !matches!(values[0],0|1|4) || values[1]>values[0] { return None; }
    Some(values)
}

pub(super) fn npm_command(node: &Path, _home: &Path) -> Result<Command, String> {
    let mut node_command = command_for_node(node)?;
    if cfg!(windows) {
        let cli = node
            .with_file_name("node_modules")
            .join("npm/bin/npm-cli.js");
        if !cli.is_file() {
            return Err("未检测到 npm。".into());
        }
        node_command.arg(cli);
        return Ok(node_command);
    }
    let npm = node.with_file_name("npm");
    if !npm.is_file() {
        return Err("未检测到与当前 Node.js 配套的 npm。".into());
    }
    let mut command = Command::new(npm);
    command.envs(
        node_command
            .get_envs()
            .filter_map(|(key, value)| value.map(|value| (key, value))),
    );
    Ok(command)
}

async fn installation_runtime(home: &Path) -> Result<(PathBuf, String, String), RuntimeStatus> {
    installation_runtime_from(home, executable_paths("node", home)).await
}

async fn installation_runtime_from(
    home: &Path,
    paths: Vec<PathBuf>,
) -> Result<(PathBuf, String, String), RuntimeStatus> {
    let mut failure = RuntimeStatus::problem(None, "未检测到 Node.js。");
    let mut compatible = false;
    for path in paths {
        let (node, version) = match detected_node_from(vec![path]).await {
            Ok(result) => result,
            Err(status) => {
                if !compatible && (failure.node_version.is_none() || status.node_version.is_some()) {
                    failure = status;
                }
                continue;
            }
        };
        compatible = true;
        let mut npm = match npm_command(&node, home) {
            Ok(command) => command,
            Err(message) => {
                failure = RuntimeStatus::problem(Some(version), message);
                continue;
            }
        };
        npm.arg("--version");
        if let Some(npm_version) = run(npm, Duration::from_secs(4), "检测 npm").await
            .ok().filter(|v| version_parts(v.trim_start_matches('v')).is_some()) {
            return Ok((node, version, npm_version));
        }
        failure = RuntimeStatus::problem(Some(version), "检测到 npm，但无法运行或版本无效。");
    }
    Err(failure)
}


// Only exact, pinned upstream bytes may be executed. The anonymous mirror is
// a fixed public dependency prefix, not the enterprise product delivery API.
const DEPENDENCY_MIRROR: &str = "https://cloud-cli.oss-cn-beijing.aliyuncs.com/dependencies";
const DEPENDENCY_MIRROR_HOST: &str = "cloud-cli.oss-cn-beijing.aliyuncs.com";
const DEPENDENCY_LIMIT: u64 = 128 * 1024 * 1024;

async fn fetch_dependency_attempt(
    component: &str, source: &'static str, url: &str, asset: &str,
    expected: &str, archive: &Path, reporter: Option<&InstallReporter>,
    mirror: bool,
) -> Result<(), String> {
    // Do not follow redirects from OSS or nodejs.org; GitHub assets use a
    // strictly bounded HTTPS redirect allowlist. No auth or signed URLs.
    let redirects = if !mirror && source == "github.com" {
        reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 5 && attempt.url().scheme() == "https"
                && matches!(attempt.url().host_str(), Some("github.com" | "release-assets.githubusercontent.com" | "objects.githubusercontent.com")) {
                attempt.follow()
            } else { attempt.error("untrusted Git download redirect") }
        })
    } else { reqwest::redirect::Policy::none() };
    let (limit, seconds) = match component {
        "better-sqlite3" => (8 * 1024 * 1024, if mirror { 30 } else { 120 }),
        _ => (DEPENDENCY_LIMIT, if mirror { 600 } else { 900 }),
    };
    let client = reqwest::Client::builder().redirect(redirects)
        .connect_timeout(Duration::from_secs(if mirror {10} else {20}))
        .read_timeout(Duration::from_secs(90))
        .timeout(Duration::from_secs(seconds)).build().map_err(crate::error)?;
    crate::diagnostics::note("http-start", format!("source={source}; operation=dependency-download; asset={asset}"));
    if let Some(reporter) = reporter { reporter.download(0, None); }
    let response = client.get(url).send().await.map_err(|e| {
        crate::diagnostics::http_error(source, &e); format!("{component} 下载源连接失败")
    })?;
    crate::diagnostics::http_response(source, &response);
    let mut response = response.error_for_status().map_err(|e| {
        crate::diagnostics::http_error(source, &e); format!("{component} 下载源返回错误")
    })?;
    if response.status() != reqwest::StatusCode::OK { return Err("依赖下载响应状态不受支持".into()); }
    let total = response.content_length();
    if total.is_some_and(|n| n == 0 || n > limit) { return Err("依赖安装包大小异常".into()); }
    // Each attempt truncates the previous partial archive. No mixing sources.
    let mut file = fs::File::create(archive).map_err(crate::error)?;
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let started = Instant::now();
    let mut last_progress = started;
    download_progress(component, 0, total, started);
    while let Some(chunk) = response.chunk().await.map_err(|e| {
        crate::diagnostics::http_error(source, &e);
        download_progress(component, size, total, started);
        if e.is_timeout() { format!("{component} 下载超时，已接收 {size} 字节") }
        else { format!("{component} 下载中断，已接收 {size} 字节") }
    })? {
        size += chunk.len() as u64;
        if size > limit { return Err("依赖安装包超过大小上限".into()); }
        hash.update(&chunk);
        file.write_all(&chunk).map_err(crate::error)?;
        if let Some(reporter) = reporter { reporter.download(size, total); }
        if last_progress.elapsed() >= Duration::from_secs(2) {
            download_progress(component, size, total, started);
            last_progress = Instant::now();
        }
    }
    download_progress(component, size, total, started);
    file.sync_all().map_err(crate::error)?;
    drop(file);
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let valid = size > 0 && total.map_or(true, |n| n == size) && actual == expected;
    crate::diagnostics::note("checksum", format!("component={component}; source={source}; bytes={size}; valid={valid}"));
    if !valid { return Err("依赖安装包 SHA-256 或长度校验失败，未执行安装".into()); }
    Ok(())
}

async fn fetch_pinned_dependency(
    component: &str, relative: &str, official_source: &'static str,
    official_url: &str, asset: &str, expected: &str, archive: &Path,
    reporter: Option<&InstallReporter>,
) -> Result<(), String> {
    crate::diagnostics::network_context();
    let mirror_url = format!("{DEPENDENCY_MIRROR}/{relative}");
    match fetch_dependency_attempt(component, DEPENDENCY_MIRROR_HOST, &mirror_url, asset, expected, archive, reporter, true).await {
        Ok(()) => return Ok(()),
        Err(_) => {
            // Do not log untrusted response bodies or URLs. A digest mismatch
            // never authorizes execution; discard the partial/bad mirror bytes.
            crate::diagnostics::note("download-fallback", format!("component={component}; from={DEPENDENCY_MIRROR_HOST}; to={official_source}"));
            if archive.exists() { fs::remove_file(archive).map_err(crate::error)?; }
        }
    }
    fetch_dependency_attempt(component, official_source, official_url, asset, expected, archive, reporter, false).await
        .map_err(|error| format!("灵妙镜像及官方源下载均未成功：{error}"))
}

// Pinned release and hashes from the official 2026-12-09 Node.js 22 LTS release:
// https://nodejs.org/en/blog/release/v22.24.0
// Updating this allowlist requires code review. No remote manifest may override it.
const RUNTIME_VERSION: &str = "v22.24.0";

fn runtime_root(home: &Path) -> PathBuf {
    home.join(".lingmiao/runtime/node")
}

fn native_arch() -> &'static str {
    // The desktop process itself can be running under Rosetta or Windows emulation.
    #[cfg(all(target_os="macos",target_arch="x86_64"))]
    if Command::new("/usr/sbin/sysctl").args(["-n","hw.optional.arm64"]).output()
        .is_ok_and(|r|r.status.success() && r.stdout.starts_with(b"1")) {return "aarch64";}
    #[cfg(windows)]
    if env::var("PROCESSOR_ARCHITEW6432").is_ok_and(|a|a.eq_ignore_ascii_case("ARM64")) {
        return "aarch64";
    }
    env::consts::ARCH
}

fn node_cpu(arch:&str) -> &str {
    match arch {"x86_64"=>"x64","aarch64"=>"arm64",x=>x}
}

#[test]
fn emulated_node_does_not_override_native_target() {
    let os=match env::consts::OS {"macos"=>"darwin","windows"=>"win32",x=>x};
    assert!(compatible_target(&format!("{os}-arm64-127"),"aarch64"));
    assert!(!compatible_target(&format!("{os}-x64-127"),"aarch64"));
    assert!(compatible_target(&format!("{os}-x64-137"),"x86_64"));
    assert!(!compatible_target(&format!("{os}-arm64-999"),"aarch64"));
}

fn compatible_target(id:&str, arch:&str) -> bool {
    let os=match env::consts::OS {"macos"=>"darwin","windows"=>"win32",x=>x};
    let Some((name,abi))=id.rsplit_once('-') else { return false };
    name==format!("{os}-{}",node_cpu(arch)) && matches!(abi,"127"|"137"|"141"|"147")
}

async fn node_identity(node:&Path) -> Option<String> {
    let mut command=command_for_node(node).ok()?;
    command.args(["-p","process.platform+'-'+process.arch+'-'+process.versions.modules"]);
    run(command,Duration::from_secs(5),"检测 Node.js 模块兼容性").await.ok()
}

// New packages record a validated platform and ABI, never an executable path.
// A failed installation must leave existing runtime selection untouched.
async fn matching_runtime(home:&Path, exact:Option<&str>) -> Option<(PathBuf,String,String)> {
    let arch=native_arch();
    let mut paths:Vec<_>=fs::read_dir(runtime_root(home).join("platforms")).into_iter()
        .flatten().flatten().filter(|e|e.file_name().to_string_lossy().starts_with("node-v"))
        .map(|e|runtime_node(&e.path())).collect();
    paths.sort();
    paths.extend(executable_paths("node",home));
    matching_runtime_from(home,paths,arch,exact).await
}

async fn matching_runtime_from(home:&Path,paths:Vec<PathBuf>,arch:&str,exact:Option<&str>)
    -> Option<(PathBuf,String,String)> {
    for path in paths {
        let Some(id)=node_identity(&path).await else { continue };
        if !exact.map_or_else(|| compatible_target(&id,arch),|expected| id==expected) { continue; }
        if let Ok(ready)=installation_runtime_from(home,vec![path]).await { return Some(ready); }
    }
    None
}

fn runtime_asset() -> Option<(&'static str, &'static str)> {
    match (std::env::consts::OS, native_arch()) {
        ("windows", "x86_64") => Some(("win-x64.zip", "4263b6f719b291ceec663d4416100e745429f3981e76eb97d362409e635e3366")),
        ("windows", "aarch64") => Some(("win-arm64.zip", "05f458a6f16a9f035b1ee8e007416892b081fc3e3ce89f8f60feba99a8efae61")),
        ("macos", "aarch64") => Some(("darwin-arm64.tar.gz", "3c50870c74752340f1413be9b5005f1b1d71dbbe8e1a890a9425568614a75b5b")),
        ("macos", "x86_64") => Some(("darwin-x64.tar.gz", "c31d8e8e0312aa534472f9bbc08745cc00df11ec32038a29a52c34a486478741")),
        _ => None,
    }
}

fn archive_stem(asset: &str) -> &str {
    asset.strip_suffix(".zip").or_else(|| asset.strip_suffix(".tar.gz")).unwrap_or(asset)
}

fn runtime_node(directory: &Path) -> PathBuf {
    if cfg!(windows) { directory.join("node.exe") } else { directory.join("bin/node") }
}

fn native_tar() -> Result<PathBuf, String> {
    #[cfg(windows)]
    let tar = env::var_os("SystemRoot").map(PathBuf::from)
        .filter(|path| path.is_absolute()).ok_or("无法定位 Windows 系统目录")?
        .join("System32/tar.exe");
    #[cfg(not(windows))]
    let tar = PathBuf::from("/usr/bin/tar");
    if !tar.is_file() { return Err("系统缺少解压工具，请联系管理员修复系统组件。".into()); }
    Ok(tar)
}

// Throttled, structured progress retains no URLs, output, or credentials.
fn download_progress(component: &str, bytes: u64, total: Option<u64>, started: Instant) {
    let total = total.map(|value| value.to_string()).unwrap_or_else(|| "-".into());
    crate::diagnostics::note("download-progress", format!("component={component}; bytes={bytes}; total={total}; elapsedMs={}", started.elapsed().as_millis()));
}

/// Only called in response to a local, explicitly requested installation.
/// Compatible external installs are reused. A verified archive is extracted
/// in a staging directory, probed, and atomically renamed before discovery.
pub(super) async fn ensure_runtime(home: &Path, reporter: Option<&InstallReporter>) -> Result<(PathBuf, String, String), String> {
    prepare_runtime(home, reporter, false).await
}

pub(super) async fn prepare_runtime(home: &Path, reporter: Option<&InstallReporter>, reinstall: bool) -> Result<(PathBuf, String, String), String> {
    prepare_runtime_for(home,reporter,reinstall,cfg!(any(windows,target_os="macos"))).await
}

async fn prepare_runtime_for(home:&Path,reporter:Option<&InstallReporter>,reinstall:bool,
    platform_install:bool) -> Result<(PathBuf,String,String),String> {
    if platform_install && !reinstall {
        if let Some(ready)=matching_runtime(home,None).await { return Ok(ready); }
    } else if !reinstall { if let Ok(ready)=installation_runtime(home).await { return Ok(ready); } }
    let (asset, expected) = runtime_asset().ok_or("当前系统架构暂不支持自动准备 Node.js，请联系管理员。")?;
    let root = if platform_install {runtime_root(home).join("platforms")} else {runtime_root(home)};
    fs::create_dir_all(&root).map_err(crate::error)?;
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true)
        .open(root.join("install.lock")).map_err(crate::error)?;
    lock.try_lock().map_err(|_| "另一个安装任务正在准备 Node.js，请稍后重试")?;
    if !platform_install && !reinstall { if let Ok(ready) = installation_runtime(home).await { return Ok(ready); } }
    let tar = native_tar()?;
    let stem = format!("node-{RUNTIME_VERSION}-{}", archive_stem(asset));
    let file_name = format!("node-{RUNTIME_VERSION}-{asset}");
    let url = format!("https://nodejs.org/dist/{RUNTIME_VERSION}/{file_name}");
    let stage = tempfile::Builder::new().prefix(".stage-").tempdir_in(&root).map_err(crate::error)?;
    let archive = stage.path().join(&file_name);
    if let Some(reporter) = reporter {
        reporter.phase("runtime");
        reporter.download(0, None);
    }
    fetch_pinned_dependency("node", &format!("node/{RUNTIME_VERSION}/{file_name}"), "nodejs.org",
        &url, &file_name, expected, &archive, reporter).await?;
    if let Some(reporter) = reporter { reporter.phase("runtime-verifying"); }
    let mut extract = Command::new(tar);
    extract.arg("-xf").arg(&archive).arg("-C").arg(stage.path());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        extract.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    run(extract, Duration::from_secs(180), "解压 Node.js").await?;
    let unpacked = stage.path().join(&stem);
    let (_, version, npm) = installation_runtime_from(home, vec![runtime_node(&unpacked)])
        .await.map_err(RuntimeStatus::into_error)?;
    if version != RUNTIME_VERSION { return Err("Node.js 安装包版本与固定版本不符".into()); }
    if platform_install && !node_identity(&runtime_node(&unpacked)).await
        .is_some_and(|id|compatible_target(&id,native_arch())) {return Err("Node.js 架构校验失败".into());}
    // Keep a unique verified directory. Existing installations remain intact,
    // including any runtime still used by a detached CloudCLI process.
    let suffix = stage.path().file_name().and_then(|n| n.to_str()).ok_or("安装目录无效")?;
    let target = root.join(format!("{stem}-{suffix}"));
    fs::rename(&unpacked, &target).map_err(crate::error)?;
    Ok((runtime_node(&target), version, npm))
}


// Git for Windows full portable archive, including Git Bash, verified using
// GitHub's asset SHA-256 from v2.56.1.windows.2. No registry/global PATH edits.
#[cfg(windows)]
fn windows_git_root(home: &Path) -> PathBuf { home.join(".lingmiao/runtime/git") }

#[cfg(windows)]
fn windows_git_candidates(home: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut roots: Vec<PathBuf> = fs::read_dir(windows_git_root(home)).into_iter()
        .flatten().flatten().filter(|entry| entry.file_name().to_string_lossy().starts_with("git-"))
        .map(|entry| entry.path()).collect();
    roots.sort_by(|a,b| b.cmp(a));
    for name in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "LOCALAPPDATA"] {
        if let Some(value) = env::var_os(name) {
            let base = PathBuf::from(value);
            if base.is_absolute() { roots.push(base.join("Git")); roots.push(base.join("Programs/Git")); }
        }
    }
    roots.push(home.join("AppData/Local/Programs/Git"));
    for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()).filter(|p| p.is_absolute()) {
        roots.push(dir.clone());
        if let Some(parent) = dir.parent() { roots.push(parent.to_owned()); }
    }
    let mut seen = std::collections::HashSet::new();
    roots.into_iter().filter(|root| seen.insert(root.clone())).filter_map(|root| {
        let git = root.join("cmd/git.exe");
        let bash = root.join("bin/bash.exe");
        (git.is_file() && bash.is_file()).then_some((git,bash))
    }).collect()
}

#[cfg(windows)]
async fn verified_windows_git(home: &Path) -> Option<(PathBuf, PathBuf, String)> {
    let candidates = windows_git_candidates(home);
    crate::diagnostics::note("runtime-candidates", format!("component=git; count={}", candidates.len()));
    for (git,bash) in candidates {
        let mut cmd = Command::new(&git); cmd.arg("--version");
        let mut shell = Command::new(&bash); shell.arg("--version");
        if let Ok(version) = run(cmd, Duration::from_secs(5), "检测 Git").await {
            if version.starts_with("git version ") && run(shell, Duration::from_secs(5), "检测 Git Bash").await.is_ok() {
                return Some((git, bash, version));
            }
        }
    }
    None
}

#[cfg(windows)]
pub(super) async fn check_git(home: &Path) -> Result<String, String> {
    verified_windows_git(home).await.map(|(_, _, version)|version).ok_or_else(|| "Git / Git Bash 未安装或无法执行".into())
}

#[cfg(not(windows))]
pub(super) async fn check_git(home: &Path) -> Result<String, String> {
    let mut candidates = executable_paths("git", home);
    for binary in ["/usr/bin/git", "/bin/git"] {
        let p = PathBuf::from(binary);
        if p.is_file() && !candidates.contains(&p) { candidates.push(p); }
    }
    crate::diagnostics::note("runtime-candidates", format!("component=git; count={}", candidates.len()));
    for git in candidates {
        // The macOS system shim is not a working Git before CLT/Xcode is installed.
        #[cfg(target_os="macos")]
        if git == Path::new("/usr/bin/git") {
            let mut selected = Command::new("/usr/bin/xcode-select"); selected.arg("-p");
            if run(selected, Duration::from_secs(5), "检测 Xcode 工具").await.is_err() { continue; }
        }
        let mut cmd=Command::new(git); cmd.arg("--version");
        if let Ok(version) = run(cmd,Duration::from_secs(10),"检测 Git").await {
            if version.starts_with("git version ") { return Ok(version); }
        }
    }
    Err("未检测到可执行的 Git".into())
}

#[cfg(windows)]
pub(super) async fn ensure_git(home: &Path) -> Result<String, String> {
    prepare_git(home, false).await
}

#[cfg(windows)]
pub(super) async fn prepare_git(home: &Path, reinstall: bool) -> Result<String, String> {
    if !reinstall { if let Some((_, _, version)) = verified_windows_git(home).await { return Ok(version); } }
    let (asset,expected) = match std::env::consts::ARCH {
        "x86_64" => ("PortableGit-2.56.1.2-64-bit.7z.exe","61c3b2828a05e801c8b0f70abfd6df3d8af8c25dfd117d96aadb28f6f326f391"),
        "aarch64" => ("PortableGit-2.56.1.2-arm64.7z.exe","6f417e0941afd7fb2db81ffea2984bb77b8df23e595cb183bc38fb3b6d43e30e"),
        _ => return Err("当前 Windows 架构没有受支持的 Git 安装包".into()),
    };
    let root = windows_git_root(home);
    fs::create_dir_all(&root).map_err(crate::error)?;
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true)
        .open(root.join("install.lock")).map_err(crate::error)?;
    lock.try_lock().map_err(|_| "Git 正在准备，请稍后重试")?;
    if !reinstall { if let Some((_, _, version)) = verified_windows_git(home).await { return Ok(version); } }
    let stage = tempfile::Builder::new().prefix(".stage-").tempdir_in(&root).map_err(crate::error)?;
    let archive = stage.path().join(asset);
    let target = stage.path().join("git");
    const GIT_RELEASE: &str = "v2.56.1.windows.2";
    fetch_pinned_dependency("git", &format!("git/{GIT_RELEASE}/{asset}"), "github.com",
        &format!("https://github.com/git-for-windows/git/releases/download/{GIT_RELEASE}/{asset}"),
        asset, expected, &archive, None).await?;
    // The official portable SFX unpacks into a private staging directory.
    let mut extract=Command::new(&archive);
    extract.arg("-y").arg(format!("-o{}",target.display()));
    use std::os::windows::process::CommandExt;
    extract.creation_flags(0x08000000);
    run(extract,Duration::from_secs(180),"解压 Git").await?;
    let mut git=Command::new(target.join("cmd/git.exe")); git.arg("--version");
    let version=run(git,Duration::from_secs(10),"检测 Git").await?;
    if !version.starts_with("git version 2.56.1") { return Err("Git 版本验证失败".into()); }
    let mut bash=Command::new(target.join("bin/bash.exe")); bash.arg("--version");
    run(bash,Duration::from_secs(10),"检测 Git Bash").await?;
    let suffix=stage.path().file_name().and_then(|n|n.to_str()).ok_or("安装目录无效")?;
    fs::rename(&target,root.join(format!("git-2.56.1.2-{suffix}"))).map_err(crate::error)?;
    check_git(home).await
}

#[cfg(not(windows))]
pub(super) async fn ensure_git(home: &Path) -> Result<String, String> {
    prepare_git(home, false).await
}

#[cfg(not(windows))]
pub(super) async fn prepare_git(home: &Path, _reinstall: bool) -> Result<String, String> {
    // Never replace a usable system Git. Only an explicit prepare/repair calls this.
    if let Ok(version) = check_git(home).await { return Ok(version); }
    #[cfg(target_os="macos")]
    {
        if let Some(brew) = executable("brew", home) {
            let mut install = Command::new(brew); install.args(["install", "git"]);
            install.env("HOMEBREW_NO_AUTO_UPDATE", "1");
            let _ = run(install, Duration::from_secs(300), "安装 Git").await;
            if let Ok(version) = check_git(home).await { return Ok(version); }
            crate::diagnostics::note("git-fallback", "Homebrew -> Apple Command Line Tools");
        }
        {
            let mut install = Command::new("/usr/bin/xcode-select"); install.arg("--install");
            run(install, Duration::from_secs(10), "请求安装 Xcode 命令行工具").await?;
            crate::diagnostics::note("git-setup", "等待系统安装命令行工具");
            for _ in 0..60 {
                tokio::time::sleep(Duration::from_secs(5)).await;
                if let Ok(version) = check_git(home).await { return Ok(version); }
            }
            return Err("尚未检测到 Git，请完成 Apple 命令行工具安装后重新检查。".into());
        }
    }
    #[cfg(target_os="linux")]
    {
        // Do not prompt for passwords from a background process or silently elevate.
        // An existing passwordless sudo policy or an already privileged process may install.
        let options: [(&str, &[&str]); 4] = [
            ("/usr/bin/apt-get", &["install", "-y", "git"]),
            ("/usr/bin/dnf", &["install", "-y", "git"]),
            ("/usr/bin/yum", &["install", "-y", "git"]),
            ("/sbin/apk", &["add", "git"]),
        ];
        let (manager, args) = options.into_iter().find(|(p, _)| Path::new(p).is_file())
            .ok_or("未发现受支持的软件包管理器，请安装 Git 后重试。")?;
        let mut identity=Command::new("/usr/bin/id"); identity.arg("-u");
        let privileged = run(identity, Duration::from_secs(5), "检测安装权限").await.as_deref() == Ok("0");
        let mut install = if privileged { Command::new(manager) } else {
            if !Path::new("/usr/bin/sudo").is_file() { return Err("安装 Git 需要系统管理员权限，请授权后重试。".into()); }
            let mut sudo = Command::new("/usr/bin/sudo"); sudo.args(["-n", manager]); sudo
        };
        install.args(args);
        run(install, Duration::from_secs(600), "安装 Git").await
            .map_err(|err| format!("{err}；请核对软件源、网络和系统管理员权限。"))?;
    }
    check_git(home).await
}

pub async fn runtime_status(home: &Path) -> RuntimeStatus {
    if cfg!(any(windows,target_os="macos")) {
        if let Some((node,version,npm_version))=matching_runtime(home,None).await {
            return RuntimeStatus {
                platform:node_identity(&node).await.as_deref().and_then(platform::target),
                node_version:Some(version),npm_version:Some(npm_version),problem:None,
            };
        }
        return RuntimeStatus::problem(None,format!("缺少可用的 {} 版 Node.js 或配套 npm，安装时将自动准备，保留系统原有版本。",node_cpu(native_arch())));
    }
    match installation_runtime(home).await {
        Ok((_, version, npm_version)) => RuntimeStatus {
            platform: None,
            node_version: Some(version),
            npm_version: Some(npm_version),
            problem: None,
        },
        Err(status) => status,
    }
}

/// A bounded progress projection; never includes raw subprocess output,
/// registry URLs, environment values, private filesystem paths or credentials.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallProgress {
    pub platform: Option<&'static str>,
    pub operation_id: String,
    pub version: String,
    pub phase: &'static str,
    pub running: bool,
    pub started_at: u64,
    pub updated_at: u64,
    pub received_bytes: u64,
    pub total_bytes: Option<u64>,
    pub dependency_total: usize,
    pub manifests_found: usize,
    pub files_changed_at: u64,
    pub scanned_at: u64,
    pub npm_output_at: u64,
    pub progress_at: u64,
    pub idle_limit_secs: u64,
    pub total_limit_secs: u64,
    #[serde(skip)]
    progress_tick: Option<Instant>,
    pub npm_fetches: u64,
    pub npm_hits: u64,
    pub npm_memory: Option<[u32;5]>,
    pub npm_failures: u64,
    pub dependency_start: u64,
    pub download_start: u64,
    pub install_mode: Option<&'static str>,
    pub seed_status: Option<&'static str>,
    pub seed_matches: usize,
    pub activity: Vec<InstallActivity>,
    pub npm_exit_code: Option<i32>,
    pub npm_failure: Option<&'static str>,
    pub npm_error_code: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallActivity {
    pub at: u64,
    pub package: Option<&'static str>,
    pub kind: &'static str,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_millis().min(u64::MAX as u128) as u64
}

#[derive(Default, Clone)]
pub struct InstallReporter(std::sync::Arc<std::sync::Mutex<Option<InstallProgress>>>);

impl InstallReporter {
    pub fn snapshot(&self) -> Option<InstallProgress> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn begin(&self, operation_id: String, version: String) {
        let at = now_ms();
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(InstallProgress {
            platform: None, operation_id, version, phase: "checking", running: true,
            started_at: at, updated_at: at, received_bytes: 0,
            dependency_total: 0, manifests_found: 0, files_changed_at: 0, scanned_at: 0, npm_output_at: 0,
            progress_at: 0, progress_tick: None, idle_limit_secs: DEPENDENCY_IDLE.as_secs(), total_limit_secs: DEPENDENCY_MAX.as_secs(),
            npm_fetches: 0, npm_hits: 0, npm_memory: None, npm_failures: 0, dependency_start: 0, download_start: 0,
            install_mode: None, seed_status: None, seed_matches: 0,
            total_bytes: None, activity: Vec::new(), npm_exit_code: None, npm_failure: None, npm_error_code: None,
        });
        self.phase("checking");
    }

    pub fn phase(&self, phase: &'static str) {
        crate::diagnostics::note("install-phase", phase);
        if let Some(p) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            p.phase = phase;
            if phase == "dependencies" && p.dependency_start == 0 { p.dependency_start = now_ms(); }
            p.running = !matches!(phase, "complete" | "failed");
            Self::append(p, phase);
        }
    }

    fn append(p: &mut InstallProgress, kind: &'static str) {
        Self::record(p, kind, None);
    }

    fn record(p: &mut InstallProgress, kind: &'static str, package: Option<&'static str>) {
        p.updated_at = now_ms();
        // Consecutive output of the same category is coalesced. No raw text.
        if p.activity.last().is_some_and(|entry| entry.kind == kind && entry.package == package) {
            if let Some(entry) = p.activity.last_mut() { entry.at = p.updated_at; }
            return;
        }
        p.activity.push(InstallActivity { at: p.updated_at, kind, package });
        if p.activity.len() > 40 { p.activity.remove(0); }
    }

    fn download(&self, received: u64, total: Option<u64>) {
        if let Some(p) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            if received == 0 || p.download_start == 0 { p.download_start = now_ms(); }
            p.received_bytes = received;
            p.total_bytes = total.filter(|n| *n >= received && *n > 0);
            p.updated_at = now_ms();
        }
    }

    fn native_event(&self, kind: &'static str) {
        crate::diagnostics::note("native-prebuild", kind);
        if let Some(p) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            Self::append(p, kind);
        }
    }

    fn seed_event(&self, kind: &'static str) {
        crate::diagnostics::note("npm-cache",kind);
        if let Some(p)=self.0.lock().unwrap_or_else(|e|e.into_inner()).as_mut() { p.seed_status = Some(kind); Self::append(p,kind); }
    }

    fn locked_install(&self) {
        crate::diagnostics::note("npm-install", "locked-ci");
        if let Some(p) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            p.install_mode = Some("lockedInstall");
            Self::append(p, "lockedInstall");
        }
    }

    fn npm_attempt(&self, refresh: bool) {
        let kind = if refresh { "registryRefresh" } else { "cacheFirst" };
        crate::diagnostics::note("npm-fetch-policy", kind);
        if let Some(p) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            p.npm_error_code = None;
            p.npm_exit_code = None;
            p.npm_failure = None;
            p.npm_memory = None;
            Self::made_progress(p);
            Self::append(p, kind);
        }
    }

    fn observe(&self, bytes: &[u8]) {
        let kind = classify_install_output(bytes);
        if let Some(p) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            p.npm_output_at = now_ms();
            if let Some(values) = memory_sample(bytes) {
                if values[2] > p.npm_memory.map_or(0, |v| v[2]) { Self::made_progress(p); }
                p.npm_memory = Some(values);
                return;
            }
            if let Some(reason) = fatal_category(bytes) {
                if p.npm_failure != Some("NODE_OOM") { p.npm_failure = Some(reason); }
            }
            if npm_completed_work(bytes) { Self::made_progress(p); }
            match kind {
                "cacheHit" => p.npm_hits += 1,
                "fetching" => p.npm_fetches += 1,
                "networkRetry" => p.npm_failures += 1,
                _ => {}
            }
            Self::record(p, kind, public_package(bytes));
        }
    }

    fn observe_npm_error(&self, bytes: &[u8]) {
        if let Some(code) = npm_error_code(bytes) {
            if let Some(p) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                p.npm_error_code = Some(code);
            }
        }
    }
}

// Strict allowlist: never forward registry URLs, paths, or subprocess text.
fn fatal_category(bytes: &[u8]) -> Option<&'static str> {
    let line = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    if line.contains("npm ci") && line.contains("in sync") { Some("LOCK_MISMATCH") }
    else if line.contains("heap out of memory") || line.contains("fatal process out of memory") { Some("NODE_OOM") }
    else if line.contains("assertion failed") || (line.contains("assertion ") && line.contains(" failed")) { Some("NODE_ASSERT") }
    else if line.contains("fatal error:") { Some("NODE_FATAL") }
    else { None }
}

fn npm_error_code(bytes: &[u8]) -> Option<&'static str> {
    let text = String::from_utf8_lossy(bytes);
    text.lines().filter_map(|line| {
        let line = line.trim();
        let code = line.strip_prefix("npm error code ")
            .or_else(|| line.strip_prefix("npm ERR! code "))?;
        match code.trim() {
            "EUSAGE" => Some("EUSAGE"),
            "EBUSY" => Some("EBUSY"),
            "ENOENT" => Some("ENOENT"),
            "ENAMETOOLONG" => Some("ENAMETOOLONG"),
            "ETARGET" => Some("ETARGET"),
            "ENOTFOUND" => Some("ENOTFOUND"),
            "EAI_AGAIN" => Some("EAI_AGAIN"),
            "ECONNRESET" => Some("ECONNRESET"),
            "ETIMEDOUT" => Some("ETIMEDOUT"),
            "ECONNREFUSED" => Some("ECONNREFUSED"),
            "EACCES" => Some("EACCES"),
            "EPERM" => Some("EPERM"),
            "ENOSPC" => Some("ENOSPC"),
            "EINTEGRITY" => Some("EINTEGRITY"),
            "ERESOLVE" => Some("ERESOLVE"),
            "E401" => Some("E401"),
            "E403" => Some("E403"),
            "E404" => Some("E404"),
            _ => None,
        }
    }).last()
}

fn npm_install_failure(status: impl std::fmt::Display, code: Option<&str>) -> String {
    if code == Some("ETARGET") {
        return format!("npm 安装失败（{status}，ETARGET）：当前 npm 源未返回所需的依赖版本，请稍后重试；若仍失败，请检查 npm 源是否已同步。");
    }
    let status = match code {
        Some(code) => format!("{status}，{code}"),
        None => status.to_string(),
    };
    format!("npm 安装失败（{status}），请查看安装诊断日志。")
}

// Only static public names may reach the UI, even for malicious script output.
fn public_package(bytes: &[u8]) -> Option<&'static str> {
    let line = std::str::from_utf8(bytes).ok()?;
    let token = if let Some(run) = line.strip_prefix("npm info run ") {
        run.split_whitespace().next()?.split('@').next()?
    } else {
        let http = line.strip_prefix("npm http ")?;
        let url = http.split_whitespace().find_map(|word|
            word.strip_prefix("https://registry.npmjs.org/")
                .or_else(|| word.strip_prefix("https://registry.npmmirror.com/")))?;
        url.split(['/', '?', '#']).next()?
    };
    ["node-pty", "better-sqlite3", "sharp", "esbuild", "node-gyp", "prebuild-install",
     "node-addon-api", "typescript", "playwright", "playwright-core", "ws", "express",
     "axios", "debug", "semver", "tar", "glob", "minimatch", "lodash", "undici",
     "sqlite3", "bcrypt", "fsevents", "bufferutil", "zod", "uuid", "vite", "rollup"]
        .into_iter().find(|name| *name == token)
}

#[derive(Default)]
struct NpmLines {
    line: Vec<u8>,
    overflow: bool,
}

impl NpmLines {
    fn feed(&mut self, reporter: &InstallReporter, chunk: &[u8]) {
        for &byte in chunk {
            if matches!(byte, b'\r' | b'\n') {
                if self.overflow { reporter.observe(b""); }
                else if !self.line.is_empty() { reporter.observe(&self.line); }
                self.line.clear();
                self.overflow = false;
            } else if self.line.len() < 8192 { self.line.push(byte); }
            else { self.overflow = true; }
        }
    }
}

// Never copy text from npm, a registry, or a lifecycle script into UI logs.
// A recognized event category is only an observation, not a completed stage.
fn classify_install_output(bytes: &[u8]) -> &'static str {
    let line = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    if line.contains("npm error") || line.contains("npm err!") { "npmError" }
    else if line.contains("npm http") && line.contains("attempt") && line.contains("failed") { "networkRetry" }
    else if line.starts_with("npm http cache ") { "cacheLookup" }
    else if line.contains("cache hit") && npm_completed_work(bytes) { "cacheHit" }
    else if line.contains("node-gyp") || line.contains("prebuild-install") || line.contains("gyp info") { "nativeModules" }
    else if line.contains("npm http fetch") || line.contains("npm http cache") { "fetching" }
    else if line.contains("npm info run") || line.contains("postinstall") { "lifecycle" }
    else { "processOutput" }
}

const DEPENDENCY_IDLE: Duration = Duration::from_secs(600);
const DEPENDENCY_MAX: Duration = Duration::from_secs(1800);

fn npm_completed_work(bytes: &[u8]) -> bool {
    let Ok(line) = std::str::from_utf8(bytes) else { return false };
    if let Some(fetch) = line.strip_prefix("npm http fetch GET ") {
        return matches!(fetch.split_whitespace().next(), Some("200" | "206" | "304"));
    }
    (line.starts_with("npm timing reifyNode:") && line.contains("Completed in"))
        || (line.starts_with("npm info run ") && line.contains("code: 0"))
}

fn dependency_budget(total_left: Duration, idle: Duration) -> Duration {
    total_left.min(DEPENDENCY_IDLE.saturating_sub(idle))
}

// A manifest on disk shows extraction, not successful execution of install scripts.
// Only inspect relative npm package paths in the verified, private staging tree.
fn dependency_paths(lock: &Value) -> Vec<PathBuf> {
    dependency_paths_for(lock, node_cpu(env::consts::ARCH))
}

fn dependency_paths_for(lock: &Value, cpu:&str) -> Vec<PathBuf> {
    let Some(packages) = lock["packages"].as_object() else { return Vec::new() };
    if packages.len() > 20_000 { return Vec::new(); }
    let os = match env::consts::OS { "macos" => "darwin", "windows" => "win32", x => x };
    let supports = |value: &Value, platform: &str| {
        let Some(list) = value.as_array() else { return true };
        let mut positive = false;
        let mut matched = false;
        for entry in list.iter().filter_map(Value::as_str) {
            if let Some(excluded) = entry.strip_prefix('!') {
                if excluded == platform { return false; }
            } else {
                positive = true;
                matched |= entry == platform || entry == "any";
            }
        }
        !positive || matched
    };
    packages.iter().filter_map(|(path, meta)| {
        if !path.starts_with("node_modules/") || path.len() > 1024
            || path.split('/').any(|part| part.is_empty() || part.starts_with('.')
                || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b"@-._~".contains(&b)))
            || meta["dev"] == true || meta["link"] == true
            || !supports(&meta["os"], os) || !supports(&meta["cpu"], cpu) { return None; }
        Some(PathBuf::from(path))
    }).collect()
}

fn count_manifests(root: &Path, paths: &[PathBuf]) -> usize {
    paths.iter().filter(|relative| {
        let mut path = root.to_path_buf();
        for component in relative.components() {
            path.push(component);
            if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) { return false; }
        }
        path.join("package.json").symlink_metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
    }).count()
}

impl InstallReporter {
    fn made_progress(p: &mut InstallProgress) {
        p.progress_at = now_ms();
        p.progress_tick = Some(Instant::now());
    }

    fn sample_manifests(&self, found: usize, total: usize) {
        if let Some(p) = self.0.lock().unwrap_or_else(|e|e.into_inner()).as_mut() {
            p.dependency_total = total;
            p.scanned_at = now_ms();
            if found != p.manifests_found {
                if found > p.manifests_found { Self::made_progress(p); }
                p.manifests_found = found;
                p.files_changed_at = p.scanned_at;
                Self::append(p, "dependencyFiles");
            }
        }
    }
}

pub(super) async fn run_install(
    command: Command, timeout: Duration, reporter: &InstallReporter, step: &'static str,
) -> Result<(), String> {
    use tokio::io::AsyncReadExt;
    crate::diagnostics::command_start(&command, step);
    let watch = command.get_current_dir().map(Path::to_owned).filter(|_| {
        reporter.snapshot().is_some_and(|p| p.install_mode == Some("lockedInstall") && p.phase == "dependencies")
    });
    let mut command = tokio::process::Command::from(command);
    command.stdin(Stdio::null()).stdout(Stdio::piped())
        .stderr(Stdio::piped()).kill_on_drop(true);
    // On Unix, stop the entire npm group on timeout, including native builds.
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(|e| { crate::diagnostics::io_error("npm spawn", &e); "无法启动 npm 安装进程" })?;
    #[cfg(unix)]
    let process_group = child.id();
    let mut stdout = child.stdout.take().ok_or("无法读取 npm 标准输出")?;
    let mut stderr = child.stderr.take().ok_or("无法读取 npm 错误输出")?;
    let output_reporter = reporter.clone();
    let error_reporter = reporter.clone();
    let out_trace = crate::diagnostics::current();
    let err_trace = out_trace.clone();
    let mut read_stdout = tokio::spawn(async move {
        let mut lines = NpmLines::default();
        let mut buffer = [0u8; 4096];
        while let Ok(n) = stdout.read(&mut buffer).await {
            if n == 0 { lines.feed(&output_reporter, b"\n"); break; }
            lines.feed(&output_reporter, &buffer[..n]);
            if let Some(trace)=&out_trace { trace.output("stdout", &buffer[..n]); }
        }
    });
    let mut read_stderr = tokio::spawn(async move {
        let mut buffer = [0u8; 4096];
        let mut lines = NpmLines::default();
        let mut tail = Vec::new();
        while let Ok(n) = stderr.read(&mut buffer).await {
            if n == 0 { lines.feed(&error_reporter, b"\n"); break; }
            lines.feed(&error_reporter, &buffer[..n]);
            if let Some(trace)=&err_trace { trace.output("stderr", &buffer[..n]); }
            // Retain a bounded suffix for npm error codes split across reads.
            tail.extend_from_slice(&buffer[..n]);
            error_reporter.observe_npm_error(&tail);
            if tail.len() > 128 {
                tail.drain(..tail.len() - 128);
            }
        }
    });
    let dependency_job = reporter.snapshot().is_some_and(|p| p.phase == "dependencies" && p.install_mode.is_some());
    let budget_start = Instant::now();
    let mut idle_expired = false;
    let result = {
        let mut wait = Box::pin(async {
            let status = if let Some(root) = watch {
                // Slow filesystem operations stay off the runtime. Only the owning
                // future publishes samples, so a timeout cannot update the next run.
                let mut plan = tokio::task::spawn_blocking(move || {
                    let bytes = fs::read(root.join("npm-shrinkwrap.json")).ok()?;
                    let lock: Value = serde_json::from_slice(&bytes).ok()?;
                    let paths = dependency_paths(&lock);
                    (!paths.is_empty()).then_some((root, paths))
                }).await.ok().flatten();
                if let Some((_, paths)) = &plan { reporter.sample_manifests(0, paths.len()); }
                loop {
                    let Some((root, paths)) = plan.take() else { break child.wait().await? };
                    match tokio::time::timeout(Duration::from_secs(4), child.wait()).await {
                        Ok(result) => break result?,
                        Err(_) => {
                            if let Ok((root, paths, found)) = tokio::task::spawn_blocking(move || {
                                let found = count_manifests(&root, &paths);
                                (root, paths, found)
                            }).await {
                                reporter.sample_manifests(found, paths.len());
                                plan = Some((root, paths));
                            }
                        }
                    }
                }
            } else { child.wait().await? };
            let _ = (&mut read_stdout).await;
            let _ = (&mut read_stderr).await;
            Ok::<_, std::io::Error>(status)
        });
        // Reuse the same future across idle checks, including draining both pipes.
        loop {
            let left = timeout.saturating_sub(budget_start.elapsed());
            let budget = if dependency_job {
                let idle = reporter.snapshot().and_then(|p| p.progress_tick)
                    .unwrap_or(budget_start).elapsed();
                dependency_budget(left, idle)
            } else { left };
            let result = tokio::time::timeout(budget, wait.as_mut()).await;
            if result.is_ok() || !dependency_job || budget_start.elapsed() >= timeout { break result; }
            if reporter.snapshot().and_then(|p| p.progress_tick)
                .unwrap_or(budget_start).elapsed() >= DEPENDENCY_IDLE {
                idle_expired = true;
                break result;
            }
        }
    };
    // If a child has retained the pipes, never let its readers outlive the
    // operation or write to a later operation's progress snapshot.
    read_stdout.abort();
    read_stderr.abort();
    if let Some([limit,peak,count,heap,rss]) = reporter.snapshot().and_then(|p|p.npm_memory) {
        crate::diagnostics::note("npm-memory",format!("limit={limit}; peak={peak}; extracted={count}; heapLimitMiB={heap}; sampledRssMiB={rss}"));
    }
    if let Ok(Ok(status)) = &result {
        crate::diagnostics::note("command-exit", format!("step={step}; success={}; exitCode={}",status.success(),status.code().map(|c|c.to_string()).unwrap_or_else(||"-".into())));
    } else if result.is_err() { crate::diagnostics::note("command-timeout",format!("step={step}")); }
    match result {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(status)) => {
            let mut guard = reporter.0.lock().unwrap_or_else(|e|e.into_inner());
            if let Some(p) = guard.as_mut() {
                p.npm_exit_code = status.code();
                if p.npm_failure.is_none() && status.code()==Some(134) { p.npm_failure = Some("NPM_EXIT_134"); }
                crate::diagnostics::note("npm-failure",format!("exit={:?}; code={}; category={}",
                    status.code(),p.npm_error_code.unwrap_or("-"),p.npm_failure.unwrap_or("-")));
                if !dependency_job && p.npm_error_code.is_some() { crate::diagnostics::npm_failure(p.npm_error_code); }
                return Err(npm_install_failure(status,p.npm_error_code.or(p.npm_failure)));
            }
            Err(npm_install_failure(status,None))
        },
        Ok(Err(_)) => Err("无法确认 npm 安装结果，请重试。".into()),
        Err(_) => {
            #[cfg(unix)]
            if let Some(pid) = process_group {
                // SAFETY: pid was obtained from our own isolated child process.
                unsafe { libc::kill(-(pid as i32), libc::SIGKILL); }
            }
            let _ = child.kill().await;
            if dependency_job {
                let reason = if idle_expired { "idle" } else { "total" };
                crate::diagnostics::note("npm-timeout", reason);
                if let Some(p) = reporter.0.lock().unwrap_or_else(|e|e.into_inner()).as_mut() {
                    p.npm_failure = Some(if idle_expired { "IDLE_TIMEOUT" } else { "TOTAL_TIMEOUT" });
                }
                if idle_expired {
                    return Err("npm 安装超时，连续 10 分钟未检测到依赖写入或下载、脚本完成。请查看诊断日志。".into());
                }
                return Err("npm 安装超时，依赖阶段已达到 30 分钟上限。请查看诊断日志。".into());
            }
            Err("npm 安装超时，请检查网络与依赖下载后重试。".into())
        }
    }
}

async fn download(mut response:reqwest::Response, release: &Release, file: &mut fs::File, reporter: &InstallReporter) -> Result<(), String> {

    crate::diagnostics::http_response("enterprise-package", &response);
    let total = response.content_length();
    reporter.download(0, total);
    let mut hash = Sha256::new();
    let mut size = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| { crate::diagnostics::http_error("enterprise-package", &e); "CloudCLI 下载中断，请重试" })?
    {
        size += chunk.len();
        if size > 256 * 1024 * 1024 {
            return Err("CloudCLI 安装包超过下载大小上限".into());
        }
        hash.update(&chunk);
        reporter.download(size as u64, total);
        file.write_all(&chunk)
            .map_err(|e| format!("保存安装包失败：{e}"))?;
    }
    reporter.phase("checksum");
    crate::diagnostics::note("download-complete", format!("component=cloudcli; bytes={size}"));
    if size == 0
        || {
            hash.finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
                != release.sha256
        }
    {
        return Err("CloudCLI 安装包完整性校验失败".into());
    }
    Ok(())
}

fn isolated_node(executable: &Path, probe_home: &Path) -> Result<Command, String> {
    let node = command_for_node(executable)?;
    let mut command = Command::new(node.get_program());
    command
        .env_clear()
        .envs(
            node.get_envs()
                .filter_map(|(key, value)| value.map(|value| (key, value))),
        )
        .env("HOME", probe_home)
        .env("USERPROFILE", probe_home)
        .env("APPDATA", probe_home)
        .env("LOCALAPPDATA", probe_home)
        .env("XDG_CONFIG_HOME", probe_home)
        .env("XDG_DATA_HOME", probe_home)
        .env("XDG_CACHE_HOME", probe_home)
        .current_dir(probe_home);
    if let Some(system_root) = env::var_os("SystemRoot") {
        command.env("SystemRoot", system_root);
    }
    Ok(command)
}

async fn validate_candidate(
    executable: &Path,
    probe_home: &Path,
    entry: &Path,
    version: &str,
) -> Result<(), String> {
    let mut node = isolated_node(executable, probe_home)?;
    node.arg(entry).arg("--version");
    if run(node, Duration::from_secs(30), "验证 CloudCLI").await? != version {
        return Err("CloudCLI 可执行版本与选定版本不一致".into());
    }

    let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(crate::error)?;
    let port = socket.local_addr().map_err(crate::error)?.port();
    drop(socket);
    let target = crate::connection::normalize(&format!("http://127.0.0.1:{port}/"))?;
    let mut node = isolated_node(executable, probe_home)?;
    node.arg(entry)
        .arg("start")
        .env("HOST", "127.0.0.1")
        .env("SERVER_PORT", port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = tokio::process::Command::from(node)
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("候选 CloudCLI 无法启动：{e}"))?;
    let result = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            if let Some(status) = child.try_wait().map_err(crate::error)? {
                return Err(format!("候选 CloudCLI 未就绪即退出（{status}）"));
            }
            if let Ok(health) = crate::connection::probe(&target).await {
                if health.version.as_deref() == Some(version)
                    && health.runtime.as_deref() == Some("node")
                {
                    let client = reqwest::Client::builder()
                        .no_proxy()
                        .redirect(reqwest::redirect::Policy::none())
                        .timeout(Duration::from_secs(4))
                        .build()
                        .map_err(crate::error)?;
                    let guarded = client
                        .get(
                            target
                                .join("api/providers/sessions/running")
                                .map_err(crate::error)?,
                        )
                        .send()
                        .await
                        .map_err(|_| "无法验证候选 CloudCLI API")?;
                    return if guarded.status() == reqwest::StatusCode::UNAUTHORIZED {
                        Ok(())
                    } else {
                        Err("候选 CloudCLI API 未通过认证检查".into())
                    };
                }
                return Err("候选 CloudCLI 运行版本或运行环境不符".into());
            }
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
    })
    .await;
    // Reap the isolated process before dropping its temporary home.
    if child.try_wait().map_err(crate::error)?.is_none() {
        child.kill().await.map_err(crate::error)?;
    }
    result.map_err(|_| "候选 CloudCLI 未在隔离环境中就绪，请检查 Node.js 和安装环境")?
}

// Invoked under the cross-process install lock. Never lower the signed sequence
// of either channel. Only the user's installed preview may be replaced by stable.
fn should_install(active: Option<&str>, target: &str, confirmed_from: Option<&str>) -> Result<bool, String> {
    let next = version_parts(target).ok_or("工作台版本无效")?;
    let Some(current) = active else {
        return if confirmed_from.is_none() {Ok(true)} else {Err("安装记录已变化，请重新检查".into())};
    };
    let previous = version_parts(current).ok_or("已安装版本无效")?;
    if let Some(confirmed) = confirmed_from {
        if current == confirmed && previous[4] < 2 && next[4] == 2 && next < previous {
            return Ok(true);
        }
        return Err("回退目标或本机版本已变化，请重新确认".into());
    }
    if next < previous {return Err("禁止自动降级，请检查发行渠道并确认回退".into());}
    Ok(next != previous)
}

pub async fn install_with_progress(root: &Path, home: &Path, expected: &str, release: Release, response:reqwest::Response, reporter: &InstallReporter, confirmed_from: Option<&str>) -> Result<Installed, String> {
    install_or_repair_with_progress(root, home, expected, release, response, reporter, confirmed_from, false, None).await
}

// The descriptor and lock are inside the authenticated release. Never read
// a remote manifest or trust filenames from the downloaded archive.
async fn seed_dependencies(package: &Path, root: &Path, reporter: &InstallReporter) -> Result<Option<Vec<u8>>, String> {
    use base64::Engine;
    let descriptor = package.join("scripts/release/npm-seed.json");
    if !descriptor.is_file() { return Ok(None); }
    let meta: Value = serde_json::from_slice(&fs::read(descriptor).map_err(crate::error)?).map_err(crate::error)?;
    let digest = meta["sha256"].as_str().ok_or("缺少缓存摘要")?;
    if digest.len()!=64 || !digest.bytes().all(|x|x.is_ascii_hexdigit()) || meta["schema"]!=1 {
        return Err("缓存描述无效".into());
    }
    let dir = root.join("npm-seeds");
    fs::create_dir_all(&dir).map_err(crate::error)?;
    let file = dir.join(format!("{digest}.tar"));
    let sha = |data: &[u8]| -> String { Sha256::digest(data).iter().map(|b|format!("{b:02x}")).collect() };
    let valid = file.metadata().is_ok_and(|m|m.len() <= DEPENDENCY_LIMIT)
        && fs::read(&file).is_ok_and(|b|sha(&b) == digest);
    let temp = tempfile::tempdir_in(&dir).map_err(crate::error)?;
    if !valid {
        let url = format!("{DEPENDENCY_MIRROR}/npm/{digest}/common.tar");
        let part = temp.path().join("seed.tar");
        tokio::time::timeout(Duration::from_secs(45),fetch_dependency_attempt("npm", DEPENDENCY_MIRROR_HOST,
            &url, "common.tar", digest, &part, Some(reporter), true)).await.map_err(|_|"公共缓存超时")??;
        if file.exists() { fs::remove_file(&file).map_err(crate::error)?; }
        fs::rename(&part, &file).map_err(crate::error)?;
    }
    let data = fs::read(&file).map_err(crate::error)?;
    if sha(&data) != digest { return Err("缓存校验失败".into()); }
    let lock_path = package.join("npm-shrinkwrap.json");
    let original = fs::read(&lock_path).map_err(crate::error)?;
    let mut lock: Value = serde_json::from_slice(&original).map_err(crate::error)?;
    let packages = lock["packages"].as_object_mut().ok_or("缺少依赖锁")?;
    let mut index = std::collections::HashMap::new();
    let out = package.join(".verified-seed");
    fs::create_dir(&out).map_err(crate::error)?;
    let mut pos: usize = 0;
    while pos + 512 <= data.len() {
        let hdr = &data[pos..pos+512];
        if hdr.iter().all(|&b|b==0) { break; }
        let len = usize::from_str_radix(std::str::from_utf8(&hdr[124..135]).map_err(crate::error)?,8).map_err(crate::error)?;
        pos += 512;
        if len==0 || len>8*1024*1024 || pos+len>data.len() || hdr[156]!=b'0' {
            return Err("依赖缓存格式无效".into());
        }
        let bytes = &data[pos..pos+len];
        let key = format!("sha512-{}",base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(bytes)));
        let name = format!("{}.tgz",sha(bytes));
        fs::write(out.join(&name),bytes).map_err(crate::error)?;
        index.insert(key,format!("file:.verified-seed/{name}"));
        pos += len.div_ceil(512)*512;
    }
    if meta["count"].as_u64() != Some(index.len() as u64) || index.is_empty() { return Err("缓存数量不符".into()); }
    let mut hits=0;
    for item in packages.values_mut() {
        if let Some(local) = item["integrity"].as_str().and_then(|key|index.get(key)) {
            item["resolved"]=Value::String(local.clone());
            hits+=1;
        }
    }
    crate::diagnostics::note("npm-seed",format!("cacheHit={valid}; matched={hits}"));
    if hits==0 { return Ok(None); }
    if let Some(p) = reporter.0.lock().unwrap_or_else(|e|e.into_inner()).as_mut() { p.seed_matches = hits; }
    let mut updated = tempfile::NamedTempFile::new_in(package).map_err(crate::error)?;
    serde_json::to_writer(&mut updated,&lock).map_err(crate::error)?;
    updated.persist(lock_path).map_err(crate::error)?;
    Ok(Some(original))
}

// npm can re-resolve a mutable transitive dist-tag against the user's
// registry even during ci. Freeze only these known edges to their signed
// lock entries in the candidate. Keep every SRI and resolved URL intact.
fn pin_scan_tags(lock: &mut Value) -> bool {
    let mut changed = false;
    let packages = &mut lock["packages"];
    for name in ["react-grab", "react-doctor"] {
        if packages["node_modules/react-scan"]["dependencies"][name] != "latest" { continue; }
        let nested = format!("node_modules/react-scan/node_modules/{name}");
        let top = format!("node_modules/{name}");
        let target = packages.get(&nested).unwrap_or(&packages[&top]);
        if !target["integrity"].as_str().is_some_and(|s|s.starts_with("sha512-")) {continue;}
        let Some(v) = target["version"].as_str().map(str::to_owned) else {continue};
        if v.split('.').count()!=3 || !v.split('.').all(|part|part.parse::<u32>().is_ok()) {continue;}
        packages["node_modules/react-scan"]["dependencies"][name] = Value::String(v);
        changed = true;
    }
    changed
}

#[test]
fn pin_only_locked_scan_tags() {
    let mut lock=serde_json::json!({"packages":{
        "node_modules/react-scan":{"dependencies":{"react-grab":"latest","react-doctor":"^1.0.0"}},
        "node_modules/react-grab":{"version":"0.2.0","integrity":"sha512-fixture","resolved":"file:fixture.tgz"}
    }});
    let grab=lock["packages"]["node_modules/react-grab"].clone();
    assert!(pin_scan_tags(&mut lock));
    assert!(!pin_scan_tags(&mut lock));
    assert_eq!(lock["packages"]["node_modules/react-grab"],grab);
    assert_eq!(lock["packages"]["node_modules/react-scan"]["dependencies"]["react-grab"],"0.2.0");
    assert_eq!(lock["packages"]["node_modules/react-scan"]["dependencies"]["react-doctor"],"^1.0.0");
}

// Check actual installed versions and layout, including nested packages.
// A registry lock from a different installation is insufficient on its own.
fn matches_locked_modules(pkg: &Path, lock: &Value) -> bool {
    matches_locked_modules_for(pkg,lock,node_cpu(env::consts::ARCH))
}

fn matches_locked_modules_for(pkg:&Path, lock:&Value, cpu:&str) -> bool {
    use std::collections::HashSet;
    let planned=dependency_paths_for(lock,cpu);
    if planned.is_empty() { return false; }
    let mut expected=HashSet::new();
    for path in planned {
        let Some(name)=path.to_str() else {return false};
        let meta=&lock["packages"][name];
        let dir=pkg.join(&path);
        if !dir.exists() && meta["optional"]==true {continue;}
        let Ok(bytes)=fs::read(dir.join("package.json")) else {return false};
        let Ok(actual)=serde_json::from_slice::<Value>(&bytes) else {return false};
        let Some(version)=meta["version"].as_str() else {return false};
        let module=meta["name"].as_str().unwrap_or_else(||name.rsplit("node_modules/").next().unwrap_or(""));
        if actual["version"]!=version || actual["name"]!=module {return false;}
        expected.insert(dir);
    }
    let mut dirs=vec![pkg.join("node_modules")];
    while let Some(dir)=dirs.pop() {
        let Ok(entries)=fs::read_dir(dir) else {return false};
        for entry in entries {
            let Ok(entry)=entry else {return false};
            let name=entry.file_name();
            let name=name.to_string_lossy();
            if name==".bin" || name==".package-lock.json" {continue;}
            if !entry.file_type().is_ok_and(|t|t.is_dir()) {return false;}
            let path=entry.path();
            if name.starts_with('@') {dirs.push(path);continue;}
            if !expected.remove(&path) {return false;}
            if path.join("node_modules").exists() { dirs.push(path.join("node_modules")); }
        }
    }
    expected.is_empty()
}

async fn verify_existing_modules(node:&Path, package:&Path) -> bool {
    let pkg=package.to_owned();
    let matched=tokio::task::spawn_blocking(move || {
        let bytes=fs::read(pkg.join("npm-shrinkwrap.json")).ok()?;
        let lock=serde_json::from_slice(&bytes).ok()?;
        Some(matches_locked_modules(&pkg,&lock))
    }).await.ok().flatten()==Some(true);
    if !matched {return false;}
    probe_native(node,package).await
}

async fn probe_native(node:&Path, package:&Path) -> bool {
    let Ok(mut probe)=command_for_node(node) else {return false};
    probe.current_dir(package).args(["-e",r#"
        const deps=require('./package.json').dependencies || {};
        if(deps['better-sqlite3']) new (require('better-sqlite3'))(':memory:').close();
        if(deps['node-pty']) require('node-pty');
        if(deps.bcrypt) require('bcrypt').hashSync('test',4);
    "#]);
    run(probe,Duration::from_secs(15),"验证旧版原生模块兼容性").await.is_ok()
}

pub async fn install_or_repair_with_progress(root: &Path, home: &Path, expected: &str, release: Release, response:reqwest::Response, reporter: &InstallReporter, confirmed_from: Option<&str>, reinstall: bool,
    source: Option<(&tauri::AppHandle,&crate::distribution::Selection)>) -> Result<Installed, String> {
    fs::create_dir_all(root).map_err(crate::error)?;
    // A second desktop process must not race activation.
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("install.lock"))
        .map_err(crate::error)?;
    lock.try_lock()
        .map_err(|_| "另一个灵妙窗口正在安装 CloudCLI，请稍后重试")?;

    if release.version != expected {
        return Err("定向发行版本已变化，请重新检查后安装".into());
    }
    let active = installed(root)?;
    let changed = should_install(active.as_ref().map(|a|a.version.as_str()), &release.version, confirmed_from)?;
    if !changed && !reinstall {
        return active.ok_or_else(|| "本机版本已变化，请重新检查".into());
    }
    let mut archive = tempfile::Builder::new()
        .suffix(".tgz")
        .tempfile_in(root)
        .map_err(crate::error)?;
    reporter.phase("downloading");
    download(response,&release, archive.as_file_mut(), reporter).await?;
    let managed=source.is_some() && cfg!(any(windows,target_os="macos"));
    let (node, node_version, npm_version) = ensure_runtime(home,Some(reporter)).await?;
    let identity=node_identity(&node).await;
    if managed && !identity.as_deref().is_some_and(|id|compatible_target(id,native_arch())) {
        return Err("无法确认安装用 Node.js 的平台和 ABI".into());
    }
    let runtime = identity.as_ref().map(|abi|format!("{node_version}-{abi}"));
    if managed {
        let platform=identity.as_deref().and_then(platform::target);
        if let Some(p)=reporter.0.lock().unwrap_or_else(|e|e.into_inner()).as_mut() { p.platform=platform; }
        reporter.seed_event("runtimeSelected");
    }
    let mut may_restore = changed && !reinstall;
    let mut reused = false;
    let mut reuse_key = None;
    let mut isolated_retry = false;
    let mut memory_retry = false;
    reporter.phase("dependencies");
    let started = Instant::now();
    let mut refresh = false;
    let stage = loop {
        let mut npm = install_npm_command(&node, home, memory_retry || isolated_retry)?;
        let stage = tempfile::Builder::new().prefix("package-").tempdir_in(root).map_err(crate::error)?;
        if refresh {
            configure_registry_fetch(&mut npm);
        } else {
            configure_cached_fetch(&mut npm);
        }
        #[cfg(windows)]
        if let Some((git, _, _)) = verified_windows_git(home).await {
            npm.env("npm_config_git", git);
        }
        #[cfg(target_os="macos")]
        if let Some(git) = ["/opt/homebrew/bin/git","/usr/local/bin/git"].iter().find(|p| Path::new(p).is_file()) {
            if env::var_os("npm_config_git").is_none() { npm.env("npm_config_git", *git); }
        }
        // The release digest was verified before any extraction. Use a fresh
        // temporary directory and keep npm's legacy path for pre-lock releases.
        let unpack = tempfile::tempdir_in(root).map_err(crate::error)?;
        let mut tar = Command::new(native_tar()?);
        // System tar on Windows can lose Unicode characters in argv. Use
        // relative ASCII names in the private root, passed as a native cwd.
        tar.current_dir(root).arg("-xzf").arg(archive.path().file_name().ok_or("临时安装包无效")?)
            .arg("-C").arg(unpack.path().file_name().ok_or("临时目录无效")?);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            tar.creation_flags(0x08000000);
        }
        run(tar, Duration::from_secs(60), "解压已校验的 CloudCLI 安装包").await?;
        let extracted = unpack.path().join("package");
        let locked = extracted.join("npm-shrinkwrap.json").is_file();
        let native;
        let package = package_dir(stage.path());
        let mut original = None;
        let mut saved_lock = None;
        let mut incremental = false;
        if locked {
            fs::create_dir_all(package.parent().ok_or("安装路径无效")?).map_err(crate::error)?;
            fs::rename(extracted, &package).map_err(crate::error)?;
            let entry = verify_package(stage.path(), &release.version)?;
            reuse_key = runtime.as_ref().and_then(|v|crate::dependency_cache::key(&package,v,&npm_version));
            if may_restore {
                may_restore = false;
                if let (Some(previous),Some(key)) = (&active,&reuse_key) {
                    let old = package_dir(&root.join(&previous.directory));
                    let dir = previous.directory.clone();
                    let (base,dst,key) = (root.to_owned(),package.clone(),key.clone());
                    reporter.seed_event("checkingLocalTree");
                    let legacy=!package.join("scripts/release/platform-index.json").try_exists().map_err(crate::error)?;
                    let staged=tokio::task::spawn_blocking(move ||
                        crate::dependency_cache::stage_existing(&base,&old,&dir,&dst,&key,legacy)).await.ok().flatten();
                    let inspect=staged==Some(crate::dependency_cache::Reuse::Inspect);
                    if inspect { reporter.seed_event("inspectLegacy"); }
                    if staged==Some(crate::dependency_cache::Reuse::Exact)
                        || (inspect && legacy && verify_existing_modules(&node,&package).await) {
                        let probe = tempfile::tempdir_in(root).map_err(crate::error)?;
                        if validate_candidate(&node,probe.path(),&entry,&release.version).await.is_ok() {
                            reporter.seed_event("localTreeReady");
                            reused = true;
                            break stage;
                        }
                        reporter.seed_event("localTreeFallback");
                        continue;
                    }
                    if inspect {
                        incremental=true;
                        reporter.seed_event("incrementalInstall");
                        let _=fs::remove_file(package.join("node_modules/.package-lock.json"));
                    } else { reporter.seed_event("localTreeFallback"); }
                }
            }
            if let Some(src)=source {
                if platform::install(src,root,&package,&release,identity.as_deref().unwrap_or(""),
                    &node,home,reporter,started).await? { break stage; }
            }
            // Never contact a prebuild source on a fully reusable upgrade.
            native = prebuild::Prebuild::prepare(root, &node, home, &package, true, reporter).await?;
            reporter.phase("dependencies");
            if native.is_some() { npm.arg("--ignore-scripts"); }
            let manifest = package.join("package.json");
            let bytes = fs::read(&manifest).map_err(crate::error)?;
            let mut meta: Value = serde_json::from_slice(&bytes).map_err(crate::error)?;
            // Root npm ci would otherwise run the repository-only Husky setup.
            if let Some(obj) = meta.as_object_mut() { obj.remove("devDependencies"); }
            if let Some(scripts) = meta.get_mut("scripts").and_then(Value::as_object_mut) {
                scripts.remove("prepare");
            }
            fs::write(&manifest, serde_json::to_vec(&meta).map_err(crate::error)?).map_err(crate::error)?;
            original = Some((manifest, bytes));
            if package.join("scripts/release/npm-seed.json").is_file() {
                reporter.download(0, None);
                reporter.seed_event("seedChecking");
                match seed_dependencies(&package,root,reporter).await {
                    Ok(Some(bytes)) => { saved_lock=Some(bytes); reporter.seed_event("seedVerified"); },
                    _ => { reporter.seed_event("seedFallback"); }
                }
            }
            let lock_path=package.join("npm-shrinkwrap.json");
            let candidate=fs::read(&lock_path).map_err(crate::error)?;
            let mut graph:Value=serde_json::from_slice(&candidate).map_err(crate::error)?;
            let restored = platform_lock::restore(saved_lock.as_deref().unwrap_or(&candidate), &mut graph)?;
            let pinned = pin_scan_tags(&mut graph);
            if restored || pinned {
                if saved_lock.is_none() {saved_lock=Some(candidate);}
                fs::write(&lock_path,serde_json::to_vec(&graph).map_err(crate::error)?).map_err(crate::error)?;
                if restored { reporter.native_event("platformLockRestored"); }
                if pinned { reporter.native_event("lockedTags"); }
            }
            if incremental {
                npm.args(["install","--no-save","--omit=dev","--global=false"]).current_dir(&package);
            } else {
                npm.args(["ci", "--omit=dev", "--global=false","--prefix"]).arg(&package).current_dir(&package);
            }
        } else {
            native = prebuild::Prebuild::prepare(root, &node, home, &extracted, false, reporter).await?;
            reporter.phase("dependencies");
            if native.is_some() { npm.arg("--ignore-scripts"); }
            npm.args(["install", "--global", "--prefix"]).arg(stage.path())
                .arg(archive.path()).current_dir(stage.path());
        }
        // Preserve verified cache on OOM. Only unknown aborts isolate the cache.
        if cfg!(windows) && !isolated_retry {
            npm.arg(if memory_retry { "--maxsockets=1" } else { "--maxsockets=4" });
        }
        let scratch = if isolated_retry { Some(tempfile::tempdir_in(root).map_err(crate::error)?) } else { None };
        if let Some(tmp) = &scratch {
            npm.arg("--cache").arg(tmp.path()).args(["--maxsockets=2","--update-notifier=false"]);
            npm.env("UV_THREADPOOL_SIZE","2");
        } else if let Some(cache) = crate::dependency_cache::local_cache(root) {
            npm.arg("--cache").arg(cache);
        }
        npm.args(["--no-audit", "--no-fund", "--loglevel=info", "--foreground-scripts", "--timing"]);
        let remaining = DEPENDENCY_MAX.saturating_sub(started.elapsed());
        if remaining.is_zero() { return Err("npm 安装超时，已保留下载缓存，请重试。".into()); }
        reporter.npm_attempt(refresh);
        if incremental {
            reporter.locked_install();
            reporter.seed_event("incrementalInstall");
        } else if locked { reporter.locked_install(); }
        else if let Some(p) = reporter.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            p.install_mode = Some("legacyInstall");
            InstallReporter::append(p, "legacyInstall");
        }
        match run_install(npm, remaining, reporter, "安装 CloudCLI npm 依赖").await {
            Ok(()) => {
                if let Some(native) = native {
                    native.finish(&node, home, &package, reporter, started).await?;
                }
                if let Some(bytes) = saved_lock {
                    fs::write(package.join("npm-shrinkwrap.json"),bytes).map_err(crate::error)?;
                }
                let seed_dir=package.join(".verified-seed");
                if seed_dir.exists() { fs::remove_dir_all(seed_dir).map_err(crate::error)?; }
                if let Some((manifest, bytes)) = original { fs::write(manifest, bytes).map_err(crate::error)?; }
                if incremental {
                    let probe=tempfile::tempdir_in(root).map_err(crate::error)?;
                    let entry=verify_package(stage.path(),&release.version)?;
                    if !verify_existing_modules(&node,&package).await ||
                        validate_candidate(&node,probe.path(),&entry,&release.version).await.is_err() {
                        reporter.seed_event("localTreeFallback");
                        continue;
                    }
                    reused=true;
                    reporter.seed_event("incrementalReady");
                }
                break stage;
            },
            Err(error) => {
                if cfg!(windows) && locked && !isolated_retry && !memory_retry
                    && reporter.snapshot().is_some_and(|p|p.npm_failure==Some("NODE_OOM"))
                    && started.elapsed() < DEPENDENCY_MAX.saturating_sub(Duration::from_secs(60)) {
                    memory_retry = true;
                    reporter.seed_event("npmMemoryRetry");
                    continue;
                }
                if incremental && !error.contains("超时") && started.elapsed()<DEPENDENCY_MAX.saturating_sub(Duration::from_secs(60)) {
                    reporter.seed_event("localTreeFallback");
                    continue;
                }
                let code = reporter.snapshot().and_then(|p|p.npm_error_code);
                if cfg!(windows) && locked && !isolated_retry && !memory_retry && code.is_none()
                    && reporter.snapshot().is_some_and(|p|p.npm_failure==Some("NPM_EXIT_134"))
                    && started.elapsed() < DEPENDENCY_MAX.saturating_sub(Duration::from_secs(60)) {
                    isolated_retry = true;
                    reporter.seed_event("npmIsolatedRetry");
                    continue;
                }
                if locked || refresh || code != Some("ETARGET") || started.elapsed() >= DEPENDENCY_MAX.saturating_sub(Duration::from_secs(30)) {
                    if code.is_some() { crate::diagnostics::npm_failure(code); }
                    return Err(error);
                }
                refresh = true;
            }
        }
    };
    reporter.phase("verifying");
    let entry = verify_package(stage.path(), &release.version)?;
    let probe_home = tempfile::tempdir_in(root).map_err(crate::error)?;
    if !reused { validate_candidate(&node, probe_home.path(), &entry, &release.version).await?; }
    if managed {
        fs::write(stage.path().join("node-identity"),identity.as_deref().ok_or("无法保存 Node.js 平台")?).map_err(crate::error)?;
    }
    let active = Installed {
        version: release.version,
        directory: stage
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    };
    if let Some(key) = reuse_key {
        let (base,dir,package) = (root.to_owned(),active.directory.clone(),package_dir(stage.path()));
        reporter.phase("indexingDependencies");
        let _ = tokio::task::spawn_blocking(move || crate::dependency_cache::remember(&base,&package,&dir,&key)).await;
    }
    reporter.phase("activating");
    let mut record = tempfile::NamedTempFile::new_in(root).map_err(crate::error)?;
    serde_json::to_writer(&mut record, &active).map_err(crate::error)?;
    record.as_file().sync_all().map_err(crate::error)?;
    // Keep the verified directory before publishing the pointer. An interrupted
    // activation can only leave an unused directory, never a broken active path.
    let directory = stage.keep();
    if let Err(e) = record.persist(root.join("active.json")) {
        let _ = fs::remove_dir_all(directory);
        return Err(format!("保存 CloudCLI 版本失败：{e}"));
    }
    Ok(active)
}

#[test]
fn explicit_preview_return_never_weakens_same_channel_checks() {
    let rc = Some("1.37.12.6-rc.2");
    let stable = "1.37.12.5";
    assert!(should_install(rc, stable, None).is_err());
    assert!(should_install(rc, stable, rc).unwrap());
    assert!(should_install(None, stable, rc).is_err());
    assert!(should_install(rc, stable, Some("1.37.12.6-rc.1")).is_err());
    assert!(should_install(rc, "1.37.12.6-beta.2", rc).is_err());
    assert!(should_install(Some(stable), "1.37.12.4", Some(stable)).is_err());
    assert!(should_install(rc, "1.37.12.6", None).unwrap());
    assert!(!should_install(Some(stable),stable,None).unwrap());
}

#[cfg(test)]
async fn install(root: &Path, home: &Path, expected: &str) -> Result<Installed, String> {
    let reporter = InstallReporter::default();
    reporter.begin("test".into(), expected.into());
    let release=latest().await?;
    if release.version!=expected { return Err("版本变更".into()) }
    let response=request(release.url(),Duration::from_secs(120)).await?;
    install_with_progress(root, home, expected, release,response,&reporter,None).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn memory_markers_are_numeric_and_oom_survives_followup_output() {
        assert_eq!(super::memory_sample(b"LM_NPM_MEMORY 4 3 64 2048 120\r\n"), Some([4,3,64,2048,120]));
        assert!(super::memory_sample(b"LM_NPM_MEMORY 4 5 64 2048 120").is_none());
        assert!(super::memory_sample(b"LM_NPM_MEMORY 1 1 64 2048 120 extra").is_none());
        let r = super::InstallReporter::default();
        r.begin("a".into(),"1".into());
        r.observe(b"FATAL ERROR: JavaScript heap out of memory");
        r.observe(b"fatal error: exit");
        assert_eq!(r.snapshot().unwrap().npm_failure,Some("NODE_OOM"));
        r.npm_attempt(false);
        assert!(r.snapshot().unwrap().npm_failure.is_none());
    }

    #[test]
    fn npm_failure_preserves_the_actual_error_category() {
        for (code, expected) in [
            (None, "NPM_DEPENDENCY"),
            (Some("ERESOLVE"), "ERESOLVE"),
            (Some("ENOSPC"), "ENOSPC"),
            (Some("EACCES"), "EACCES"),
            (Some("E403"), "E403"),
        ] {
            let message = super::npm_install_failure("exit code: 1", code);
            assert_eq!(crate::diagnostics::classify(&message), expected);
        }
    }

    #[test]
    fn npm_cached_retry_does_not_retain_errors_or_urls() {
        let mut cmd = super::Command::new("npm");
        super::configure_cached_fetch(&mut cmd);
        let args: Vec<_> = cmd.get_args().map(|s|s.to_str().unwrap()).collect();
        assert!(args.contains(&"--prefer-offline") && args.contains(&"--offline=false"));
        assert!(!args.iter().any(|s|s.contains("registry")));
        let r = super::InstallReporter::default();
        r.begin("a".into(),"1".into());
        r.npm_attempt(false);
        r.observe_npm_error(b"npm error code ETARGET");
        assert_eq!(r.snapshot().unwrap().npm_error_code,Some("ETARGET"));
        r.npm_attempt(true);
        assert_eq!(r.snapshot().unwrap().npm_error_code,None);
        assert_eq!(super::classify_install_output(b"npm http fetch GET https://secret attempt 1 failed"), "networkRetry");
        assert_eq!(super::classify_install_output(b"npm http fetch GET 200 https://secret (cache hit)"), "cacheHit");
    }

    #[test]
    fn registry_fetch_revalidates_metadata_with_bounded_retries() {
        let mut npm = super::Command::new("npm");
        super::configure_registry_fetch(&mut npm);
        let args: Vec<_> = npm.get_args().map(|s| s.to_str().unwrap()).collect();
        assert!(args.contains(&"--prefer-online"));
        assert!(args.contains(&"--prefer-offline=false"));
        assert!(args.contains(&"--offline=false"));
        assert!(!args.contains(&"--prefer-offline"));
        assert!(!args.contains(&"--offline"));
        assert!(args.contains(&"--fetch-timeout=60000"));
        assert!(args.contains(&"--fetch-retries=2"));
        assert!(!args.iter().any(|a| a.starts_with("--registry")));
        assert_eq!(npm.get_envs().count(), 0);
    }

    #[test]
    fn progress_extends_idle_window_but_never_total_budget() {
        use std::time::Duration;
        // At 600s with a successful response at 444s, 444s of idle allowance remain.
        let secs = Duration::from_secs;
        assert_eq!(super::dependency_budget(secs(1200), secs(156)), secs(444));
        assert_eq!(super::dependency_budget(secs(1200), secs(600)), secs(0));
        assert_eq!(super::dependency_budget(secs(3), secs(0)), secs(3));
        assert_eq!(super::dependency_budget(secs(0), secs(0)), secs(0));
        assert!(super::npm_completed_work(b"npm http fetch GET 200 https://example.test/ 1ms"));
        assert!(!super::npm_completed_work(b"npm http cache pkg 0ms (cache hit)"));
        assert!(!super::npm_completed_work(b"npm http fetch GET 503 https://example.test/ 1ms"));
        assert!(!super::npm_completed_work(b"npm http fetch GET https://example.test/ attempt 1 failed"));
        let r = super::InstallReporter::default();
        r.begin("test".into(), "1".into());
        r.npm_attempt(false);
        let before = r.snapshot().unwrap().progress_tick;
        r.observe(b"npm notice still waiting");
        r.sample_manifests(0, 10);
        assert_eq!(r.snapshot().unwrap().progress_tick, before);
    }

    #[test]
    fn dependency_progress_tracks_only_real_manifests() {
        let lock = serde_json::json!({"packages": {
            "": {}, "node_modules/@scope/one": {}, "node_modules/two": {"optional":true},
            "node_modules/dev": {"dev":true}, "node_modules/other": {"os":["other-os"]},
            "node_modules/link": {"link":true}, "node_modules/../escape": {}
        }});
        let paths = super::dependency_paths(&lock);
        assert_eq!(paths.len(), 2);
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("node_modules/@scope/one");
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(super::count_manifests(root.path(), &paths), 0);
        std::fs::write(dir.join("package.json"), b"{}").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&dir, root.path().join("node_modules/two")).unwrap();
        assert_eq!(super::count_manifests(root.path(), &paths), 1);
        let reporter = super::InstallReporter::default();
        reporter.begin("op".into(), "1".into());
        reporter.phase("dependencies");
        reporter.sample_manifests(1, 2);
        let p = reporter.snapshot().unwrap();
        assert_eq!((p.manifests_found, p.dependency_total, p.npm_output_at), (1, 2, 0));
        reporter.sample_manifests(1, 2);
        assert_eq!(reporter.snapshot().unwrap().updated_at, p.updated_at);
        reporter.begin("next".into(), "2".into());
        assert_eq!(reporter.snapshot().unwrap().manifests_found, 0);
    }

    #[test]
    fn npm_lines_are_bounded_split_safe_and_redacted() {
        let reporter = super::InstallReporter::default();
        reporter.begin("op".into(), "1".into());
        let mut lines = super::NpmLines::default();
        lines.feed(&reporter, b"npm http fet");
        lines.feed(&reporter, b"ch GET 200 https://registry.npmjs.org/sharp?secret 100ms (cache miss)\r\nnpm http cache https://private/secret 0ms (cache hit)\nnpm http fetch GET https://private attempt 1 failed\n");
        lines.feed(&reporter, &[b'a'; 9000]);
        lines.feed(&reporter, b"\nnpm info run private@1 postinstall\n");
        let p = reporter.snapshot().unwrap();
        assert_eq!((p.npm_fetches, p.npm_hits, p.npm_failures), (1,0,1));
        assert!(p.activity.iter().any(|e| e.package == Some("sharp")));
        let json = serde_json::to_string(&p).unwrap();
        assert!(!json.contains("secret") && !json.contains("private"));
    }

    #[test]
    fn progress_is_bounded_and_never_contains_subprocess_text() {
        let reporter = super::InstallReporter::default();
        reporter.begin("op1".into(), "1.37.12.1".into());
        reporter.phase("downloading");
        reporter.download(8, Some(10));
        assert_eq!(reporter.snapshot().unwrap().total_bytes, Some(10));
        reporter.download(11, Some(10));
        assert_eq!(reporter.snapshot().unwrap().total_bytes, None);
        reporter.phase("dependencies");
        for _ in 0..100 {
            reporter.observe(b"npm http fetch https://private:secret@registry/");
            reporter.observe(b"npm info run private-script with secret token");
        }
        reporter.observe_npm_error(b"npm error code ETARGET\nnpm error https://private:secret@registry/");
        reporter.observe_npm_error(b"npm error code secret-token");
        reporter.phase("failed");
        let p = reporter.snapshot().unwrap();
        assert_eq!(p.npm_error_code, Some("ETARGET"));
        assert!(!p.running);
        assert_eq!(p.phase, "failed");
        assert!(p.activity.len() <= 40);
        assert!(!serde_json::to_string(&p).unwrap().contains("secret"));
    }

    #[test]
    fn npm_error_code_is_allowlisted_and_etarget_has_actionable_message() {
        assert_eq!(super::npm_error_code(b"npm ERR! code ETARGET\r\n"), Some("ETARGET"));
        assert_eq!(super::npm_error_code(b"npm error code E403\n"), Some("E403"));
        assert_eq!(super::npm_error_code(b"npm error code private-secret\n"), None);
        assert_eq!(super::npm_error_code(b"npm error code ETARGET secret\n"), None);
        let message = super::npm_install_failure("exit code: 1", Some("ETARGET"));
        assert!(message.contains("ETARGET"));
        assert!(message.contains("依赖版本"));
    }

    use super::*;
    use serde_json::json;

    #[cfg(unix)]
    #[test]
    fn distinguishes_missing_old_and_ready_node_installations() {
        use std::os::unix::fs::PermissionsExt;

        fn fixture(root: &Path, name: &str, result: &str) -> PathBuf {
            let path = root.join(name);
            fs::write(&path, format!("#!/bin/sh\n{result}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        }

        tauri::async_runtime::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            let missing = detected_node_from(vec![]).await.unwrap_err();
            assert!(missing.problem.unwrap().contains("未检测到 Node.js"));

            let old = fixture(root, "old-node", "echo v20.19.0");
            let outdated = detected_node_from(vec![old.clone()]).await.unwrap_err();
            assert_eq!(outdated.node_version.as_deref(), Some("v20.19.0"));

            let current = fixture(root, "node", "echo v22.12.0");
            fixture(root, "npm", "exit 1");
            let broken_npm = installation_runtime_from(root, vec![old.clone(), current.clone()])
                .await
                .unwrap_err();
            assert!(broken_npm
                .problem
                .unwrap()
                .contains("检测到 npm，但无法运行"));

            // A compatible but broken external npm must not mask another
            // healthy Node/npm installation (including a managed runtime).
            let healthy = root.join("healthy");
            fs::create_dir_all(&healthy).unwrap();
            let alternative = fixture(&healthy, "node", "echo v22.24.0");
            fixture(&healthy, "npm", "echo 10.9.0");
            let (node, _, _) = installation_runtime_from(root, vec![current.clone(), alternative.clone()]).await.unwrap();
            assert_eq!(node, alternative);

            fixture(root, "npm", "echo 10.9.0");
            let (node, version, npm_version) = installation_runtime_from(root, vec![old, current.clone()])
                .await
                .unwrap();
            assert_eq!(node, current);
            assert_eq!(version, "v22.12.0");
            assert_eq!(npm_version, "10.9.0");

            // Both Node installations have working npm. PATH puts Rosetta first.
            let os=if cfg!(target_os="macos") {"darwin"} else {"linux"};
            let intel=fixture(root,"node",&format!(r#"if [ "$1" = "-p" ]; then echo {os}-x64-127; else echo v22.24.0; fi"#));
            let arm=fixture(&healthy,"node",&format!(r#"if [ "$1" = "-p" ]; then echo {os}-arm64-137; else echo v24.0.0; fi"#));
            let both=vec![intel.clone(),arm.clone()];
            let chosen=matching_runtime_from(root,both.clone(),"aarch64",None).await.unwrap();
            assert_eq!(chosen.0,arm);
            assert_eq!(chosen.1,"v24.0.0");
            assert!(matching_runtime_from(root,vec![intel.clone()],"aarch64",None).await.is_none());
            let pinned=format!("{os}-arm64-137");
            assert_eq!(matching_runtime_from(root,both,"aarch64",Some(&pinned)).await.unwrap().0,arm);
            assert!(intel.is_file());
        });
    }

    #[test]
    fn selects_only_stable_pinned_oss_package() {
        let legacy = json!({"name": PACKAGE, "latest":"1.37.8.10",
            "versions":[{"version":"1.37.8.10","sha256":"a".repeat(64)}],
            "latestUrl":"https://registry.npmjs.org/example"});
        let mut invalid=legacy.clone();
        invalid["versions"]=json!([]);
        assert!(select(&invalid).is_err());
        invalid["versions"]=json!([legacy["versions"][0],legacy["versions"][0]]);
        assert!(select(&invalid).is_err());
        invalid=legacy.clone();
        invalid["sha256"]=json!("b".repeat(64));
        assert!(select(&invalid).is_err());
        let release = select(&legacy).unwrap();
        assert_eq!(
            release.url(),
            format!("{OSS}/cloudcli-ai-cloudcli-1.37.8.10.tgz")
        );
        assert!(version_parts(&release.version) > version_parts("1.37.8.2"));
        for version in ["../1.2.3", "1.2.3-beta", "1.2.3.4.5", "+1.2.3"] {
            assert!(select(&json!({"name":PACKAGE,"latest":version})).is_err());
        }

        let candidate = json!({"component":"cloudcli-package","version":"1.37.9.1",
            "artifact":{"url":"https://example.com/other.tgz","sha256":"a".repeat(64)}});
        let index = json!({"schemaVersion":2,"product":PACKAGE,"channels":{
            "stable":{"latest":candidate},"preview":{"latest":{"version":"9.9.9"}}
        }});
        assert_eq!(select(&index).unwrap().sha256, "a".repeat(64));
        let mut index = index;
        index["channels"]["stable"]["latest"]["channel"] = json!("preview");
        assert!(select(&index).is_err());
    }

    // Exercise the normal installer without sharing a private build, a signing
    // key or a tenant profile with public CI. This fixture has no dependencies.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn local_package(version: &str, guarded: bool, seed: Option<&Path>) -> Vec<u8> {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = tmp.path().join("package");
        fs::create_dir_all(pkg.join(ENTRY).parent().unwrap()).unwrap();
        fs::create_dir_all(pkg.join("dist")).unwrap();
        fs::write(pkg.join("dist/index.html"), "fixture").unwrap();
        fs::write(pkg.join("dist-server/server/index.js"), "").unwrap();
        let manifest = json!({
            "name": PACKAGE, "version": version, "bin": {"cloudcli": ENTRY}
        });
        fs::write(pkg.join("package.json"), manifest.to_string()).unwrap();
        if let Some(root) = seed {
            use base64::Engine;
            let dep = tmp.path().join("dep");
            fs::create_dir_all(dep.join("package")).unwrap();
            fs::write(dep.join("package/package.json"),br#"{"name":"fixture-dep","version":"1.0.0"}"#).unwrap();
            assert!(Command::new("tar").current_dir(&dep)
                .args(["-czf","dep.tgz","package"]).status().unwrap().success());
            let blob = fs::read(dep.join("dep.tgz")).unwrap();
            let sri = format!("sha512-{}",base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(&blob)));
            let mut archive = vec![0u8;512];
            archive[124..135].copy_from_slice(format!("{:011o}",blob.len()).as_bytes());
            archive[156]=b'0';
            archive.extend_from_slice(&blob);
            archive.resize(archive.len().div_ceil(512)*512+1024,0);
            let sha = Sha256::digest(&archive).iter().map(|b|format!("{b:02x}")).collect::<String>();
            fs::create_dir_all(root.join("npm-seeds")).unwrap();
            fs::write(root.join(format!("npm-seeds/{sha}.tar")),archive).unwrap();
            fs::create_dir_all(pkg.join("scripts/release")).unwrap();
            fs::write(pkg.join("scripts/release/npm-seed.json"),json!({"schema":1,"count":1,"sha256":sha}).to_string()).unwrap();
            let mut meta = manifest.clone();
            meta["dependencies"]=json!({"fixture-dep":"1.0.0"});
            fs::write(pkg.join("package.json"),meta.to_string()).unwrap();
            fs::write(pkg.join("npm-shrinkwrap.json"),json!({"name":PACKAGE,"version":version,"lockfileVersion":3,
                "packages":{"":meta,"node_modules/fixture-dep":{"version":"1.0.0",
                "resolved":"https://invalid.invalid/fixture-dep.tgz","integrity":sri}}}).to_string()).unwrap();
        }
        let cli = r#"#!/usr/bin/env node
const {version} = require('../../../../package.json');
if (process.argv[2] === '--version') {
    console.log(version);
} else if (process.argv[2] === 'start') {
    require('node:http').createServer((req, res) => {
        if (req.url === '/health') {
            res.setHeader('content-type', 'application/json');
            res.end(JSON.stringify({version, status:'ok', runtime:'node', installMode:'test'}));
        } else {
            res.writeHead(GUARD_STATUS).end();
        }
    }).listen(Number(process.env.SERVER_PORT), '127.0.0.1');
}
"#;
        fs::write(pkg.join(ENTRY), cli.replace("GUARD_STATUS", if guarded { "401" } else { "200" })).unwrap();
        assert!(Command::new("tar")
            .current_dir(tmp.path())
            .args(["-czf", "fixture.tgz", "package"])
            .status().unwrap().success());
        fs::read(tmp.path().join("fixture.tgz")).unwrap()
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn locked_seed_install_upgrade_and_invalid_cache_fallback() {
        if env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            && env::var("LINGMIAO_TEST_NATIVE_INSTALL").as_deref() != Ok("1") { return; }
        tauri::async_runtime::block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            // Keep the same integrity across upgrades even if tar metadata changes.
            let bytes = local_package("1.37.12.10",true,Some(root));
            let work = tempfile::tempdir().unwrap();
            fs::write(work.path().join("input.tgz"),bytes).unwrap();
            assert!(Command::new("tar").current_dir(work.path()).args(["-xzf","input.tgz"]).status().unwrap().success());
            for (i,version) in ["1.37.12.10","1.37.12.11","1.37.12.12","1.37.12.13","1.37.12.14"].into_iter().enumerate() {
                for name in ["package/package.json","package/npm-shrinkwrap.json"] {
                    let path = work.path().join(name);
                    let data = fs::read_to_string(&path).unwrap().replace("1.37.12.10",version).replace("1.37.12.11",version).replace("1.37.12.12",version).replace("1.37.12.13",version);
                    fs::write(path,data).unwrap();
                }
                assert!(Command::new("tar").current_dir(work.path()).args(["-czf","out.tgz","package"]).status().unwrap().success());
                let data=fs::read(work.path().join("out.tgz")).unwrap();
                let release = Release {version:version.into(),sha256:Sha256::digest(&data).iter().map(|b|format!("{b:02x}")).collect::<String>()};
                let response=reqwest::Response::from(tauri::http::Response::new(data));
                let reporter=InstallReporter::default();
                reporter.begin("locked".into(),version.into());
                let item=install_with_progress(root,root,version,release,response,&reporter,None).await.unwrap();
                let p=reporter.snapshot().unwrap();
                if i==1 || i==3 { assert_eq!(p.seed_status,Some("localTreeReady")); assert!(p.install_mode.is_none()); }
                else if i==4 { assert_eq!(p.seed_status,Some("incrementalReady")); }
                else { assert_eq!(p.install_mode,Some("lockedInstall")); assert_eq!(p.seed_matches,1); }
                let dep=package_dir(&root.join(item.directory)).join("node_modules/fixture-dep/package.json");
                assert!(fs::read_to_string(&dep).unwrap().contains("fixture-dep"));
                if i==1 { fs::write(&dep,"corrupt").unwrap(); }
                if i==2 || i==3 { fs::remove_file(root.join("npm-seeds/installed-tree-v1.json")).unwrap(); }
                if i==3 { fs::remove_dir_all(dep.parent().unwrap()).unwrap(); }
            }
            let reporter=InstallReporter::default();
            reporter.begin("exit".into(),"1".into());
            let mut cmd=node_command(root).await.unwrap();
            cmd.args(["-e","process.exit(134)"]);
            let failure=run_install(cmd,Duration::from_secs(10),&reporter,"fixture").await.unwrap_err();
            assert_eq!(reporter.snapshot().unwrap().npm_exit_code,Some(134));
            assert_eq!(crate::diagnostics::classify(&failure),"NPM_EXIT_134");
        });
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn native_install_upgrade_and_failed_update_preserve_working_copy() {
        if env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            && env::var("LINGMIAO_TEST_NATIVE_INSTALL").as_deref() != Ok("1")
        {
            return;
        }
        async fn attempt(root: &Path, version: &str, guarded: bool, corrupt: bool) -> Result<Installed, String> {
            let mut bytes = local_package(version, guarded, None);
            let sha256 = Sha256::digest(&bytes).iter()
                .map(|b| format!("{b:02x}")).collect::<String>();
            if corrupt {
                bytes[0] ^= 1;
            }
            let response = reqwest::Response::from(tauri::http::Response::new(bytes));
            let reporter = InstallReporter::default();
            reporter.begin("fixture".into(), version.into());
            let item = Release { version: version.into(), sha256 };
            install_with_progress(root, root, version, item, response, &reporter, None).await
        }

        tauri::async_runtime::block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let first = attempt(root, "1.37.12.6-rc.1", true, false).await.unwrap();
            let next = "1.37.12.6-rc.2";
            let prior = fs::read(root.join("active.json")).unwrap();
            let error = attempt(root, next, true, true).await.err().unwrap();
            assert!(error.contains("完整性"), "{error}");
            assert_eq!(fs::read(root.join("active.json")).unwrap(), prior);
            let error = attempt(root, next, false, false).await.err().unwrap();
            assert!(error.contains("认证检查"), "{error}");
            assert_eq!(fs::read(root.join("active.json")).unwrap(), prior);
            let updated = attempt(root, next, true, false).await.unwrap();
            assert_ne!(first.directory, updated.directory);
            assert_eq!(installed(root).unwrap().unwrap().version, next);
            // No delivery session or network access is needed to run either copy.
            for copy in [first, updated] {
                let mut node = node_command(root).await.unwrap();
                node.arg(copy.entry(root).unwrap()).arg("--version");
                assert_eq!(run(node, Duration::from_secs(10), "fixture").await.unwrap(), copy.version);
            }
        });
    }

    #[test]
    #[ignore = "downloads the current OSS release and installs its dependencies in a temporary directory"]
    fn oss_install_smoke() {
        tauri::async_runtime::block_on(async {
            let root = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            let version = latest().await.unwrap().version;
            let active = install(root.path(), home.path(), &version).await.unwrap();
            assert_eq!(active.version, version);
            assert!(active.entry(root.path()).unwrap().is_file());
            assert!(install(root.path(), home.path(), "0.0.0").await.is_err());
            let after = installed(root.path()).unwrap().unwrap();
            assert_eq!(after.directory, active.directory);
            assert!(home.path().read_dir().unwrap().next().is_none());
        });
    }

    #[test]
    fn rejects_invalid_activation_paths() {
        let root = tempfile::tempdir().unwrap();
        assert!(installed(root.path()).unwrap().is_none());
        let record = Installed {
            version: "1.37.8.10".into(),
            directory: "package-../escape".into(),
        };
        fs::write(
            root.path().join("active.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        assert!(installed(root.path()).is_err());
    }
}
