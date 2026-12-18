// Platform files are private, immutable sidecars of the verified product TGZ.
// The signed index is authoritative. No URL, version or platform from the UI.
use super::*;
use crate::distribution::{self, Selection};
use tauri::AppHandle;

pub(crate) const TARGETS: [&str; 4] = ["darwin-arm64", "darwin-x64", "win32-arm64", "win32-x64"];
const INVALID: &str = "平台依赖与发行版本、架构或完整性校验不符，已保留原安装。";
const MAX: u64 = 768 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all="camelCase", deny_unknown_fields)]
struct Index {
    schema: u32,
    version: String,
    lock_sha256: String,
    platforms: std::collections::HashMap<String, Pack>,
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase", deny_unknown_fields)]
struct Pack {
    sha256: String,
    size: u64,
    packages: usize,
    sqlite_abis: Vec<String>,
}

fn hex(bytes: &[u8]) -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() }

pub(super) fn target(identity: &str) -> Option<&'static str> {
    let (name, abi) = identity.rsplit_once('-')?;
    if abi.is_empty() || !abi.bytes().all(|c| c.is_ascii_digit()) { return None; }
    TARGETS.into_iter().find(|t| *t == name)
}

fn descriptor(bytes: &[u8], lock: &[u8], version: &str, platform: &str) -> Result<Pack, String> {
    let mut index: Index = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    if index.schema != 1 || index.version != version || index.lock_sha256 != hex(&Sha256::digest(lock))
        || index.platforms.len()!=4 || !TARGETS.iter().all(|t|index.platforms.contains_key(*t)) {
        return Err(INVALID.into());
    }
    let pack = index.platforms.remove(platform).ok_or(INVALID)?;
    if !(1..=MAX).contains(&pack.size) || !(1..=20000).contains(&pack.packages)
        || pack.sha256.len()!=64 || !pack.sha256.bytes().all(|c|c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        || pack.sqlite_abis.iter().any(|s|s.is_empty() || !s.bytes().all(|b|b.is_ascii_digit())) {
        return Err(INVALID.into());
    }
    Ok(pack)
}

fn valid_file(path:&Path, size:u64, digest:&str) -> bool {
    use std::io::Read;
    if !path.symlink_metadata().is_ok_and(|m|m.is_file() && m.len()==size) { return false; }
    let Ok(mut file) = fs::File::open(path) else { return false };
    let mut hash = Sha256::new();
    let mut buf = vec![0; 128*1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hash.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    hex(&hash.finalize()) == digest
}

async fn obtain(app:&AppHandle, selection:&Selection, root:&Path, primary:&str, platform:&str,
    pack:&Pack, reporter:&InstallReporter) -> Result<Option<PathBuf>, String> {
    let dir = root.join("npm-seeds");
    fs::create_dir_all(&dir).map_err(crate::error)?;
    if !dir.symlink_metadata().is_ok_and(|m|m.is_dir()) { return Err(INVALID.into()); }
    let path = dir.join(format!("platform-{}.tgz",pack.sha256));
    let (check, size, digest) = (path.clone(),pack.size,pack.sha256.clone());
    if tokio::task::spawn_blocking(move ||valid_file(&check,size,&digest)).await.unwrap_or(false) {
        reporter.seed_event("platformCached");
        return Ok(Some(path));
    }
    reporter.phase("platformTicket");
    let Some(url) = distribution::platform_url(app,selection,primary,platform,&pack.sha256,pack.size).await?
        else { return Ok(None) };
    // Separate client: no enterprise token or proof is ever forwarded to OSS.
    reporter.phase("platformDownloading");
    reporter.download(0,Some(pack.size));
    let mut reply = reqwest::Client::builder().https_only(true)
        .redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(600))
        .build().map_err(|_| INVALID)?.get(url).send().await.map_err(|e|{
            crate::diagnostics::http_error("enterprise-package",&e);
            "平台依赖下载连接失败，可重试安装。"
        })?;
    crate::diagnostics::http_response("enterprise-package",&reply);
    if reply.status().as_u16()!=200 || reply.content_length().is_some_and(|n|n!=pack.size) {
        return Err(INVALID.into());
    }
    let mut part = tempfile::NamedTempFile::new_in(&dir).map_err(crate::error)?;
    let mut hash = Sha256::new();
    let mut bytes = 0u64;
    let start = Instant::now();
    let mut last = start;
    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(60),reply.chunk()).await
        .map_err(|_|"平台依赖下载超过 60 秒无数据，请重试。")?.map_err(|_|"平台依赖下载中断，请重试。")? {
        bytes += chunk.len() as u64;
        if bytes>pack.size { return Err(INVALID.into()); }
        hash.update(&chunk);
        part.write_all(&chunk).map_err(crate::error)?;
        reporter.download(bytes,Some(pack.size));
        if last.elapsed()>=Duration::from_secs(3) || bytes==pack.size {
            download_progress("platform",bytes,Some(pack.size),start);
            last=Instant::now();
        }
    }
    if bytes!=pack.size || hex(&hash.finalize())!=pack.sha256 { return Err(INVALID.into()); }
    part.as_file().sync_all().map_err(crate::error)?;
    part.persist(&path).map_err(crate::error)?;
    Ok(Some(path))
}

pub(super) async fn install(source:(&AppHandle,&Selection),root:&Path,package:&Path,
    release:&Release,identity:&str,node:&Path,home:&Path,reporter:&InstallReporter,
    started:Instant) -> Result<bool,String> {
    let index = package.join("scripts/release/platform-index.json");
    if !index.try_exists().map_err(crate::error)? { return Ok(false); }
    let platform = target(identity).ok_or(INVALID)?;
    if let Some(p)=reporter.0.lock().unwrap_or_else(|e|e.into_inner()).as_mut() {
        p.platform=Some(platform);
    }
    let lock = fs::read(package.join("npm-shrinkwrap.json")).map_err(crate::error)?;
    let pack = descriptor(&fs::read(index).map_err(crate::error)?,&lock,&release.version,platform)?;
    let abi=identity.rsplit_once('-').ok_or(INVALID)?.1;
    if !pack.sqlite_abis.iter().any(|value|value==abi) { return Err(INVALID.into()); }
    reporter.phase("platformChecking");
    crate::diagnostics::note("platform-plan",format!("target={platform}; packages={}; bytes={}",pack.packages,pack.size));
    let Some(archive) = obtain(source.0,source.1,root,&release.sha256,platform,&pack,reporter).await? else {
        reporter.seed_event("platformLegacy");
        return Ok(false);
    };
    restore_archive(root,package,node,home,reporter,started,&archive,platform,pack.packages,lock).await?;
    Ok(true)
}

async fn restore_archive(root:&Path,package:&Path,node:&Path,home:&Path,reporter:&InstallReporter,
    started:Instant,archive:&Path,platform:&str,expected:usize,lock:Vec<u8>) -> Result<(),String> {
    reporter.phase("platformExtracting");
    let stage = tempfile::tempdir_in(root).map_err(crate::error)?;
    let mut tar = Command::new(native_tar()?);
    tar.current_dir(root).arg("-xzf").arg(archive.strip_prefix(root).map_err(|_|INVALID)?)
        .arg("-C").arg(stage.path().file_name().ok_or(INVALID)?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        tar.creation_flags(0x08000000);
    }
    run(tar,Duration::from_secs(300),"解压已校验的平台依赖").await?;
    // The previous tree, if present, is a disposable copy in this candidate.
    let modules=package.join("node_modules");
    if modules.exists() { fs::remove_dir_all(&modules).map_err(crate::error)?; }
    fs::rename(stage.path().join("node_modules"),&modules).map_err(crate::error)?;
    let cpu=platform.split_once('-').ok_or(INVALID)?.1.to_owned();
    let pkg=package.to_owned();
    if !tokio::task::spawn_blocking(move || {
        let Ok(graph)=serde_json::from_slice::<Value>(&lock) else {return false};
        let paths=dependency_paths_for(&graph,&cpu);
        paths.len()==expected && count_manifests(&pkg,&paths)==expected
            && matches_locked_modules_for(&pkg,&graph,&cpu)
    }).await.unwrap_or(false) { return Err(INVALID.into()); }
    reporter.seed_event("platformVerified");
    let native = prebuild::Prebuild::from_pack(root,node,home,package,stage.path(),reporter).await?;
    let manifest=package.join("package.json");
    let original=fs::read(&manifest).map_err(crate::error)?;
    let mut pkg:Value=serde_json::from_slice(&original).map_err(|_|INVALID)?;
    if let Some(scripts)=pkg.get_mut("scripts").and_then(Value::as_object_mut) { scripts.remove("prepare"); }
    if let Some(obj)=pkg.as_object_mut() { obj.remove("devDependencies"); }
    fs::write(&manifest,serde_json::to_vec(&pkg).map_err(crate::error)?).map_err(crate::error)?;
    if let Some(p)=reporter.0.lock().unwrap_or_else(|e|e.into_inner()).as_mut() {
        p.install_mode=Some("platformRebuild");
        InstallReporter::made_progress(p);
    }
    reporter.seed_event("platformRebuild");
    native.finish(node,home,package,reporter,started).await?;
    fs::write(manifest,original).map_err(crate::error)?;
    if !probe_native(node,package).await {return Err("平台依赖原生模块加载失败，已保留原安装。".into());}
    reporter.seed_event("platformReady");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn index_is_bound_to_signed_lock_release_and_actual_node() {
        let mut platforms=serde_json::json!({});
        for t in TARGETS {
            platforms[t]=serde_json::json!({"sha256":"a".repeat(64),"size":123,"packages":2,"sqliteAbis":["127"]});
        }
        let mut index=serde_json::json!({"version":"1","schema":1,"lockSha256":hex(&Sha256::digest(b"lock")),"platforms":platforms});
        let check=|i:&Value,v:&str,l:&[u8]|descriptor(i.to_string().as_bytes(),l,v,"darwin-arm64").is_ok();
        assert!(check(&index,"1",b"lock"));
        assert!(!check(&index,"2",b"lock"));
        assert!(!check(&index,"1",b"different"));
        index["platforms"]["darwin-arm64"]["size"]=serde_json::json!(MAX+1);
        assert!(!check(&index,"1",b"lock"));
        assert_eq!(target("win32-arm64-137"),Some("win32-arm64"));
        assert_eq!(target("darwin-x64-127"),Some("darwin-x64"));
        assert_eq!(target("darwin-x64-../"),None);
        let tmp=tempfile::NamedTempFile::new().unwrap();
        fs::write(tmp.path(),b"abc").unwrap();
        assert!(valid_file(tmp.path(),3,&hex(&Sha256::digest(b"abc"))));
        assert!(!valid_file(tmp.path(),3,&hex(&Sha256::digest(b"bad"))));
    }

    // Use real system tar, npm, and the ABI-pinned SQLite binary. The first
    // step obtains the fixture. Only files in the archive can satisfy restore.
    #[cfg(any(target_os="macos",windows))]
    #[test]
    fn restores_native_pack_without_registry_or_prebuild_fallback() {
        if env::var("GITHUB_ACTIONS").as_deref()!=Ok("true") { return; }
        tauri::async_runtime::block_on(async {
            let dir=tempfile::tempdir().unwrap();
            let root=dir.path();
            let pkg=root.join("candidate");
            let files=root.join("fixture");
            let sqlite=files.join("node_modules/better-sqlite3");
            fs::create_dir_all(&sqlite).unwrap();
            fs::create_dir_all(root.join("npm-seeds/npm-cache")).unwrap();
            fs::create_dir(&pkg).unwrap();
            fs::write(root.join("active.json"),b"old").unwrap();
            let manifest=serde_json::json!({
                "name":"platform-test","version":"1.0.0","dependencies":{"better-sqlite3":"12.11.1"},
                "scripts":{"postinstall":"node marker.cjs"}
            }).to_string();
            let lock=serde_json::json!({"lockfileVersion":3,"packages":{
                "":{"name":"platform-test","version":"1.0.0","dependencies":{"better-sqlite3":"12.11.1"}},
                "node_modules/better-sqlite3":{"version":"12.11.1","hasInstallScript":true}
            }}).to_string().into_bytes();
            fs::write(pkg.join("package.json"),&manifest).unwrap();
            fs::write(pkg.join("npm-shrinkwrap.json"),&lock).unwrap();
            fs::write(pkg.join("marker.cjs"),"require('fs').writeFileSync('rebuilt','ok')").unwrap();
            fs::write(sqlite.join("package.json"),serde_json::json!({
                "name":"better-sqlite3","version":"12.11.1",
                "scripts":{"install":"prebuild-install || node-gyp rebuild --release"}
            }).to_string()).unwrap();
            fs::write(sqlite.join("index.js"),
                "require('./build/Release/better_sqlite3.node'); module.exports=class {close(){}}").unwrap();
            let (node,_,_)=installation_runtime(root).await.unwrap();
            let identity=node_identity(&node).await.unwrap();
            let platform=target(&identity).unwrap();
            let reporter=InstallReporter::default();
            reporter.begin("fixture".into(),"1".into());
            let prepared=prebuild::Prebuild::prepare(root,&node,root,&pkg,true,&reporter).await.unwrap().unwrap();
            drop(prepared);
            fs::rename(root.join("native-prebuilds"),files.join("prebuilds")).unwrap();
            let archive=root.join("fixture.tgz");
            let mut tar=Command::new(native_tar().unwrap());
            tar.current_dir(root).args(["-czf","fixture.tgz","-C","fixture","node_modules","prebuilds"]);
            run(tar,Duration::from_secs(30),"打包测试依赖").await.unwrap();
            fs::remove_dir_all(&files).unwrap();
            reporter.begin("offline".into(),"1".into());
            let bad=restore_archive(root,&pkg,&node,root,&reporter,Instant::now(),&archive,platform,2,lock.clone()).await;
            assert!(bad.is_err());
            assert!(!pkg.join("rebuilt").exists());
            restore_archive(root,&pkg,&node,root,&reporter,Instant::now(),&archive,platform,1,lock).await.unwrap();
            assert_eq!(fs::read(pkg.join("rebuilt")).unwrap(),b"ok");
            assert_eq!(fs::read_to_string(pkg.join("package.json")).unwrap(),manifest);
            assert_eq!(fs::read(root.join("active.json")).unwrap(),b"old");
            let status=reporter.snapshot().unwrap();
            assert_eq!(status.seed_status,Some("platformReady"));
            assert_eq!(status.npm_fetches,0);
            assert!(!root.join("native-prebuilds").exists());
        });
    }
}
