//! Compatibility for the already issued CloudCLI 1.37.12.25. Its production
//! shrinkwrap retained three optional parents but omitted their platform leaves.
//! Metadata is pinned in the app and checked against the original npm registry
//! (esbuild 0.25.8, rollup 4.45.1 and oxlint-tsgolint 7.0.2001). No registry
//! lookup or version resolution is allowed during repair.
use serde_json::Value;
use sha2::{Digest, Sha256};

const ORIGINAL: &str = "2e6f6a0e7d0a53eeddbdb0ab665504e5bacbde894488cbbd192d4e2281b6d892";
const PLATFORMS: &str = include_str!("platforms-1.37.12.25.json");
const INVALID: &str = "工作台平台依赖与发行锁不匹配，已停止安装。";

pub(super) fn restore(original: &[u8], lock: &mut Value) -> Result<bool, String> {
    // Check bytes before cache substitution. Don't patch another release or
    // an unrelated lock mismatch, even when it has the same version number.
    if lock["version"] != "1.37.12.25"
        || Sha256::digest(original)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            != ORIGINAL
    {
        return Ok(false);
    }
    add_platforms(lock)?;
    Ok(true)
}

fn add_platforms(lock: &mut Value) -> Result<(), String> {
    let packages = lock["packages"].as_object_mut().ok_or(INVALID)?;
    let pins: serde_json::Map<String, Value> =
        serde_json::from_str(PLATFORMS).map_err(|_| INVALID)?;
    for (name, item) in &pins {
        let parent = match name.split('/').next() {
            Some("@esbuild") => "node_modules/esbuild",
            Some("@rollup") => "node_modules/rollup",
            Some("@oxlint-tsgolint") => "node_modules/oxlint-tsgolint",
            _ => return Err(INVALID.into()),
        };
        let version = packages.get(parent).ok_or(INVALID)?["optionalDependencies"][name].as_str();
        if version.is_none()
            || version != item["version"].as_str()
            || packages.contains_key(&format!("node_modules/{name}"))
        {
            return Err(INVALID.into());
        }
    }
    packages.extend(
        pins.into_iter()
            .map(|(name, item)| (format!("node_modules/{name}"), item)),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_exact_lock_can_be_repaired_and_existing_entries_cannot_be_replaced() {
        let mut lock = json!({"version":"1.37.12.25","packages":{}});
        assert!(!restore(b"another build", &mut lock).unwrap());
        assert!(add_platforms(&mut lock).is_err());
        let pins: Value = serde_json::from_str(PLATFORMS).unwrap();
        assert_eq!(pins.as_object().unwrap().len(), 52);
        for (name, item) in pins.as_object().unwrap() {
            let parent = format!(
                "node_modules/{}",
                name.split('/').next().unwrap().trim_start_matches('@')
            );
            lock["packages"][&parent]["optionalDependencies"][name] = item["version"].clone();
            assert_eq!(item["optional"], true);
            assert!(item["integrity"].as_str().unwrap().starts_with("sha512-"));
            assert!(item["resolved"]
                .as_str()
                .unwrap()
                .starts_with("https://registry.npmjs.org/"));
        }
        let mut wrong = lock.clone();
        wrong["packages"]["node_modules/esbuild"]["optionalDependencies"]["@esbuild/darwin-x64"] =
            json!("0.0.0");
        let before = wrong.clone();
        assert!(add_platforms(&mut wrong).is_err());
        assert_eq!(wrong, before);
        add_platforms(&mut lock).unwrap();
        assert_eq!(
            lock["packages"]["node_modules/@esbuild/darwin-x64"]["version"],
            "0.25.8"
        );
        assert_eq!(lock["packages"].as_object().unwrap().len(), 55);
        assert!(add_platforms(&mut lock).is_err());
    }
}
