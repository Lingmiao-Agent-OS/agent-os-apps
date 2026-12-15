// P0 only: a separate, human-operated Chromium App Mode window.
// It deliberately has no CDP listener, WebView bridge, or automatic login.
use serde::{Deserialize, Serialize};
use std::{fs, path::{Path, PathBuf}};

pub const URL: &str = "https://chatgpt.com/";
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    schema_version: u32,
    browser_path: PathBuf,
    browser_version: String,
    platform: String,
    arch: String,
    kind: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserStatus {
    state: &'static str,
    message: String,
}

fn manifest(home: &Path) -> Result<Manifest, String> {
    let path = home.join(".lingmiao/browser-runtime-v1.json");
    let info = fs::symlink_metadata(&path).map_err(|_| "未发现 Harness Chromium 运行时记录，请先运行 Harness export-browser-runtime.mjs。")?;
    if !info.is_file() || info.len() > 16384 { return Err("运行时记录无效".into()); }
    let value: Manifest = serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?).map_err(|_| "运行时记录格式无效")?;
    if value.schema_version != 1 || value.kind != "full-chromium" || value.platform != "darwin"
        || value.arch != std::env::consts::ARCH || value.browser_version.is_empty() {
        return Err("运行时不符合 macOS 原生架构的完整 Chromium 要求".into());
    }
    Ok(value)
}

fn eligible_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    path.is_absolute() && !s.to_ascii_lowercase().contains("headless") &&
        (s.ends_with("/Chromium.app/Contents/MacOS/Chromium") ||
         s.ends_with("/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"))
}

fn arguments(profile: &Path, login_mode: bool) -> Vec<std::ffi::OsString> {
    let mut profile_flag = std::ffi::OsString::from("--user-data-dir=");
    profile_flag.push(profile);
    let entry = if login_mode { URL.to_owned() } else { format!("--app={URL}") };
    vec![profile_flag, entry.into(), "--no-first-run".into(),
        "--no-default-browser-check".into(), "--disable-background-mode".into()]
}

// The browser owns its own singleton. A recognized, local symlink whose
// owner is definitely gone may be recovered by Chromium itself. Unknown,
// foreign-host, inaccessible or live locks remain fail-closed.
#[cfg(target_os = "macos")]
fn hostname() -> Option<String> {
    let mut bytes = [0u8; 256];
    if unsafe { libc::gethostname(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 {
        return None;
    }
    let end = bytes.iter().position(|&byte| byte == 0)?;
    String::from_utf8(bytes[..end].to_vec()).ok()
}

#[cfg(target_os = "macos")]
fn profile_lock_blocks_launch(profile: &Path) -> bool {
    let lock = profile.join("SingletonLock");
    let info = match fs::symlink_metadata(&lock) {
        Ok(info) => info,
        Err(err) => return err.kind() != std::io::ErrorKind::NotFound,
    };
    if !info.file_type().is_symlink() { return true; }
    let target = match fs::read_link(&lock) {
        Ok(target) => target,
        Err(_) => return true,
    };
    let Some((host, pid)) = target.to_str().and_then(|s| s.rsplit_once('-')) else { return true; };
    let Ok(pid) = pid.parse::<libc::pid_t>() else { return true; };
    if pid <= 0 || hostname().as_deref() != Some(host) { return true; }
    if unsafe { libc::kill(pid, 0) } == 0 { return true; }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

// Launch the actual macOS application bundle through LaunchServices, not
// as a child executable of the Tauri process. Keep the exact running-app
// identity returned by AppKit. Never adopt a browser by name or PID alone.
#[cfg(target_os = "macos")]
type NativeApplication = objc2::rc::Retained<objc2_app_kit::NSRunningApplication>;
#[cfg(target_os = "macos")]
type LaunchResult = Result<NativeApplication, String>;
#[cfg(target_os = "macos")]
type LaunchReceiver = std::sync::mpsc::Receiver<LaunchResult>;

#[cfg(target_os = "macos")]
fn bundle_path(executable: &Path) -> Result<&Path, String> {
    if !eligible_path(executable) { return Err("Chromium 应用路径无效".into()); }
    executable.parent().and_then(Path::parent).and_then(Path::parent)
        .ok_or_else(|| "Chromium 应用包路径无效".into())
}

#[cfg(target_os = "macos")]
fn request_launch(executable: &Path, profile: &Path, login_mode: bool) -> Result<LaunchReceiver, String> {
    use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
    use objc2_foundation::{NSArray, NSError, NSString, NSURL};
    let bundle = bundle_path(executable)?;
    let bundle = bundle.to_str().ok_or("Chromium 应用路径无法传递给 macOS")?;
    let args = arguments(profile, login_mode);
    let args = args.iter().map(|arg| arg.to_str().map(NSString::from_str)
        .ok_or_else(|| "Chromium 启动参数包含无法传递给 macOS 的字符".to_owned()))
        .collect::<Result<Vec<_>, _>>()?;
    let (sender, receiver) = std::sync::mpsc::channel::<LaunchResult>();
    objc2::rc::autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(bundle));
        let config = NSWorkspaceOpenConfiguration::configuration();
        config.setCreatesNewApplicationInstance(true);
        config.setAllowsRunningApplicationSubstitution(false);
        config.setActivates(true);
        config.setAddsToRecentItems(false);
        config.setArguments(&NSArray::from_retained_slice(&args));
        let completion = block2::RcBlock::new(move |app: *mut NSRunningApplication, error: *mut NSError| {
            // AppKit supplies a borrowed application object for this callback;
            // retain it before sending it to the managed session.
            let result = match unsafe { objc2::rc::Retained::retain(app) } {
                Some(application) => Ok(application),
                None => {
                    let code = unsafe { error.as_ref() }.map(|e| e.code());
                    Err(format!("macOS 应用启动失败（错误码 {code:?}）"))
                }
            };
            let _ = sender.send(result);
        });
        NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(
            &url, &config, Some(&completion));
    });
    Ok(receiver)
}

#[cfg(target_os = "macos")]
fn exact_application(application: &NativeApplication, executable: &Path) -> bool {
    objc2::rc::autoreleasepool(|_| {
        application.processIdentifier() > 0 && application.executableURL()
            .and_then(|url| url.path())
            .and_then(|path| PathBuf::from(path.to_string()).canonicalize().ok())
            .as_deref() == Some(executable)
    })
}

#[cfg(target_os = "macos")]
fn application_ended(application: &NativeApplication, pid: libc::pid_t) -> bool {
    if application.isTerminated() { return true; }
    // A read-only existence check also works in command-line native tests
    // where the AppKit main run loop may not deliver KVO updates promptly.
    pid > 0 && unsafe { libc::kill(pid, 0) } != 0
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[derive(Default)]
pub struct Browser {
    #[cfg(target_os = "macos")]
    running: Option<Running>,
}

#[cfg(target_os = "macos")]
struct Running {
    application: Option<NativeApplication>,
    pending: Option<LaunchReceiver>,
    executable: PathBuf,
    pid: libc::pid_t,
    login_mode: bool,
    _lock: fs::File,
}

#[cfg(target_os = "macos")]
impl Running {
    fn settle_launch(&mut self, timeout: std::time::Duration) -> Result<bool, String> {
        if self.application.is_some() { return Ok(true); }
        let Some(pending) = self.pending.as_ref() else { return Err("没有待完成的 Chromium 启动请求".into()); };
        let result = match pending.recv_timeout(timeout) {
            Ok(result) => result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return Ok(false),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err("macOS 未返回 Chromium 启动结果".into()),
        };
        self.pending = None;
        let application = result?;
        if !exact_application(&application, &self.executable) {
            return Err("macOS 未返回所请求的 Chromium 实例，不接管其他浏览器".into());
        }
        self.pid = application.processIdentifier();
        self.application = Some(application);
        Ok(true)
    }

    fn ended(&self) -> bool {
        self.application.as_ref().is_some_and(|application| application_ended(application, self.pid))
    }
}

impl Browser {
    #[cfg(target_os = "macos")]
    pub fn open(&mut self, home: &Path, app_data: &Path) -> Result<BrowserStatus, String> {
        self.open_mode(home, app_data, false)
    }

    #[cfg(target_os = "macos")]
    pub fn open_login(&mut self, home: &Path, app_data: &Path) -> Result<BrowserStatus, String> {
        self.open_mode(home, app_data, true)
    }

    #[cfg(target_os = "macos")]
    fn open_mode(&mut self, home: &Path, app_data: &Path, login_mode: bool) -> Result<BrowserStatus, String> {
        use std::{os::unix::{fs::{OpenOptionsExt, PermissionsExt}, io::AsRawFd}, time::Duration};
        let previous_exit = if let Some(current) = self.running.as_mut() {
            match current.settle_launch(Duration::from_secs(1)) {
                Ok(false) => return Ok(BrowserStatus { state: "pending", message: "macOS 正在启动 Chromium，请稍后重试，不会创建第二个窗口。".into() }),
                Err(error) => { self.running = None; return Err(error); }
                Ok(true) => {}
            }
            if current.ended() {
                "上次 Chromium 应用已经退出；系统启动模式不提供浏览器的进程退出码。"
            } else {
                let application = current.application.as_ref().expect("settled native app");
                let activated = objc2::rc::autoreleasepool(|_| {
                    if application.isHidden() { let _ = application.unhide(); }
                    application.activateWithOptions(objc2_app_kit::NSApplicationActivationOptions::ActivateAllWindows)
                });
                if current.login_mode != login_mode {
                    return Err("另一种 Chromium 实验模式正在运行。已尝试将原窗口切回前台，请在其中使用 ⌘Q 完全退出，再打开所需模式；登录资料会保留。".into());
                }
                let message = if activated {
                    "已请求切换至 Chromium 实验窗口；不会创建第二个窗口。"
                } else {
                    "Chromium 实验窗口已运行，请通过 Dock 或系统窗口切换返回；不会创建第二个窗口。"
                };
                return Ok(BrowserStatus { state: "reused", message: message.into() });
            }
        } else {
            ""
        };
        self.running = None;
        let runtime = manifest(home)?;
        if !eligible_path(&runtime.browser_path) { return Err("仅支持 Harness 完整 Chromium / Chrome for Testing，不接受 Headless Shell 或常用浏览器。".into()); }
        let executable = runtime.browser_path.canonicalize().map_err(|_| "Chromium 已被移除，请重新运行 Harness 检测。")?;
        if !eligible_path(&executable) || !executable.is_file() || fs::metadata(&executable).map_err(|e| e.to_string())?.permissions().mode() & 0o111 == 0 {
            return Err("Chromium 可执行文件不可用".into());
        }
        let profile = app_data.join("chatgpt-chromium-poc-profile");
        fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
        if fs::symlink_metadata(&profile).map_err(|e| e.to_string())?.file_type().is_symlink() { return Err("拒绝符号链接 Profile".into()); }
        fs::set_permissions(&profile, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        let lock = fs::OpenOptions::new().read(true).write(true).create(true)
            .mode(0o600).custom_flags(libc::O_NOFOLLOW).open(profile.join("lingmiao-launch.lock")).map_err(|e| e.to_string())?;
        // Serialize independent app instances. Chromium additionally owns its
        // native profile singleton. Never remove its lock or kill unknown PIDs.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("另一个灵妙实例正在使用 Chromium Profile，请先关闭它。".into());
        }
        if profile_lock_blocks_launch(&profile) {
            return Err(format!("{previous_exit} Chromium Profile 仍有浏览器锁，请先正常退出旧 Chromium 进程；不要直接删除锁。"));
        }
        let pending = request_launch(&executable, &profile, login_mode)?;
        self.running = Some(Running { application: None, pending: Some(pending), executable, pid: -1, login_mode, _lock: lock });
        // The launch request is asynchronous. Keep our guard even if macOS
        // hasn't responded by the deadline: repeated clicks cannot launch twice.
        let running = self.running.as_mut().expect("stored launch request");
        match running.settle_launch(Duration::from_secs(10)) {
            Ok(false) => return Ok(BrowserStatus { state: "pending", message: "macOS 正在启动 Chromium，请稍后重试，不会创建第二个窗口。".into() }),
            Err(error) => { self.running = None; return Err(error); }
            Ok(true) => {}
        }
        std::thread::sleep(Duration::from_millis(450));
        if running.ended() {
            self.running = None;
            return Err("macOS 已启动 Chromium，但浏览器立即退出；请检查系统诊断报告。".into());
        }
        let mode = if login_mode { "完整窗口（登录兼容模式）" } else { "独立实验窗口" };
        Ok(BrowserStatus { state: "launched", message: format!("{previous_exit} 已通过 macOS 启动 Chromium {} {mode}；请在窗口中正常登录 ChatGPT。", runtime.browser_version) })
    }

    #[cfg(not(target_os = "macos"))]
    pub fn open(&mut self, _home: &Path, _app_data: &Path) -> Result<BrowserStatus, String> {
        Err("P0 实验暂仅支持 macOS；请使用系统 WebView。".into())
    }

    #[cfg(not(target_os = "macos"))]
    pub fn open_login(&mut self, home: &Path, app_data: &Path) -> Result<BrowserStatus, String> {
        self.open(home, app_data)
    }

    // The regular workspace remains in the original Tauri window. A user
    // explicitly switching back to CloudCLI/WebView can hide our known browser
    // without closing it or changing its persistent profile.
    #[cfg(target_os = "macos")]
    pub fn hide_for_switch(&mut self) -> bool {
        let Some(running) = self.running.as_mut() else { return false; };
        // A pending startup remains locked; do not accidentally control a
        // different browser during a workspace switch.
        if !matches!(running.settle_launch(std::time::Duration::ZERO), Ok(true)) { return false; }
        if running.ended() { self.running = None; return false; }
        let hidden = objc2::rc::autoreleasepool(|_| running.application.as_ref().is_some_and(|application| application.hide()));
        if !hidden { eprintln!("Chromium hide request unavailable; the regular workspace can still be focused."); }
        true
    }
    #[cfg(not(target_os = "macos"))]
    pub fn hide_for_switch(&mut self) -> bool { false }

    #[cfg(target_os = "macos")]
    pub fn shutdown(&mut self) -> bool {
        let Some(running) = self.running.as_mut() else { return true; };
        match running.settle_launch(std::time::Duration::from_secs(2)) {
            Ok(false) => return false,
            Err(_) => { self.running = None; return true; }
            Ok(true) => {}
        }
        if running.ended() { self.running = None; return true; }
        // Send only the platform normal quit request to the exact app returned
        // by LaunchServices. Never send a Unix signal to a recycled PID.
        let sent = objc2::rc::autoreleasepool(|_| running.application.as_ref().is_some_and(|application| application.terminate()));
        for _ in 0..100 {
            if running.ended() { self.running = None; return true; }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        eprintln!("Chromium quit did not complete (AppKit request sent: {sent}); preserving profile.");
        false
    }
    #[cfg(not(target_os = "macos"))]
    pub fn shutdown(&mut self) -> bool { true }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    #[test]
    fn only_full_browser_bundle_is_eligible() {
        assert!(eligible_path(Path::new("/cache/chromium-1200/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing")));
        assert!(eligible_path(Path::new("/cache/chromium-1200/chrome-mac/Chromium.app/Contents/MacOS/Chromium")));
        assert!(!eligible_path(Path::new("/cache/chromium_headless_shell-1/Chromium.app/Contents/MacOS/Chromium")));
        assert!(!eligible_path(Path::new("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")));
        assert!(!eligible_path(Path::new("Chromium.app/Contents/MacOS/Chromium")));
    }
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn unsupported_host_blocks_launch() {
        assert!(Browser::default().open(Path::new("."), Path::new(".")).is_err());
    }

    // Opt-in native test: uses only a CI-provisioned full browser and temporary
    // data, opens the actual HTTPS URL, and never touches a personal profile.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a macOS desktop session and full Chromium"]
    fn native_chromium_app_mode_lifecycle() {
        let exported = PathBuf::from(std::env::var_os("LINGMIAO_POC_MANIFEST").expect("Harness-exported runtime manifest"));
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let data = temp.path().join("data");
        fs::create_dir_all(home.join(".lingmiao")).unwrap();
        // Use the exact output of the released Harness exporter, not a fabricated
        // record tied to a different Playwright version or revision.
        fs::copy(exported, home.join(".lingmiao/browser-runtime-v1.json")).unwrap();
        let runtime = manifest(&home).expect("Harness manifest accepted");
        assert!(eligible_path(&runtime.browser_path));
        let output = std::process::Command::new(&runtime.browser_path).arg("--version")
            .output().expect("read actual browser version");
        assert!(output.status.success());
        let reported = String::from_utf8_lossy(&output.stdout);
        assert!(reported.split_whitespace().any(|word| word == runtime.browser_version),
            "exported Chromium version must match actual binary");
        let mut browser = Browser::default();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let first = browser.open(&home, &data).expect("first native launch");
            println!("native App Mode launched: {}", first.message);
            assert_eq!(first.state, "launched");
            std::thread::sleep(std::time::Duration::from_secs(5));
            assert_eq!(browser.open(&home, &data).expect("repeated open").state, "reused");
            assert!(browser.shutdown(), "normal AppKit quit did not complete");
            std::thread::sleep(std::time::Duration::from_secs(2));
            let second = browser.open(&home, &data).expect("reopen after shutdown");
            assert_eq!(second.state, "launched");
            assert!(browser.open_login(&home, &data).is_err(), "must not run two modes concurrently");
            assert!(browser.shutdown(), "quit app mode before login mode");
            std::thread::sleep(std::time::Duration::from_secs(2));
            assert_eq!(browser.open_login(&home, &data).expect("full-window login mode").state, "launched");
            assert_eq!(browser.open_login(&home, &data).expect("reuse full window").state, "reused");
        }));
        let closed = browser.shutdown();
        assert!(closed, "final native quit did not complete");
        assert!(result.is_ok(), "native POC lifecycle not verified");
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn pending_launch_preserves_guard_and_does_not_report_success() {
        let dir = tempfile::tempdir().unwrap();
        let lock = fs::File::create(dir.path().join("launch.lock")).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel::<LaunchResult>();
        let mut running = Running {
            application: None, pending: Some(receiver), executable: PathBuf::new(),
            pid: -1, login_mode: false, _lock: lock
        };
        assert!(!running.settle_launch(std::time::Duration::ZERO).unwrap());
        assert!(running.pending.is_some());
        sender.send(Err("native launch failed".into())).unwrap();
        assert_eq!(running.settle_launch(std::time::Duration::ZERO).unwrap_err(), "native launch failed");
        assert!(running.application.is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_bundle_path_uses_exact_selected_binary() {
        let chromium = Path::new("/Volumes/DevSpace/Relocated/browser/Chromium.app/Contents/MacOS/Chromium");
        assert_eq!(bundle_path(chromium).unwrap(), Path::new("/Volumes/DevSpace/Relocated/browser/Chromium.app"));
        assert!(bundle_path(Path::new("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn profile_lock_allows_only_known_local_dead_owner_recovery() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let lock = temp.path().join("SingletonLock");
        assert!(!profile_lock_blocks_launch(temp.path()));
        let host = hostname().unwrap();
        symlink(format!("{host}-{}", std::process::id()), &lock).unwrap();
        assert!(profile_lock_blocks_launch(temp.path()));
        fs::remove_file(&lock).unwrap();
        symlink("different-host-1", &lock).unwrap();
        assert!(profile_lock_blocks_launch(temp.path()));
        fs::remove_file(&lock).unwrap();
        fs::write(&lock, "unknown").unwrap();
        assert!(profile_lock_blocks_launch(temp.path()));
        fs::remove_file(&lock).unwrap();
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        symlink(format!("{host}-{pid}"), &lock).unwrap();
        assert!(!profile_lock_blocks_launch(temp.path()));
        // This check must not remove or change Chromium's lock.
        assert_eq!(fs::read_link(&lock).unwrap(), PathBuf::from(format!("{host}-{pid}")));
    }
    #[test]
    fn launch_args_isolate_profile_and_never_enable_debug_or_disable_sandbox() {
        let profile = Path::new("/private/ChatGPT Profile");
        let args = arguments(profile, false);
        assert_eq!(args[0], "--user-data-dir=/private/ChatGPT Profile");
        assert_eq!(args[1], "--app=https://chatgpt.com/");
        let login = arguments(profile, true);
        assert_eq!(login[0], args[0]);
        assert_eq!(login[1], URL);
        assert!(!login.iter().any(|a| a.to_string_lossy().starts_with("--app=")));
        assert!(!login.iter().any(|a| a.to_string_lossy().contains("remote-debugging") || a == "--no-sandbox"));
        assert!(!args.iter().any(|a| a.to_string_lossy().contains("remote-debugging") || a == "--no-sandbox"));
    }
}
