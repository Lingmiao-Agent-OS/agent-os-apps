//! Local installation diagnostics. Deliberately never persist free-form output,
//! URLs, command arguments, credentials, configuration or environment values.
//! Untrusted process/HTTP errors are reduced to allowlisted diagnostic codes.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    future::Future,
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{Arc, Mutex, atomic::{AtomicU64, Ordering}},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub mod runtime;

// Seven rolling days can span eight UTC journal files.
const DAYS: u64 = 8;
const DAY_MS: u64 = 86_400_000;
const DAY_LIMIT: u64 = 2 * 1024 * 1024;
const VIEW_LIMIT: usize = 1500;
static NEXT: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}
fn operation_id() -> String {
    format!("{}-{}-{}", now(), std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}
pub fn component(value: &str) -> Result<&'static str, String> {
    match value {
        "frontend" => Ok("frontend"), "network" => Ok("network"), "service" => Ok("service"),
        "auth" => Ok("auth"), "node" => Ok("node"), "git" => Ok("git"),
        "cloudcli" => Ok("cloudcli"), "claude" => Ok("claude"), "codex" => Ok("codex"),
        "harness" => Ok("harness"), "onboarding" => Ok("onboarding"),
        _ => Err("未知诊断组件".into()),
    }
}
fn action(value: &str) -> Result<&'static str, String> {
    match value {
        "check" => Ok("check"), "repair" => Ok("repair"), "install" => Ok("install"),
        "prepare" => Ok("prepare"), "handoff" => Ok("handoff"),
        _ => Err("未知诊断操作".into()),
    }
}
fn status(value: &str) -> Result<&'static str, String> {
    match value {
        "ok" => Ok("ok"), "error" => Ok("error"), "missing" => Ok("missing"),
        "stopped" => Ok("stopped"), "manual" => Ok("manual"),
        _ => Err("未知诊断结果".into()),
    }
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    at: u64,
    operation_id: String,
    component: String,
    action: String,
    step: String,
    detail: String,
    os: String,
    arch: String,
    app_version: String,
}

#[derive(Clone)]
pub struct Trace {
    root: PathBuf,
    id: String,
    component: &'static str,
    action: &'static str,
    observed: Arc<Mutex<HashSet<String>>>,
    npm_failure: Arc<Mutex<Option<&'static str>>>,
}
tokio::task_local! { static TRACE: Trace; }

impl Trace {
    fn new(root: PathBuf, component: &'static str, action: &'static str) -> Self {
        Self { root, id: operation_id(), component, action, observed: Default::default(), npm_failure: Default::default() }
    }
    fn write(&self, step: &str, detail: &str) -> io::Result<()> {
        append(&self.root, &Event {
            at: now(), operation_id: self.id.clone(), component: self.component.into(),
            action: self.action.into(), step: step.into(), detail: detail.into(),
            os: std::env::consts::OS.into(), arch: std::env::consts::ARCH.into(),
            app_version: env!("CARGO_PKG_VERSION").into(),
        })
    }
    // Child process output may be very noisy. Record each distinct safe code
    // at most once per operation and stream, never the actual output bytes.
    pub fn output(&self, stream: &'static str, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes);
        for line in text.lines() {
            // npm cache hits and timing records contain package names and
            // durations, not authorization/proxy or native build errors.
            let event = line.trim_start();
            if event.starts_with("npm timing ") || event.starts_with("npm info ")
                || event.starts_with("npm http cache ") || event.starts_with("npm http fetch GET 200 ") {
                continue;
            }
            let code = classify(line);
            let key = format!("{stream}: {code}");
            if self.observed.lock().map(|mut set| set.insert(key.clone())).unwrap_or(false) {
                let _ = self.write("process-output", &key);
            }
        }
    }
}

pub fn current() -> Option<Trace> { TRACE.try_with(Clone::clone).ok() }
pub fn note(step: &'static str, detail: impl AsRef<str>) {
    if let Some(trace) = current() { let _ = trace.write(step, detail.as_ref()); }
}

// 只记录终止安装的 npm 退出原因。清理警告和提示文案不参与最终归因。
pub fn npm_failure(code: Option<&str>) {
    if let Some(trace) = current().filter(|t| t.component == "cloudcli") {
        let cause = match code {
            Some("E401" | "E403") => "AUTHORIZATION",
            Some("E404" | "ETARGET") => "NPM_REGISTRY",
            Some("EINTEGRITY") => "INTEGRITY",
            Some(other) => match classify(other) {
                "unspecified" => "NPM_DEPENDENCY",
                category => category,
            },
            None => "NPM_DEPENDENCY",
        };
        *trace.npm_failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(cause);
    }
}

pub async fn operation<T>(
    root: Option<PathBuf>, component: &'static str, action: &'static str,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let Some(root) = root else { return work.await; };
    let trace = Trace::new(root, component, action);
    let _ = trace.write("begin", "started");
    let started = Instant::now();
    let result = TRACE.scope(trace.clone(), work).await;
    let outcome = match &result {
        Ok(_) => "completed",
        Err(e) => trace.npm_failure.lock().unwrap_or_else(|p| p.into_inner())
            .unwrap_or_else(|| classify(e)),
    };
    let _ = trace.write("finish", &format!("{}; outcome={outcome}; elapsedMs={}",
        if result.is_ok() {"ok"} else {"error"}, started.elapsed().as_millis()));
    result
}

pub fn mark(root: &Path, name: &str, verb: &str, result: &str) -> Result<(), String> {
    let trace = Trace::new(root.to_owned(), component(name)?, action(verb)?);
    trace.write("environment-result", status(result)?).map_err(storage_error)
}

// Error categorization is intentionally an allowlist, not a blacklist-based
// redactor: tokens and secrets can have arbitrary formats. Only constants
// are returned, even when an error includes a malicious URL or secret.
pub fn classify(text: &str) -> &'static str {
    if text.starts_with("npm 安装失败（") {
        for tag in ["NODE_OOM","NODE_ASSERT","NODE_FATAL","NPM_EXIT_134","ETARGET","EUSAGE","EBUSY","ENAMETOOLONG","EPERM","EACCES","ENOSPC","EINTEGRITY","ERESOLVE","ENOENT","E401","E403","E404","ENOTFOUND","EAI_AGAIN","ECONNRESET","ETIMEDOUT","ECONNREFUSED"] {
            if text.contains(&format!("，{tag}）")) { return tag; }
        }
        return "NPM_DEPENDENCY";
    }
    if text.starts_with("[DELIVERY_SERVICE] ") { return "SERVICE_UNAVAILABLE"; }
    if text.starts_with("[DELIVERY_AUTH] ") { return "AUTHORIZATION"; }
    let low = text.to_ascii_lowercase();
    for (code, needles) in [
        ("DNS", &["enotfound", "eai_again", "dns error", "dns lookup", "name resolution", "failed to lookup address", "no such host", "域名解析失败"][..]),
        ("TLS_CERTIFICATE", &["certificate", "cert_has_expired", "self_signed_cert", "unable_to_verify_leaf_signature", "unable to get local issuer", "unknownissuer", "unknown issuer", "证书"][..]),
        ("TLS", &["tls", "ssl", "eproto"][..]),
        ("PROXY", &["proxy", "tunnel", "代理"][..]),
        ("ETIMEDOUT", &["etimedout", "esockettimedout", "timed out", "timeout", "超时"][..]),
        ("ECONNREFUSED", &["econnrefused", "connection refused", "拒绝连接"][..]),
        ("ECONNRESET", &["econnreset", "connection reset", "socket hang up", "连接重置"][..]),
        ("ENETUNREACH", &["enetunreach", "network is unreachable", "network unreachable", "网络不可达"][..]),
        ("EACCES", &["eacces", "eperm", "permission denied", "access is denied", "os error 5", "权限不足", "没有权限", "无权限", "拒绝访问"][..]),
        ("ENOSPC", &["enospc", "no space left", "disk full", "磁盘空间"][..]),
        ("ENOENT", &["enoent", "no such file", "not found", "未检测到", "未发现", "未找到", "未安装"][..]),
        ("INTEGRITY", &["sha-256", "checksum", "校验失败", "完整性"][..]),
        ("AUTHORIZATION", &["unauthorized", "forbidden", "未获授权", "授权", "登录", "401", "403"][..]),
        ("PYTHON_MISSING", &["could not find any python", "python is not set", "no python installation"][..]),
        ("BUILD_TOOLS_MISSING", &["could not find any visual studio", "no visual studio installation", "msbuild not found"][..]),
        ("NPM_REGISTRY", &["npm error code e404", "npm err! code e404", "npm error code e401", "npm error code e403", "npm error code e503"][..]),
        ("MODULE_NOT_FOUND", &["module_not_found", "cannot find module"][..]),
        ("NATIVE_BUILD", &["node-gyp", "gyp err", "gyp info", "prebuild-install", "msbuild", "visual studio", "python executable"][..]),
        ("NPM_DEPENDENCY", &["eresolve", "err_pnpm", "etarget", "npm error", "npm err!", "npm install", "npm 安装"][..]),
        ("PORT_IN_USE", &["eaddrinuse", "address already in use", "端口已被占用"][..]),
        ("VERSION", &["version mismatch", "版本不", "版本无效", "版本验证失败"][..]),
        ("BUSY", &["正在安装", "正在准备", "正在执行其他操作"][..]),
        ("DOWNLOAD", &["下载", "download"][..]),
    ] {
        if needles.iter().any(|term| low.contains(*term)) { return code; }
    }
    if text.starts_with("[DELIVERY_NETWORK] ") { return "NETWORK"; }
    "unspecified"
}

pub fn network_context() {
    // Presence only: proxy values may embed credentials or private hosts.
    let any = |upper:&str, lower:&str| std::env::var_os(upper).is_some() || std::env::var_os(lower).is_some();
    note("network-context", format!("httpProxySet={}; httpsProxySet={}; allProxySet={}; noProxySet={}",
        any("HTTP_PROXY","http_proxy"),any("HTTPS_PROXY","https_proxy"),any("ALL_PROXY","all_proxy"),any("NO_PROXY","no_proxy")));
}
pub fn http_error(source: &'static str, err: &reqwest::Error) -> &'static str {
    // Error chains can contain signed URLs; inspect them only in memory.
    let mut code = classify(&err.to_string());
    let mut cause = std::error::Error::source(err);
    while let Some(e) = cause {
        let candidate = classify(&e.to_string());
        if candidate != "unspecified" { code = candidate; }
        cause = e.source();
    }
    if err.is_timeout() { code = "ETIMEDOUT"; }
    let kind = if err.is_timeout() { "timeout" } else if err.is_connect() { "connect" }
        else if err.is_status() { "http-status" } else if err.is_body() { "body" }
        else if err.is_decode() { "decode" } else if err.is_redirect() { "redirect" }
        else { "request" };
    note("http-error", format!("source={source}; kind={kind}; code={code}; status={}",
        err.status().map(|s| s.as_u16().to_string()).unwrap_or_else(|| "-".into())));
    code
}
pub fn http_response(source: &'static str, response: &reqwest::Response) {
    note("http-response", format!("source={source}; status={}; bytes={}",
        response.status().as_u16(), response.content_length().map(|n|n.to_string()).unwrap_or_else(|| "-".into())));
}

pub fn command_start(command: &Command, step: &str) {
    // Executable paths and argv can contain user names, credentials or arbitrary
    // strings. Log only the recognized tool and command class.
    let filename = Path::new(command.get_program()).file_name().and_then(|p|p.to_str()).unwrap_or("").to_ascii_lowercase();
    let tool = match filename.as_str() {
        "node" | "node.exe" => "node", "npm" | "npm.cmd" | "npm.exe" => "npm",
        "git" | "git.exe" => "git", "bash" | "bash.exe" => "bash",
        "tar" | "tar.exe" => "tar", "claude" | "claude.exe" | "claude.cmd" => "claude",
        "codex" | "codex.exe" | "codex.cmd" => "codex", "cloudcli" | "cloudcli.cmd" => "cloudcli",
        _ => "other",
    };
    let verb = if command.get_args().any(|a| a == "--version") {"version"}
        else if command.get_args().any(|a| a == "install") {"install"}
        else if command.get_args().any(|a| a == "update") {"update"}
        else {"execute"};
    let program = Path::new(command.get_program());
    let normal = program.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
    let location = if normal.contains("/.lingmiao/") {"lingmiao-managed"}
        else if normal.contains("/program files/") || normal.contains("/windows/system32/") {"system"}
        else if program.is_absolute() {"absolute-external"} else {"path-search"};
    note("command-start", format!("step={step}; executable={tool}; action={verb}; pathClass={location}"));
}

pub fn process_result(step: &str, output: &Output) {
    if let Some(trace) = current() {
        if !output.stdout.is_empty() { trace.output("stdout", &output.stdout); }
        if !output.stderr.is_empty() { trace.output("stderr", &output.stderr); }
    }
    note("command-exit", format!("step={step}; success={}; exitCode={}",
        output.status.success(), output.status.code().map(|c|c.to_string()).unwrap_or_else(|| "-".into())));
    // Only bounded dotted numeric versions, never arbitrary version command output.
    if output.status.success() && step.contains("检测") {
        let text = String::from_utf8_lossy(&output.stdout);
        if let Some(version) = text.split_whitespace().find(|part| {
            let v = part.trim_start_matches('v').split(".windows.").next().unwrap_or("");
            v.len() <= 24 && v.split('.').count() >= 2
                && v.split('.').all(|p| !p.is_empty() && p.bytes().all(|x|x.is_ascii_digit()))
        }) {
            // Only preserve the numeric prefix, not a user-supplied suffix.
            note("version", version.trim_start_matches('v').split(".windows.").next().unwrap_or(""));
        }
    }
}
pub fn io_error(step: &'static str, e: &io::Error) {
    note("io-error", format!("step={step}; kind={:?}; osCode={}",
        e.kind(), e.raw_os_error().map(|c|c.to_string()).unwrap_or_else(|| "-".into())));
}

fn storage_error(_: io::Error) -> String { "无法访问本机诊断日志，请检查磁盘空间和用户目录权限".into() }
fn open_lock(root: &Path) -> io::Result<File> {
    fs::create_dir_all(root)?;
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(root.join("write.lock"))?;
    file.lock()?;
    Ok(file)
}
fn day_path(root: &Path, day: u64) -> PathBuf { root.join(format!("events-{day}.jsonl")) }
fn retained(root: &Path, day: u64) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() { continue; }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some(number) = name.strip_prefix("service-").and_then(|s|s.strip_suffix(".jsonl")).and_then(|s|s.parse::<u64>().ok()) {
            if number < day.saturating_sub(DAYS - 1) { let _=fs::remove_file(entry.path()); }
            continue;
        }
        let Some(number) = name.strip_prefix("events-").and_then(|s|s.strip_suffix(".jsonl")).and_then(|s|s.parse::<u64>().ok()) else { continue; };
        if number < day.saturating_sub(DAYS - 1) {
            fs::remove_file(entry.path())?;
        } else if number <= day {
            paths.push((number, entry.path()));
        }
    }
    paths.sort_by_key(|p|p.0);
    Ok(paths.into_iter().map(|p|p.1).collect())
}
fn append(root: &Path, event: &Event) -> io::Result<()> {
    let _lock = open_lock(root)?;
    let day = event.at / DAY_MS;
    retained(root, day)?;
    append_locked(root,event)
}
fn append_locked(root: &Path,event:&Event) -> io::Result<()> {
    let path = day_path(root, event.at / DAY_MS);
    let mut line = serde_json::to_vec(event).map_err(io::Error::other)?;
    line.push(b'\n');
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(io::Error::other("invalid diagnostic file"));
        }
        if meta.len() + line.len() as u64 > DAY_LIMIT {
            // Retain the newest complete records. Atomic replacement also
            // avoids leaving a partially truncated journal on interrupted writes.
            // A damaged or externally replaced file must not cause an
            // unbounded allocation. Only our bounded journal is retained.
            let old = if meta.len() <= DAY_LIMIT + 4096 { fs::read(&path)? } else { Vec::new() };
            let start = old.len().saturating_sub((DAY_LIMIT / 2) as usize);
            let tail = old[start..].iter().position(|b|*b == b'\n').map(|i|&old[start+i+1..]).unwrap_or(&[]);
            let mut tmp = tempfile::NamedTempFile::new_in(root)?;
            tmp.write_all(tail)?;
            tmp.write_all(&line)?;
            tmp.as_file().sync_all()?;
            tmp.persist(&path).map_err(|e|e.error)?;
            return Ok(());
        }
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(&line)?;
    file.flush()
}
fn select(root: &Path, name: Option<&str>, range: &str) -> Result<Vec<String>, String> {
    let name = name.map(component).transpose()?;
    let _lock = open_lock(root).map_err(storage_error)?;
    let mut result = Vec::new();
    let end = now();
    let cutoff = end.saturating_sub(7*DAY_MS);
    let start = match range {
        "week" => cutoff,
        "day" | "install" => end.saturating_sub(DAY_MS),
        _ => end.saturating_sub(3_600_000),
    };
    let mut operation = String::new();
    for path in retained(root, end / DAY_MS).map_err(storage_error)? {
        let day = path.file_stem().and_then(|s|s.to_str()).and_then(|s|s.strip_prefix("events-")).and_then(|s|s.parse::<u64>().ok());
        if day.is_some_and(|d| d < start/DAY_MS && d != cutoff/DAY_MS) { continue; }
        let mut kept = Vec::new();
        let mut expired = false;
        let file = File::open(&path).map_err(storage_error)?;
        // Never read a file exceeding the journal limit plus a small record.
        if file.metadata().map_err(storage_error)?.len() > DAY_LIMIT + 4096 { continue; }
        for line in BufReader::new(file).lines() {
            let line = line.map_err(storage_error)?;
            if let Ok(record) = serde_json::from_str::<Event>(&line) {
                if record.at < cutoff { expired=true; continue; }
                kept.extend_from_slice(line.as_bytes());
                kept.push(b'\n');
                if record.at<start || record.at>end || name.is_some_and(|n|n!=record.component) {continue;}
                if range=="install" {
                    if record.component!="cloudcli" || record.action!="install" {continue;}
                    if record.step=="begin" || operation.is_empty() {
                        operation=record.operation_id.clone();
                        result.clear();
                    }
                    if record.operation_id!=operation {continue;}
                }
                result.push((record.at,line));
            }
        }
        if expired {
            let mut tmp=tempfile::NamedTempFile::new_in(root).map_err(storage_error)?;
            tmp.write_all(&kept).map_err(storage_error)?;
            tmp.persist(path).map_err(|e|storage_error(e.error))?;
        }
    }
    if range != "install" && (name.is_none() || name==Some("service")) {
        runtime::collect(root,start,end,&mut result).map_err(storage_error)?;
    }
    result.sort_by_key(|(at,_)|*at);
    Ok(result.into_iter().map(|(_,line)|line).collect())
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report { pub text: String, pub total: usize, pub truncated: bool }
#[cfg(test)]
fn read(root: &Path, name: Option<&str>) -> Result<Report,String> { read_range(root,name,"hour") }
pub fn read_range(root: &Path, name: Option<&str>, range: &str) -> Result<Report, String> {
    let records = select(root, name, range)?;
    let total = records.len();
    Ok(Report { text: records[total.saturating_sub(VIEW_LIMIT)..].join("\n"), total, truncated: total > VIEW_LIMIT })
}

// Standard single-entry ZIP (stored, no compression, no external executable).
// The input is strictly capped by journal retention and only our generated
// JSONL is included. No traversal-capable names or unrelated system files.
fn zip_bytes(data: &[u8]) -> Vec<u8> {
    fn u16le(out: &mut Vec<u8>, n: u16) { out.extend(n.to_le_bytes()); }
    fn u32le(out: &mut Vec<u8>, n: u32) { out.extend(n.to_le_bytes()); }
    let name = b"lingmiao-diagnostics.jsonl";
    let size = data.len() as u32;
    let crc = crc32fast::hash(data);
    let mut out = Vec::with_capacity(data.len()+256);
    u32le(&mut out, 0x04034b50); u16le(&mut out, 20);
    for v in [0,0,0,33] { u16le(&mut out,v); }
    for v in [crc,size,size] { u32le(&mut out,v); }
    u16le(&mut out,name.len() as u16); u16le(&mut out,0);
    out.extend(name); out.extend(data);
    let central = out.len() as u32;
    u32le(&mut out,0x02014b50); u16le(&mut out,20); u16le(&mut out,20);
    for v in [0,0,0,33] { u16le(&mut out,v); }
    for v in [crc,size,size] { u32le(&mut out,v); }
    for v in [name.len() as u16,0,0,0,0] { u16le(&mut out,v); }
    u32le(&mut out,0); u32le(&mut out,0); out.extend(name);
    let central_size = out.len() as u32-central;
    u32le(&mut out,0x06054b50);
    for v in [0,0,1,1] { u16le(&mut out,v); }
    u32le(&mut out,central_size); u32le(&mut out,central); u16le(&mut out,0);
    out
}

#[cfg(test)]
fn export(root:&Path, downloads:&Path, name:Option<&str>) -> Result<String,String> { export_range(root,downloads,name,"hour") }
pub fn export_range(root: &Path, downloads: &Path, name: Option<&str>, range: &str) -> Result<String, String> {
    let scope = name.map(component).transpose()?.unwrap_or("all");
    let records = select(root, name, range)?;
    let header = serde_json::json!({"format":"lingmiao-diagnostics-v1","scope":scope,
        "appVersion":env!("CARGO_PKG_VERSION"),"os":std::env::consts::OS,"arch":std::env::consts::ARCH,
        "exportedAt":now(),"eventCount":records.len(),"outputPolicy":"allowlisted codes; no raw command output, URLs, credentials, config or environment values"});
    let mut payload = header.to_string();
    payload.push('\n');
    payload.push_str(&records.join("\n"));
    payload.push('\n');
    fs::create_dir_all(downloads).map_err(|_|"系统下载目录不可用".to_string())?;
    let mut file = tempfile::Builder::new().prefix(&format!("lingmiao-diagnostics-{scope}-{}-", now()))
        .suffix(".zip").tempfile_in(downloads).map_err(storage_error)?;
    file.write_all(&zip_bytes(payload.as_bytes())).map_err(storage_error)?;
    file.as_file().sync_all().map_err(storage_error)?;
    let (_, path) = file.keep().map_err(|e|storage_error(e.error))?;
    Ok(path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diagnostic_codes_do_not_include_process_secrets() {
        for (raw, expected) in [
            ("dns error at https://user:password@example.invalid/?token=secret", "DNS"),
            ("self signed certificate bearer secret", "TLS_CERTIFICATE"),
            ("npm error code EACCES C:\\Users\\secret", "EACCES"),
            ("ECONNRESET secret", "ECONNRESET"),
            ("npm error node-gyp API_KEY=secret", "NATIVE_BUILD"),
            ("private arbitrary value", "unspecified"),
        ] { assert_eq!(classify(raw), expected); }
        assert!(component("../../credentials").is_err());
        assert!(status("Bearer secret").is_err());
    }
    #[test]
    fn npm_exit_reason_survives_cleanup_warnings_and_translated_advice() {
        let dir = tempfile::tempdir().unwrap();
        let result = tauri::async_runtime::block_on(operation(Some(dir.path().to_owned()), "cloudcli", "install", async {
            current().unwrap().output("stderr", b"npm warn cleanup EPERM");
            npm_failure(Some("ENOSPC"));
            Err::<(), _>("请检查是否有权限或遇到 EACCES".into())
        }));
        assert!(result.is_err());
        let report = read(dir.path(), Some("cloudcli")).unwrap();
        assert!(report.text.contains("stderr: EACCES"));
        assert!(report.text.contains("outcome=ENOSPC"));
    }
    #[test]
    fn operation_trace_only_saves_allowlisted_information() {
        let dir = tempfile::tempdir().unwrap();
        let result = tauri::async_runtime::block_on(operation(Some(dir.path().to_owned()), "git", "repair", async {
            note("http-start", "source=github.com");
            current().unwrap().output("stderr", b"ECONNRESET with https://user:password@example.test/?token=secret");
            Err::<(),_>("TLS certificate rejected; Authorization: Bearer private-value".into())
        }));
        assert!(result.is_err());
        let report=read(dir.path(), Some("git")).unwrap();
        assert_eq!(report.total, 4);
        assert!(report.text.contains("ECONNRESET"));
        assert!(report.text.contains("TLS_CERTIFICATE"));
        for secret in ["password","example.test","token=secret","private-value","Bearer"] {
            assert!(!report.text.contains(secret));
        }
    }
    #[test]
    fn journal_rolls_at_daily_limit_without_destroying_latest_records() {
        let dir = tempfile::tempdir().unwrap();
        let trace=Trace::new(dir.path().to_owned(),"git","repair");
        trace.write("begin","started").unwrap();
        let path=day_path(dir.path(),now()/DAY_MS);
        let sample=fs::read(&path).unwrap();
        let mut large=Vec::new();
        while large.len()+sample.len() < DAY_LIMIT as usize {large.extend_from_slice(&sample);}
        fs::write(&path,large).unwrap();
        trace.write("finish","error; outcome=DNS").unwrap();
        assert!(fs::metadata(&path).unwrap().len() <= DAY_LIMIT);
        assert!(read(dir.path(), Some("git")).unwrap().text.contains("outcome=DNS"));
        assert!(read(dir.path(), Some("git")).unwrap().total>1);
    }
    #[test]
    fn persists_and_filters_after_reopen_and_prunes_own_old_files() {
        let dir = tempfile::tempdir().unwrap();
        let day = now()/DAY_MS;
        let expired = day_path(dir.path(), day-DAYS);
        fs::write(&expired, "old").unwrap();
        fs::write(dir.path().join("unrelated.txt"), "keep").unwrap();
        mark(dir.path(), "git", "repair", "error").unwrap();
        mark(dir.path(), "node", "check", "ok").unwrap();
        mark(dir.path(), "git", "repair", "ok").unwrap();
        let report = read(dir.path(), Some("git")).unwrap();
        assert_eq!(report.total, 2);
        assert!(report.text.contains("error"));
        assert!(!report.text.contains("\"component\":\"node\""));
        assert!(!expired.exists());
        assert!(dir.path().join("unrelated.txt").exists());
        assert_eq!(read(dir.path(), None).unwrap().total, 3);
        let downloads = tempfile::tempdir().unwrap();
        let path = export(dir.path(), downloads.path(), Some("git")).unwrap();
        let zip = fs::read(path).unwrap();
        assert_eq!(&zip[0..4], b"PK\x03\x04");
        assert_eq!(&zip[zip.len()-22..zip.len()-18], b"PK\x05\x06");
        let size = u32::from_le_bytes(zip[18..22].try_into().unwrap()) as usize;
        let name_len = u16::from_le_bytes(zip[26..28].try_into().unwrap()) as usize;
        let data = &zip[30+name_len..30+name_len+size];
        assert_eq!(crc32fast::hash(data), u32::from_le_bytes(zip[14..18].try_into().unwrap()));
        let text = std::str::from_utf8(data).unwrap();
        assert!(text.contains("\"eventCount\":2"));
        assert!(!text.contains("\"component\":\"node\""));
    }
}

#[test]
fn advice_is_not_an_os_error() {
    assert_eq!(classify("npm 安装失败（exit code: 134），请检查网络、磁盘和安装权限后重试。"),"NPM_DEPENDENCY");
    assert_eq!(classify("npm 安装失败（exit code: 134，NPM_EXIT_134）"),"NPM_EXIT_134");
    assert_eq!(classify("npm 安装失败（exit code: 1，EACCES）"),"EACCES");
}

#[test]
fn rolling_window_and_last_install_do_not_mix_checks_or_previous_attempts() {
    let dir=tempfile::tempdir().unwrap();
    let root=dir.path();
    let first=Trace::new(root.to_owned(),"cloudcli","install");
    first.write("begin","first").unwrap();
    let mut event:Event=serde_json::from_str(read(root,None).unwrap().text.trim()).unwrap();
    event.at=now()-DAY_MS-10000;
    append(root,&event).unwrap();
    event.at=now()-7_200_000;
    append(root,&event).unwrap();
    let second=Trace::new(root.to_owned(),"cloudcli","install");
    second.write("begin","second").unwrap();
    second.write("finish","done").unwrap();
    mark(root,"cloudcli","check","ok").unwrap();
    assert_eq!(read_range(root,None,"day").unwrap().total,5);
    assert_eq!(read_range(root,None,"hour").unwrap().total,4);
    let shown=read_range(root,Some("cloudcli"),"install").unwrap();
    assert_eq!(shown.total,2);
    assert!(shown.text.contains("second") && !shown.text.contains("first"));
}
