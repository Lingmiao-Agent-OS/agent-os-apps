//! Local CloudCLI reuse is an optimization. The new version always has its own files.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{env, fs, io::{self, Read, Write}, path::Path};

const STAMP: &str = "installed-tree-v1.json";

fn ordinary(meta: &fs::Metadata) -> bool {
    #[cfg(windows)] {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))] { let _ = meta; true }
}

fn real_directory(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir() && ordinary(&m))
}

pub fn clear(root: &Path) -> Result<(), String> {
    fs::create_dir_all(root).map_err(crate::error)?;
    let lock = fs::OpenOptions::new().create(true).write(true).truncate(false)
        .open(root.join("install.lock")).map_err(crate::error)?;
    lock.try_lock().map_err(|_| "正在安装 CloudCLI，请完成后再清理")?;
    let native = root.join("native-prebuilds");
    if native.symlink_metadata().is_ok() {
        if !real_directory(&native) { return Err("原生模块缓存目录异常，未清理".into()); }
        fs::remove_dir_all(native).map_err(crate::error)?;
    }
    let dir = root.join("npm-seeds");
    if dir.symlink_metadata().is_ok() {
        if !real_directory(&dir) { return Err("依赖缓存目录异常，未清理".into()); }
        fs::remove_dir_all(&dir).map_err(crate::error)?;
    }
    // Once cleared, isolate future installs from the user's shared npm cache.
    fs::create_dir(&dir).map_err(crate::error)?;
    fs::create_dir(dir.join("npm-cache")).map_err(crate::error)
}

pub fn local_cache(root: &Path) -> Option<std::path::PathBuf> {
    let dir = root.join("npm-seeds");
    let path = dir.join("npm-cache");
    (real_directory(&dir) && real_directory(&path)).then_some(path)
}

pub fn key(package: &Path, runtime: &str, npm: &str) -> Option<String> {
    let read = |name: &str| serde_json::from_slice::<Value>(&fs::read(package.join(name)).ok()?).ok();
    let mut lock = read("npm-shrinkwrap.json")?;
    let mut manifest = read("package.json")?;
    let packages = lock.get("packages")?.as_object()?;
    if packages.len() < 2 || !packages.contains_key("") || packages.iter().any(|(k, v)|
        !k.is_empty() && (v["link"] == true || v["resolved"].as_str().is_some_and(|s| s.starts_with("file:")))) {
        return None;
    }
    // Only the app's version is allowed to differ, never a dependency's version.
    lock.as_object_mut()?.remove("version");
    lock["packages"][""].as_object_mut()?.remove("version");
    manifest.as_object_mut()?.remove("version");
    manifest.as_object_mut()?.remove("files");
    let postinstall = match manifest["scripts"]["postinstall"].as_str() {
        Some("node scripts/fix-node-pty.js") => Some(hex(&Sha256::digest(fs::read(package.join("scripts/fix-node-pty.js")).ok()?))),
        Some(_) => return None,
        None => None,
    };
    if ["preinstall","install","prepublish","preprepare","postprepare"].iter().any(|name|manifest["scripts"][*name].is_string()) { return None; }
    let mut input = json!([postinstall,env::consts::OS, env::consts::ARCH, runtime, npm, manifest, lock]);
    let index="scripts/release/platform-index.json";
    if package.join(index).try_exists().ok()? {
        // Keep upgrades with identical payloads reusable. Unindexed legacy trees cannot qualify.
        let platform=runtime.split_once('-')?.1.rsplit_once('-')?.0;
        let meta=read(index)?;
        input.as_array_mut()?.push(json!([meta["schema"],meta["platforms"][platform]["sha256"].as_str()?]));
    }
    Some(hex(&Sha256::digest(serde_json::to_vec(&input).ok()?)))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

// Never link writable files across versions. On macOS fs::copy can use APFS clones.
// Reject external links and special files. Hash the actual destination before use.
fn tree(dir: &Path, dest: Option<&Path>, depth: usize, hash: &mut Sha256, buf: &mut [u8]) -> io::Result<()> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    if depth > 96 || !real_directory(dir) { return Err(invalid()); }
    if let Some(dst) = dest { fs::create_dir(dst)?; }
    let mut entries = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let src = entry.path();
        let dst = dest.map(|d| d.join(entry.file_name()));
        let meta = src.symlink_metadata()?;
        if !ordinary(&meta) { return Err(invalid()); }
        field(hash, entry.file_name().to_str().ok_or_else(invalid)?.as_bytes());
        if meta.is_dir() {
            hash.update(b"D");
            tree(&src, dst.as_deref(), depth+1, hash, buf)?;
        } else if meta.is_file() {
            hash.update(b"F");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                hash.update(meta.permissions().mode().to_le_bytes());
            }
            if let Some(target) = &dst { fs::copy(&src, target)?; }
            let mut file = fs::File::open(dst.as_ref().unwrap_or(&src))?;
            let mut digest = Sha256::new();
            loop {
                let n = file.read(buf)?;
                if n == 0 { break; }
                digest.update(&buf[..n]);
            }
            hash.update(digest.finalize());
        } else {
            #[cfg(unix)]
            {
                use std::path::Component;
                if !meta.is_symlink() { return Err(invalid()); }
                let link = fs::read_link(&src)?;
                let mut level = depth;
                for c in link.components() {
                    match c {
                        Component::Normal(_) => level += 1,
                        Component::ParentDir if level > 0 => level -= 1,
                        Component::CurDir => (),
                        _ => return Err(invalid()),
                    }
                }
                hash.update(b"L");
                field(hash, link.to_str().ok_or_else(invalid)?.as_bytes());
                if let Some(target) = dst { std::os::unix::fs::symlink(link, target)?; }
            }
            #[cfg(not(unix))]
            return Err(invalid());
        }
    }
    hash.update(b"E");
    Ok(())
}

pub fn remember(root: &Path, package: &Path, directory: &str, key: &str) -> Option<()> {
    let cache = root.join("npm-seeds");
    fs::create_dir_all(&cache).ok()?;
    if !real_directory(&cache) { return None; }
    let mut digest = Sha256::new();
    tree(&package.join("node_modules"), None, 0, &mut digest, &mut vec![0; 65536]).ok()?;
    let record = json!({"directory":directory,"key":key,"digest":hex(&digest.finalize())});
    let mut file = tempfile::NamedTempFile::new_in(&cache).ok()?;
    file.write_all(&serde_json::to_vec(&record).ok()?).ok()?;
    file.persist(cache.join(STAMP)).ok()?;
    Some(())
}

#[cfg(test)]
pub fn restore(root: &Path, old: &Path, directory: &str, package: &Path, key: &str) -> Option<()> {
    match stage_existing(root,old,directory,package,key,false) {
        Some(Reuse::Exact) => Some(()),
        _ => None,
    }
}

#[derive(Debug,PartialEq)]
pub enum Reuse { Exact, Inspect }

// An unstamped tree is only accepted from a managed previous installation.
// A broken record or a digest mismatch must never downgrade to legacy migration.
pub fn stage_existing(root: &Path, old: &Path, directory: &str, package: &Path, key: &str, migrate: bool) -> Option<Reuse> {
    let cache = root.join("npm-seeds");
    if !real_directory(&old.join("node_modules")) { return None; }
    let record = match fs::read(cache.join(STAMP)) {
        Ok(bytes) => {
            let data: Value = serde_json::from_slice(&bytes).ok()?;
            if !real_directory(&cache) || data["directory"]!=directory || (!migrate && data["key"]!=key) { return None; }
            Some(data)
        }
        Err(e) if e.kind()==io::ErrorKind::NotFound && migrate && local_cache(root).is_none() => None,
        _ => return None,
    };
    let temp = tempfile::tempdir_in(package).ok()?;
    let target = temp.path().join("node_modules");
    let mut digest = Sha256::new();
    tree(&old.join("node_modules"), Some(&target), 0, &mut digest, &mut vec![0; 65536]).ok()?;
    let mut kind = Reuse::Inspect;
    if let Some(record) = record {
        if record["digest"] != hex(&digest.finalize()) { return None; }
        if record["key"]==key { kind=Reuse::Exact; }
    }
    fs::rename(target, package.join("node_modules")).ok()?;
    Some(kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_copy_integrity_and_clear() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let old = root.join("old");
        let new = root.join("new");
        fs::create_dir_all(old.join("node_modules/pkg")).unwrap();
        fs::create_dir(&new).unwrap();
        let file = old.join("node_modules/pkg/index.js");
        fs::write(&file, b"a").unwrap();
        remember(root, &old, "old", "key").unwrap();
        assert!(restore(root,&old,"old",&new,"different").is_none());
        restore(root,&old,"old",&new,"key").unwrap();
        fs::write(new.join("node_modules/pkg/index.js"), b"b").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"a");
        fs::remove_dir_all(new.join("node_modules")).unwrap();
        fs::write(&file,b"c").unwrap();
        assert!(restore(root,&old,"old",&new,"key").is_none());
        assert!(!new.join("node_modules").exists());
        let lock = fs::File::create(root.join("install.lock")).unwrap();
        lock.try_lock().unwrap();
        assert!(clear(root).is_err());
        drop(lock);
        clear(root).unwrap();
        assert!(local_cache(root).is_some());
        assert!(!root.join("npm-seeds").join(STAMP).exists());
        assert!(file.is_file());
    }

    #[test]
    fn only_root_version_may_change() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = tmp.path();
        let make = |v: &str, dep: &str, node: &str| {
            fs::write(pkg.join("package.json"),json!({"version":v}).to_string()).unwrap();
            fs::write(pkg.join("npm-shrinkwrap.json"), json!({"version":v,"packages":{
                "":{"version":v},"node_modules/a":{"version":dep}
            }}).to_string()).unwrap();
            key(pkg,node,"10").unwrap()
        };
        let k = make("1","1","22");
        assert_eq!(k,make("2","1","22"));
        assert_ne!(k,make("2","2","22"));
        assert_ne!(k,make("2","1","24"));
    }
}

#[cfg(test)]
#[test]
fn inspect_legacy_only_before_explicit_clear() {
    let tmp=tempfile::tempdir().unwrap();
    let root=tmp.path();
    let old=root.join("old");
    let dst=root.join("new");
    fs::create_dir_all(old.join("node_modules/pkg")).unwrap();
    fs::create_dir(&dst).unwrap();
    assert_eq!(stage_existing(root,&old,"old",&dst,"new",true),Some(Reuse::Inspect));
    fs::remove_dir_all(dst.join("node_modules")).unwrap();
    clear(root).unwrap();
    assert!(stage_existing(root,&old,"old",&dst,"new",true).is_none());
}
