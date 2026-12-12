// An update can leave an older managed package running. Never signal a
// process using just a port number or a mutable discovery file.
use super::*;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Marker {
    pid: i32,
    host: String,
    port: u16,
    app_root: PathBuf,
    updated_at: String,
}

fn marker(home: &Path, root: &Path, local: &Local) -> Option<(Marker, String)> {
    if local.url != "http://127.0.0.1:3001/" { return None; }
    let path = home.join(".cloudcli/local-server.json");
    if std::fs::metadata(&path).ok()?.len() > 65536 { return None; }
    let m: Marker = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    if m.pid <= 1 || m.port != 3001 || m.host != "127.0.0.1" || m.updated_at.is_empty() { return None; }
    let root = root.canonicalize().ok()?;
    let package = m.app_root.canonicalize().ok()?;
    let dir = package.strip_prefix(&root).ok()?.iter().next()?.to_str()?;
    if !dir.starts_with("package-") || !dir.bytes().all(|x| x.is_ascii_alphanumeric() || x == b'-') { return None; }
    let prefix = root.join(dir);
    if release::package_dir(&prefix) != package { return None; }
    release::verify_package(&prefix, local.health.version.as_deref()?).ok()?;
    let id = format!("{}:{}:{}", m.pid, m.updated_at, dir);
    Some((m, id))
}

pub fn identity(home: &Path, root: &Path, local: &Local) -> Option<String> {
    marker(home, root, local).map(|(_, id)| id)
}

async fn output(mut cmd: Command) -> Option<String> {
    cmd.stdin(Stdio::null());
    let out = tokio::time::timeout(Duration::from_secs(6),
        tokio::process::Command::from(cmd).kill_on_drop(true).output()).await.ok()?.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(unix)]
fn owns_listener(s: &str, pid: &str) -> bool {
    s.lines().next() == Some(format!("p{pid}").as_str())
        && s.lines().any(|l| l == "cnode")
        && s.lines().any(|l| l == "n127.0.0.1:3001")
}

#[cfg(unix)]
async fn terminate(m: &Marker) -> bool {
    let pid = m.pid.to_string();
    let lsof = |args: &[&str]| {
        let mut c = Command::new(if cfg!(target_os = "macos") { "/usr/sbin/lsof" } else { "/usr/bin/lsof" });
        c.args(["-nP", "-p", &pid, "-Fpcn"]).args(args);
        c
    };
    let Some(files) = output(lsof(&[])).await else { return false };
    let modules = m.app_root.join("node_modules");
    if !files.lines().any(|s| s.strip_prefix('n').is_some_and(|p|
        Path::new(p).starts_with(&modules) && p.ends_with(".node"))) { return false; }
    let Some(listener) = output(lsof(&["-a", "-iTCP:3001", "-sTCP:LISTEN"])).await else { return false };
    if !owns_listener(&listener, &pid) { return false; }
    // SIGTERM lets CloudCLI execute its shutdown handler. No forced fallback.
    unsafe { libc::kill(m.pid, libc::SIGTERM) == 0 }
}

#[cfg(windows)]
async fn terminate(m: &Marker) -> bool {
    use std::os::windows::process::CommandExt;
    let mut cmd = Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
    cmd.creation_flags(0x08000000).env("LM_PID", m.pid.to_string()).env("LM_ROOT", &m.app_root)
        .args(["-NoProfile", "-NonInteractive", "-Command", r#"
        $ErrorActionPreference='Stop'
        $p=Get-Process -Id ([int]$env:LM_PID)
        $handle=$p.Handle
        if($p.ProcessName -ne 'node'){exit 1}
        $prefix=$env:LM_ROOT+'\node_modules\'
        if(!($p.Modules | Where-Object { $_.FileName.StartsWith($prefix,[StringComparison]::OrdinalIgnoreCase) -and $_.FileName.EndsWith('.node') })){exit 1}
        if(!(Get-NetTCPConnection -LocalAddress 127.0.0.1 -LocalPort 3001 -State Listen -OwningProcess $p.Id)){exit 1}
        if($p.HasExited){exit 1}
        $p.Kill()
        "#]);
    output(cmd).await.is_some()
}

pub async fn stop(home: &Path, root: &Path, expected: &str) -> Result<(), String> {
    let target = normalize("http://127.0.0.1:3001/")?;
    let local = Local { url: target.to_string(), health: probe(&target).await? };
    let (m, id) = marker(home, root, &local).ok_or("无法确认托管服务，请重新发现本机服务")?;
    if id != expected || !terminate(&m).await {
        return Err("服务已变化或无法验证进程归属，请刷新本机服务并检查权限。".into());
    }
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if std::net::TcpListener::bind(("127.0.0.1", 3001)).is_ok() { return Ok(()); }
    }
    Err("服务未在 15 秒内释放端口，请稍后重新发现。未启动第二个服务。".into())
}

#[cfg(all(test, unix))]
#[test]
fn only_exact_listener() {
    let s = "p123\ncnode\nf22\nn127.0.0.1:3001\n";
    assert!(owns_listener(s, "123"));
    assert!(!owns_listener(s, "12"));
    assert!(!owns_listener(&s.replace("node", "other"), "123"));
    assert!(!owns_listener(&s.replace("127.0.0.1", "*"), "123"));
}

#[test]
fn match_the_running_package_even_after_an_update() {
    use std::fs::{create_dir_all, write};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let root = home.join("cloudcli");
    let old = release::package_dir(&root.join("package-old"));
    let entry = "dist-server/server/modules/cli/cli.js";
    for file in [entry, "dist/index.html", "dist-server/server/index.js"] {
        create_dir_all(old.join(file).parent().unwrap()).unwrap();
        write(old.join(file), "").unwrap();
    }
    write(old.join("package.json"), serde_json::json!({
        "name":"@cloudcli-ai/cloudcli", "version":"1.37.12.1", "bin":{"cloudcli":entry}
    }).to_string()).unwrap();
    create_dir_all(home.join(".cloudcli")).unwrap();
    let set_marker = |path: &Path, pid: i32| {
        write(home.join(".cloudcli/local-server.json"), serde_json::json!({
            "pid":pid, "host":"127.0.0.1", "port":3001, "appRoot":path, "updatedAt":"now"
        }).to_string()).unwrap();
    };
    let mut local = Local {
        url:"http://127.0.0.1:3001/".into(),
        health:Health {status:"ok".into(), install_mode:"npm".into(), version:Some("1.37.12.1".into()), runtime:None},
    };
    set_marker(&old, 42);
    assert!(identity(home, &root, &local).is_some());
    set_marker(&old, -1);
    assert!(identity(home, &root, &local).is_none());
    set_marker(home, 42);
    assert!(identity(home, &root, &local).is_none());
    set_marker(&old, 42);
    local.health.version = Some("1.37.12.5".into());
    assert!(identity(home, &root, &local).is_none());
}
