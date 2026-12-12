// Never accept a PID, path or command from the webview.
use crate::release;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Marker {
    pid: i32,
    port: u16,
    app_root: PathBuf,
    host: String,
    updated_at: String,
}

fn target(root: &Path, home: &Path, version: &str) -> Result<(i32, PathBuf, String), String> {
    let invalid = "无法确认是灵妙托管的本机服务，请从原启动方式停止。";
    let file = home.join(".cloudcli/local-server.json");
    let meta = file.symlink_metadata().map_err(|_| invalid)?;
    if !meta.is_file() || meta.len() > 65536 {
        return Err(invalid.into());
    }
    let bytes = std::fs::read(file).map_err(|_| invalid)?;
    let marker: Marker = serde_json::from_slice(&bytes).map_err(|_| invalid)?;
    if marker.pid <= 1
        || marker.port != 3001
        || marker.host != "127.0.0.1"
        || marker.updated_at.is_empty()
    {
        return Err(invalid.into());
    }
    // An upgrade changes active.json. Keep supporting the previous package.
    for item in std::fs::read_dir(root).map_err(|_| invalid)?.flatten() {
        let dir = item.path();
        if !item.file_name().to_string_lossy().starts_with("package-")
            || !item.file_type().is_ok_and(|t| t.is_dir())
        {
            continue;
        }
        if release::package_dir(&dir) == marker.app_root {
            return Ok((
                marker.pid,
                release::verify_package(&dir, version)?,
                Sha256::digest(&bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            ));
        }
    }
    Err(invalid.into())
}

#[cfg(unix)]
async fn terminate(pid: i32, entry: &Path, port: u16) -> Result<(), String> {
    use tokio::process::Command;
    let invalid = "进程与托管服务不匹配，已取消操作。";
    let id = pid.to_string();
    let ps = Command::new("/bin/ps")
        .args(["-ww", "-p", &id, "-o", "command="])
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|_| invalid)?;
    let command = String::from_utf8_lossy(&ps.stdout);
    let suffix = format!(" {} start", entry.display());
    if !ps.status.success()
        || !command
            .trim_end()
            .strip_suffix(&suffix)
            .is_some_and(|s| Path::new(s.trim_start()).file_name() == Some("node".as_ref()))
    {
        return Err(invalid.into());
    }
    let sockets = Command::new(if cfg!(target_os = "macos") {
        "/usr/sbin/lsof"
    } else {
        "/usr/bin/lsof"
    })
    .args([
        "-nP",
        "-a",
        "-p",
        &id,
        &format!("-iTCP@127.0.0.1:{port}"),
        "-sTCP:LISTEN",
        "-Fp",
    ])
    .kill_on_drop(true)
    .output()
    .await
    .map_err(|_| invalid)?;
    if !sockets.status.success()
        || !String::from_utf8_lossy(&sockets.stdout)
            .lines()
            .any(|line| line == format!("p{id}"))
    {
        return Err(invalid.into());
    }
    if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
        return Err("无法停止服务，请检查权限".into());
    }
    Ok(())
}

#[cfg(windows)]
async fn terminate(pid: i32, entry: &Path, port: u16) -> Result<(), String> {
    let script = r#"
$ErrorActionPreference='Stop'
$p=Get-Process -Id $env:LM_PID
$null=$p.Handle
$c=Get-CimInstance Win32_Process -Filter ("ProcessId="+$env:LM_PID)
$listener=Get-NetTCPConnection -LocalAddress 127.0.0.1 -LocalPort $env:LM_PORT -State Listen -OwningProcess $p.Id
if (!$listener -or $p.ProcessName -ne 'node' -or !$c.CommandLine.Replace('"','').EndsWith((' '+$env:LM_ENTRY+' start')) -or $p.HasExited) {exit 1}
$p.Kill()
"#;
    let shell = PathBuf::from(std::env::var_os("SystemRoot").ok_or("找不到系统目录")?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let result = tokio::process::Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("LM_PID", pid.to_string())
        .env("LM_ENTRY", entry)
        .env("LM_PORT", port.to_string())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|_| "无法检查本机进程")?;
    if !result.status.success() {
        return Err("无法验证或停止托管进程，请从原启动方式停止。".into());
    }
    Ok(())
}

pub fn identity(root: &Path, home: &Path, version: &str) -> Option<String> {
    target(root, home, version).ok().map(|(_, _, id)| id)
}

pub async fn stop(root: &Path, home: &Path, version: &str, confirmed: &str) -> Result<(), String> {
    let (pid, entry, identity) = target(root, home, version)?;
    if identity != confirmed {
        return Err("确认后本机实例已变化，请刷新后重试。".into());
    }
    tokio::time::timeout(Duration::from_secs(10), terminate(pid, &entry, 3001))
        .await
        .map_err(|_| "检查进程超时，请刷新状态")??;
    for _ in 0..50 {
        if std::net::TcpListener::bind(("127.0.0.1", 3001)).is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Err("服务尚未释放端口，未启动新进程，请稍后刷新。".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn require_managed_package_and_exact_version_even_after_upgrade() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("managed");
        let package = release::package_dir(&root.join("package-old"));
        let marker = tmp.path().join(".cloudcli/local-server.json");
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        let entry = "dist-server/server/modules/cli/cli.js";
        for path in [entry, "dist-server/server/index.js", "dist/index.html"] {
            fs::create_dir_all(package.join(path).parent().unwrap()).unwrap();
            fs::write(package.join(path), "").unwrap();
        }
        fs::write(package.join("package.json"),serde_json::json!({"name":"@cloudcli-ai/cloudcli","bin":{"cloudcli":entry},"version":"1.37.12.1"}).to_string()).unwrap();
        let write = |pid: i32, port: u16, path: &Path| {
            fs::write(
                &marker,
                serde_json::json!({"pid":pid,"port":port,"appRoot":path,"host":"127.0.0.1","updatedAt":"2026-12-12"}).to_string(),
            )
            .unwrap()
        };
        let lookup = || target(&root, tmp.path(), "1.37.12.1");
        write(123, 3001, &package);
        let (pid, path, confirmed) = lookup().unwrap();
        assert_eq!((pid, path), (123, package.join(entry)));
        write(124, 3001, &package);
        assert_ne!(confirmed, lookup().unwrap().2);
        tauri::async_runtime::block_on(async {
            assert!(stop(&root, tmp.path(), "1.37.12.1", &confirmed)
                .await
                .unwrap_err()
                .contains("实例已变化"));
        });
        assert!(target(&root, tmp.path(), "1.37.12.5").is_err());
        write(123, 3001, tmp.path());
        assert!(lookup().is_err());
        write(-1, 3001, &package);
        assert!(lookup().is_err());
        write(123, 3002, &package);
        assert!(lookup().is_err());
    }
}

#[cfg(all(test, unix))]
#[test]
fn stop_only_matching_node_listener() {
    use std::io::BufRead;
    let tmp = tempfile::tempdir().unwrap();
    let entry = tmp.path().join("Application Support/cli.js");
    std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
    std::fs::write(
        &entry,
        r#"
const server=require('net').createServer();
server.on('error',()=>process.exit(1));
server.listen(0,'127.0.0.1',()=>console.log(server.address().port));
setTimeout(()=>process.exit(2),15000);
"#,
    )
    .unwrap();
    let mut child = std::process::Command::new("node")
        .arg(&entry)
        .arg("start")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    let port: u16 = ready.trim().parse().unwrap();
    let pid = child.id() as i32;
    tauri::async_runtime::block_on(async {
        assert!(terminate(pid, &tmp.path().join("other.js"), port)
            .await
            .is_err());
        assert!(child.try_wait().unwrap().is_none());
        assert!(
            terminate(pid, &entry, if port == 3001 { 3002 } else { 3001 })
                .await
                .is_err()
        );
        terminate(pid, &entry, port).await.unwrap();
    });
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
    std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
}
