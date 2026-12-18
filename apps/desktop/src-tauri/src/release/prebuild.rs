//! CloudCLI 原生依赖。只处理候选目录，用户 npm 缓存只读。
use super::*;

const HELPER: &str = concat!(include_str!("../native_prebuild.cjs"), "\nmain(process.argv.slice(1))");
const COMPONENT: &str = "better-sqlite3";
const MANIFEST: &str = "node_modules/better-sqlite3/package.json";

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
enum State {
    Skip,
    Deferred,
    Cached,
    Download { version: String, asset: String, sha256: String },
    Staged,
    Unsupported,
    Lock,
    Integrity,
    Failed,
}

pub(super) struct Prebuild {
    stage: tempfile::TempDir,
    cache: PathBuf,
    deferred: bool,
}

fn npm_caches(home: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for key in ["npm_config_cache", "NPM_CONFIG_CACHE"] {
        if let Some(dir) = env::var_os(key).map(PathBuf::from).filter(|p| p.is_absolute()) {
            paths.push(dir);
        }
    }
    #[cfg(windows)]
    for key in ["LOCALAPPDATA", "APPDATA"] {
        if let Some(dir) = env::var_os(key).map(PathBuf::from).filter(|p| p.is_absolute()) {
            paths.push(dir.join("npm-cache"));
        }
    }
    paths.push(home.join(".npm"));
    paths.dedup();
    paths
}

impl Prebuild {
    async fn inspect(&self, node: &Path, home: &Path, package: &Path, mode: &str) -> Result<State, String> {
        let mut cmd = isolated_node(node, self.stage.path())?;
        cmd.args(["--input-type=commonjs", "-e", HELPER, "--", mode])
            .arg(package).arg(&self.cache).arg(self.stage.path());
        if mode == "stage" {
            cmd.arg(native_tar()?);
        } else if !self.cache.parent().is_some_and(|base|crate::dependency_cache::local_cache(base).is_some()) {
            cmd.args(npm_caches(home));
        }
        let output = run(cmd, Duration::from_secs(25), "核对 SQLite 预编译包").await
            .map_err(|_| "无法运行 SQLite 预编译包检查，请检查 Node.js 后重试。")?;
        let state: State = serde_json::from_str(&output).map_err(|_| "SQLite 预编译包检查返回无效结果")?;
        match state {
            State::Unsupported => Err("当前 better-sqlite3 版本、Node ABI 或系统架构没有可信的预编译包。请更新灵妙或使用支持的 Node.js 版本。".into()),
            State::Lock => Err("better-sqlite3 依赖锁或安装脚本与受支持的版本不符，请检查 CloudCLI 发行包。".into()),
            State::Integrity => Err("SQLite 预编译包 SHA-256 校验失败，请重试安装。".into()),
            State::Failed => Err("无法准备或加载 SQLite 预编译包，请检查运行环境后重试。".into()),
            other => Ok(other),
        }
    }

    async fn obtain(&self, state: State, reporter: &InstallReporter) -> Result<(), String> {
        let (version, asset, sha256) = match state {
            State::Cached => {
                reporter.native_event("nativeCacheHit");
                return Ok(());
            }
            State::Download { version, asset, sha256 } => (version, asset, sha256),
            _ => return Err("SQLite 预编译包检查状态无效".into()),
        };
        if !valid_asset(&version, &asset, &sha256) {
            return Err("SQLite 预编译包清单无效".into());
        }
        let relative = format!("better-sqlite3/v{version}/{asset}");
        let official = format!("https://github.com/WiseLibs/better-sqlite3/releases/download/v{version}/{asset}");
        let archive = self.stage.path().join(&asset);
        reporter.phase("nativeDownloading");
        for attempt in 0..2 {
            match fetch_pinned_dependency(COMPONENT, &relative, "github.com", &official,
                &asset, &sha256, &archive, Some(reporter)).await {
                Ok(()) => break,
                Err(_) if attempt == 0 => reporter.native_event("nativeRetry"),
                Err(error) => return Err(format!("SQLite 预编译包未就绪，已停止安装。{error}。请重试安装。")),
            }
        }
        // 仅替换本应用同版本的损坏副本。临时目录中仍保留本次验证用的独立文件。
        if publish_cache(&self.cache, &asset, &archive).is_err() {
            reporter.native_event("nativeCacheSkipped");
        }
        reporter.native_event("nativeVerified");
        Ok(())
    }

    pub(super) async fn from_pack(root:&Path, node:&Path, home:&Path, package:&Path,
        unpacked:&Path, reporter:&InstallReporter) -> Result<Self,String> {
        let mut plan=Self {
            stage:tempfile::tempdir_in(root).map_err(crate::error)?,
            cache:unpacked.join("prebuilds"),
            deferred:false,
        };
        reporter.phase("nativeChecking");
        // The local helper independently pins the exact runtime ABI and SHA-256.
        let mut state=plan.inspect(node,home,package,"locked").await?;
        if matches!(state,State::Download{..}) {
            plan.cache=root.join("native-prebuilds");
            state=plan.inspect(node,home,package,"locked").await?;
        }
        plan.obtain(state,reporter).await?;
        Ok(plan)
    }

    pub(super) async fn prepare(root: &Path, node: &Path, home: &Path, package: &Path,
        locked: bool, reporter: &InstallReporter) -> Result<Option<Self>, String> {
        // 只有开发者显式允许时，才沿用依赖自己的本地编译回退。
        if env::var("LINGMIAO_CLOUDCLI_ALLOW_SOURCE_BUILD").as_deref() == Ok("1") {
            crate::diagnostics::note("native-prebuild", "source-build-enabled");
            return Ok(None);
        }
        let mut plan = Self {
            stage: tempfile::tempdir_in(root).map_err(crate::error)?,
            cache: root.join("native-prebuilds"),
            deferred: false,
        };
        reporter.phase("nativeChecking");
        let mode = if locked { "locked" } else { "legacy" };
        match plan.inspect(node, home, package, mode).await? {
            State::Skip => return Ok(None),
            State::Deferred => plan.deferred = true,
            state => plan.obtain(state, reporter).await?,
        }
        Ok(Some(plan))
    }

    pub(super) async fn finish(&self, node: &Path, home: &Path, package: &Path,
        reporter: &InstallReporter, started: Instant) -> Result<(), String> {
        if self.deferred {
            reporter.phase("nativeChecking");
            let state = self.inspect(node, home, package, "installed").await?;
            self.obtain(state, reporter).await?;
        }
        reporter.phase("nativeVerifying");
        let manifest = package.join(MANIFEST);
        let original = fs::read(&manifest).map_err(|_| "缺少 better-sqlite3 安装清单")?;
        if !matches!(self.inspect(node, home, package, "stage").await?, State::Staged) {
            return Err("SQLite 预编译包加载失败".into());
        }
        // npm rebuild 补跑因 --ignore-scripts 推迟的生命周期。SQLite 只做本地加载验证。
        let mut npm = npm_command(node, home)?;
        npm.current_dir(package)
            .env("npm_config_build_from_source", "false")
            .args(["rebuild", "--global=false", "--offline", "--no-audit", "--no-fund",
                "--loglevel=info", "--foreground-scripts", "--prefix"])
            .arg(package);
        reporter.phase("dependencies");
        let remaining = DEPENDENCY_MAX.saturating_sub(started.elapsed());
        if remaining.is_zero() { return Err("npm 安装超时，已保留下载缓存，请重试。".into()); }
        if let Err(e) = run_install(npm, remaining, reporter, "完成 CloudCLI 依赖安装").await {
            if let Some(code)=reporter.snapshot().and_then(|p|p.npm_error_code) { crate::diagnostics::npm_failure(Some(code)); }
            return Err(e);
        }
        fs::write(manifest, original).map_err(crate::error)
    }
}

fn valid_asset(version: &str, asset: &str, sha256: &str) -> bool {
    version.split('.').count() == 3 && version_parts(version).is_some()
        && asset.starts_with(&format!("better-sqlite3-v{version}-node-v")) && asset.ends_with(".tar.gz")
        && asset.len() < 100 && asset.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'))
        && sha256.len() == 64 && sha256.bytes().all(|c| c.is_ascii_hexdigit())
}

fn publish_cache(cache: &Path, asset: &str, archive: &Path) -> std::io::Result<()> {
    fs::create_dir_all(cache)?;
    if !fs::symlink_metadata(cache)?.is_dir() {
        return Err(std::io::Error::other("缓存目录无效"));
    }
    let mut tmp = tempfile::NamedTempFile::new_in(cache)?;
    std::io::copy(&mut fs::File::open(archive)?, &mut tmp)?;
    tmp.as_file().sync_all()?;
    tmp.persist(cache.join(asset)).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_publication_is_atomic_and_separate_from_npm() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("native-prebuilds");
        let name = "better-sqlite3-v12.11.1-node-v137-win32-x64.tar.gz";
        let archive = dir.path().join("download");
        fs::create_dir(&cache).unwrap();
        fs::write(cache.join(name), b"damaged").unwrap();
        assert!(publish_cache(&cache, name, &archive).is_err());
        assert_eq!(fs::read(cache.join(name)).unwrap(), b"damaged");
        fs::write(&archive, b"verified").unwrap();
        publish_cache(&cache, name, &archive).unwrap();
        assert_eq!(fs::read(cache.join(name)).unwrap(), b"verified");
        assert_eq!(fs::read(&archive).unwrap(), b"verified");
        assert_eq!(fs::read_dir(cache).unwrap().count(), 1);
    }

    #[test]
    fn refuses_untrusted_paths_or_missing_digests() {
        let asset = "better-sqlite3-v12.11.1-node-v137-win32-x64.tar.gz";
        let digest = "a".repeat(64);
        assert!(valid_asset("12.11.1", asset, &digest));
        assert!(!valid_asset("12.11.1", asset, ""));
        assert!(!valid_asset("12.11.2", asset, &digest));
        assert!(!valid_asset("12.11.1", &asset.replace("win32", "../win32"), &digest));
        assert!(!valid_asset("12.11.1", &asset.replace("win32", "?token=x"), &digest));
    }

    #[test]
    fn unsupported_dependency_stops_before_scripts_and_activation() {
        if env::var("LINGMIAO_CLOUDCLI_ALLOW_SOURCE_BUILD").as_deref() == Ok("1") { return; }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let pkg = root.join("package");
        fs::create_dir(&pkg).unwrap();
        fs::write(root.join("active.json"), b"prior").unwrap();
        fs::write(pkg.join("package.json"), r#"{"dependencies":{"better-sqlite3":"99.0.0"}}"#).unwrap();
        fs::write(pkg.join("npm-shrinkwrap.json"), r#"{"packages":{"node_modules/better-sqlite3":{"version":"99.0.0"}}}"#).unwrap();
        tauri::async_runtime::block_on(async {
            let (node, _) = detected_node(root).await.map_err(|s| s.into_error()).unwrap();
            let reporter = InstallReporter::default();
            reporter.begin("offline".into(), "1".into());
            for locked in [true, false] {
                let result = Prebuild::prepare(root, &node, root, &pkg, locked, &reporter).await;
                assert!(result.err().unwrap().contains("没有可信的预编译包"));
            }
        });
        assert!(!pkg.join("node_modules").exists());
        assert_eq!(fs::read(root.join("active.json")).unwrap(), b"prior");
    }
}
