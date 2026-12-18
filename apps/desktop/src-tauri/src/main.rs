#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod agents;
mod service;
mod managed;
mod connection;
mod catalog;
mod distribution;
mod release;
mod dependency_cache;
mod diagnostics;
mod app_update;
mod chromium_poc;
mod single_instance;
use connection::{normalize, probe, is_loopback, Health};
use serde::Serialize;
use std::{path::{Path, PathBuf}, process::{Command, Stdio}, sync::{Mutex, atomic::{AtomicU64, Ordering}}, time::Duration};
use tauri::{AppHandle, Manager, LogicalPosition, LogicalSize, Webview, WebviewUrl, Window, WindowEvent};
use tauri::webview::{WebviewBuilder, NewWindowResponse};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use url::Url;

const BAR: f64 = 40.0;
const SWITCHER: &str = "instance-switcher";
const WORKSPACE_LIMIT: usize = 4;
const SHELL: &str = "shell";
const CHATGPT: &str = "chatgpt-workspace";
#[derive(Clone)]
struct Workspace { url: Url, label: String, catalog_id: Option<String> }

#[derive(Clone, Default)]
struct Layout {
    active: Option<String>,
    last_cloudcli: Option<String>,
    panel: bool,
    switcher: bool,
    switcher_revision: u64,
    switcher_count: usize,
    workspaces: Vec<Workspace>,
}

impl Layout {
    fn revoked_catalog_labels(&self, allowed: &[catalog::Instance]) -> Vec<String> {
        self.workspaces.iter()
            .filter(|w| w.catalog_id.as_deref().is_some_and(|id|
                !allowed.iter().any(|row| row.matches(id, &w.url))))
            .map(|w| w.label.clone()).collect()
    }

    fn remember(&mut self, url: Url, label: String, catalog_id: Option<String>) -> Vec<Workspace> {
        let (mut retired, mut retained): (Vec<_>, Vec<_>) = self.workspaces.drain(..)
            .filter(|workspace| workspace.label != label)
            .partition(|workspace| workspace.url == url && workspace.label.starts_with("workspace-catalog-") == label.starts_with("workspace-catalog-"));
        retained.push(Workspace { url, label, catalog_id });
        if retained.len() > WORKSPACE_LIMIT {
            retired.push(retained.remove(0));
        }
        self.workspaces = retained;
        retired
    }
}
#[derive(Default)]
struct Host {
    chromium_poc: Mutex<chromium_poc::Browser>,
    layout: Mutex<Layout>,
    gate: tokio::sync::Mutex<()>,
    agent_gate: tokio::sync::Mutex<()>,
    install: tokio::sync::Mutex<()>,
    delivery: tokio::sync::Mutex<distribution::Session>,
    catalog: tokio::sync::Mutex<catalog::Session>,
    install_progress: release::InstallReporter,
    desktop_download: tokio::sync::Mutex<()>,
    desktop_progress: Mutex<Option<app_update::DownloadProgress>>,
    next: AtomicU64,
}
fn trusted(view: &Webview) -> Result<(), String> {
    if view.label() != SHELL { return Err("宿主操作仅允许本地控制页面".into()); }
    Ok(())
}
fn error(e: impl std::fmt::Display) -> String {
    let message = e.to_string();
    diagnostics::note("error", diagnostics::classify(&message));
    message
}
fn diagnostic_root(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_local_data_dir().map_err(error)?.join("diagnostics-v1"))
}
// Pull metrics only from CloudCLI. Never give external WebViews IPC capabilities.
// A blocked renderer gets one outstanding evaluation and one timeout observation.
fn observe_workspace(app: AppHandle, label: String, local: bool) {
    let Ok(root) = diagnostic_root(&app) else { return; };
    tauri::async_runtime::spawn(async move {
        loop {
            let active = app.state::<Host>().layout.lock().ok()
                .is_some_and(|layout| layout.active.as_ref()==Some(&label));
            tokio::time::sleep(Duration::from_millis(if active { 1200 } else { 7000 })).await;
            let Some(view) = app.get_webview(&label) else { break; };
            let (tx,mut rx) = tokio::sync::mpsc::channel(1);
            let script = "window.__lmTakeDiagnostics ? window.__lmTakeDiagnostics() : []";
            if view.eval_with_callback(script, move |raw| { let _=tx.try_send(raw); }).is_err() { continue; }
            drop(view);
            let value = match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
                Ok(value) => value,
                Err(_) => {
                    if active && app.get_webview(&label).is_some() {
                        let folder=root.clone();
                        let _=tokio::task::spawn_blocking(move ||
                            diagnostics::runtime::record(&folder,local,r#"[{"step":"unresponsive","ms":10000}]"#)
                        ).await;
                    }
                    loop {
                        if app.get_webview(&label).is_none() { return; }
                        if let Ok(value)=tokio::time::timeout(Duration::from_secs(5),rx.recv()).await { break value; }
                    }
                }
            };
            if let Some(raw)=value.filter(|s|s!="[]" && s!="null" && s.len()<=24*1024) {
                let folder=root.clone();
                let _=tokio::task::spawn_blocking(move || diagnostics::runtime::record(&folder,local,&raw)).await;
            }
        }
    });
}

#[tauri::command]
async fn workspace_devtools(webview: Webview, app: AppHandle) -> Result<(),String> {
    trusted(&webview)?;
    let state=app.state::<Host>();
    let _gate=state.gate.lock().await;
    let target={
        let layout=state.layout.lock().map_err(error)?;
        layout.workspaces.iter().find(|w|Some(&w.label)==layout.active.as_ref()).cloned()
            .ok_or("请先打开要检查的 CloudCLI 工作区")?
    };
    let view=app.get_webview(&target.label).ok_or("工作区已关闭")?;
    if view.url().map_err(error)?.origin()!=target.url.origin() { return Err("等待工作区加载后重试".into()); }
    view.open_devtools();
    Ok(())
}

#[tauri::command]
async fn diagnostic_mark(webview: Webview, app: AppHandle, component: String, action: String, status: String) -> Result<(), String> {
    trusted(&webview)?;
    let root=diagnostic_root(&app)?;
    tokio::task::spawn_blocking(move || diagnostics::mark(&root, &component, &action, &status)).await.map_err(error)?
}
#[tauri::command]
async fn diagnostic_read(webview: Webview, app: AppHandle, component: Option<String>, range: Option<String>) -> Result<diagnostics::Report, String> {
    trusted(&webview)?;
    let root=diagnostic_root(&app)?;
    tokio::task::spawn_blocking(move || diagnostics::read_range(&root, component.as_deref(),range.as_deref().unwrap_or("hour"))).await.map_err(error)?
}
#[tauri::command]
async fn diagnostic_export(webview: Webview, app: AppHandle, component: Option<String>, range: Option<String>) -> Result<String, String> {
    trusted(&webview)?;
    let downloads = app.path().download_dir().map_err(error)?;
    let root=diagnostic_root(&app)?;
    tokio::task::spawn_blocking(move || diagnostics::export_range(&root, &downloads, component.as_deref(),range.as_deref().unwrap_or("hour"))).await.map_err(error)?
}
fn dimensions(window: &Window) -> tauri::Result<LogicalSize<f64>> {
    Ok(window.inner_size()?.to_logical::<f64>(window.scale_factor()?))
}
fn shell_height(window_height: f64, expanded: bool) -> f64 {
    (if expanded { window_height } else { BAR }).clamp(1.0, window_height.max(1.0))
}

fn layout(window: &Window, app: &AppHandle) -> tauri::Result<()> {
    let state = app.state::<Host>();
    // Copy state before calling native methods: resize events may re-enter.
    let (active, panel, switcher) = {
        let state = state.layout.lock().expect("layout");
        (state.active.clone(), state.panel, state.switcher)
    };
    let size = dimensions(window)?;
    let expanded = panel || active.is_none();
    // Opening the popover never changes the workspace's origin or dimensions.
    let shell_height = shell_height(size.height, expanded);
    if let Some(shell) = app.get_webview(SHELL) {
        shell.set_position(LogicalPosition::new(0.0, 0.0))?;
        shell.set_size(LogicalSize::new(size.width.max(1.0), shell_height))?;
    }
    if let Some(view) = active.and_then(|id| app.get_webview(&id)) {
        if expanded { view.hide()?; }
        else {
            view.set_position(LogicalPosition::new(0.0, shell_height))?;
            view.set_size(LogicalSize::new(size.width.max(1.0), (size.height-shell_height).max(1.0)))?;
            view.show()?;
        }
    }
    // The independent, transparent child is created above the active workspace
    // by switcher(). Resize it without changing the workspace's bounds.
    if let Some(overlay) = app.get_webview(SWITCHER) {
        if expanded || !switcher {
            overlay.close()?;
        } else {
            overlay.set_position(LogicalPosition::new(0.0, BAR))?;
            overlay.set_size(LogicalSize::new(size.width.max(1.0), (size.height - BAR).max(1.0)))?;
        }
    }
    Ok(())
}
#[tauri::command]
async fn health(webview: Webview, url: String) -> Result<Health, String> {
    trusted(&webview)?;
    probe(&normalize(&url)?).await
}
#[tauri::command]
async fn check_connection(webview: Webview, url: String) -> Result<connection::ConnectionCheck, String> {
    trusted(&webview)?;
    connection::check(&normalize(&url)?).await
}

#[tauri::command]
async fn connect(
    webview: Webview,
    app: AppHandle,
    url: String,
    credentials: Option<connection::Credentials>,
    reload: Option<bool>,
    enterprise_verifier: Option<String>,
    local_auth: Option<String>,
    catalog_instance: Option<bool>,
    catalog_instance_id: Option<String>,
) -> Result<(), String> {
    trusted(&webview)?;
    connect_workspace(app,url,credentials,reload,enterprise_verifier,local_auth,catalog_instance,catalog_instance_id,false).await.map(|_|())
}

async fn connect_workspace(
    app: AppHandle,
    url: String,
    credentials: Option<connection::Credentials>,
    reload: Option<bool>,
    enterprise_verifier: Option<String>,
    local_auth: Option<String>,
    catalog_instance: Option<bool>,
    catalog_instance_id: Option<String>,
    recover_only: bool,
) -> Result<&'static str, String> {
    let state = app.state::<Host>();
    let _gate = if recover_only {
        match state.gate.try_lock(){Ok(g)=>g,Err(_)=>return Ok("inactive")}
    } else {state.gate.lock().await};
    let target = normalize(&url)?;
    let window = app.get_window("main").ok_or("窗口不存在")?;
    let from_catalog = catalog_instance.unwrap_or(false);
    let catalog_instance_id = if recover_only {
        // Renewal is bound to the active native view, never a fresh ID from the URL.
        let layout = state.layout.lock().map_err(error)?;
        if layout.panel || layout.switcher { return Ok("inactive"); }
        let id = layout.workspaces.iter().find(|w|
            Some(&w.label) == layout.active.as_ref() && w.url == target)
            .and_then(|w| w.catalog_id.clone());
        if id.is_none() { return Ok("inactive"); }
        id
    } else { catalog_instance_id };
    if from_catalog != catalog_instance_id.is_some() {
        return Err("请刷新企业目录后重新连接。".into());
    }
    if let Some(id) = catalog_instance_id.as_deref().filter(|_| !recover_only) {
        if enterprise_verifier.is_none() || credentials.is_some() || local_auth.is_some() {
            return Err("请通过企业账号连接已授权实例。".into());
        }
        let current = state.catalog.lock().await.instances().await?;
        if !current.instances.iter().any(|row| row.matches(id, &target)) {
            return Err("该实例的授权已变更，请刷新列表。".into());
        }
    }
    if credentials.is_some() && enterprise_verifier.is_some() {
        return Err("个人密码与企业登录不能同时提交".into());
    }
    // Never reopen a valid session or interrupt work merely to refresh IAM.
    // Automatic recovery requires an existing marker, cleared by explicit logout.
    let mut resume_marker=None;
    let mut replaced_view=None;
    if credentials.is_none() && (from_catalog || !reload.unwrap_or(false) && enterprise_verifier.is_none()) {
        let cached = state.layout.lock().map_err(error)?.workspaces.iter()
            .find(|workspace| workspace.url == target && workspace.label.starts_with("workspace-catalog-") == from_catalog
                && workspace.catalog_id == catalog_instance_id)
            .map(|workspace| workspace.label.clone());
        if let Some(view) = cached.and_then(|label| app.get_webview(&label)) {
            if from_catalog {
                match connection::native_session(&view,&target).await? {
                    connection::NativeSession::Ready if !reload.unwrap_or(false) => {
                        if !recover_only {activate_workspace(&window,&app,target,&view,catalog_instance_id)?;}
                        return Ok("ready");
                    }
                    connection::NativeSession::Waiting if !reload.unwrap_or(false) => {
                        if !recover_only {activate_workspace(&window,&app,target,&view,catalog_instance_id)?;}
                        return Ok("waiting");
                    }
                    connection::NativeSession::Expired(marker) if recover_only => {
                        let Some(marker)=marker else {return Ok("signedOut")};
                        resume_marker=Some(marker);
                    }
                    _ if recover_only=>return Ok("inactive"),
                    _=>{}
                }
                replaced_view=Some(view);
            } else {
                activate_workspace(&window,&app,target,&view,catalog_instance_id)?;
                return Ok("ready");
            }
        } else if recover_only {return Ok("inactive");}
    }
    let enterprise = if let Some(verifier) = enterprise_verifier.as_deref() {
        let check = connection::check(&target).await?;
        if !check.supports_enterprise() {
            return Err("目标 CloudCLI 尚未启用企业认证或未初始化 Owner".into());
        }
        if let Some(id) = catalog_instance_id.as_deref() {
            let ticket=state.catalog.lock().await.instance_ticket(&target,id).await?;
            Some(connection::native_handoff(&target,verifier,&ticket,resume_marker.as_deref()).await?)
        } else {
            Some(connection::enterprise_handoff(&target, verifier)?)
        }
    } else {
        probe(&target).await?;
        None
    };
    let resume=local_auth.as_deref()==Some("resume");
    let remember=local_auth.as_deref()==Some("remember");
    let automatic=local_auth.as_deref()==Some("auto") || resume;
    let token = match credentials {
        Some(creds) if remember => Some(managed::remember(&target,creds).await?),
        None if automatic && enterprise.is_none() => match managed::session(&target,resume).await {
            Ok(token)=>token,
            Err(message) if resume=>return Err(message),
            Err(_)=>None, // Fall back to the ordinary sign-in page without changing existing accounts.
        },
        Some(credentials) => Some(connection::login(&target, credentials).await?),
        None => None,
    };
    let origin = target.origin();
    let size = dimensions(&window).map_err(error)?;
    let prefix = if from_catalog { "workspace-catalog" } else { "workspace" };
    let id = format!("{prefix}-{}", state.next.fetch_add(1, Ordering::Relaxed));
    // Workspace receives no capabilities and is never given native command access.
    // A login handoff is bound to the requested origin and installed before CloudCLI starts.
    let script = if let Some((_, _, script)) = enterprise.as_ref() {
        Some(script.clone())
    } else if let Some(token) = token {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_err(error)?.as_nanos();
        Some(connection::session_script(&target, &token, &format!("{id}-{nonce}"),automatic||remember,resume||remember))
    } else {
        None
    };
    let initial_url = enterprise.as_ref().map(|(_, wait, _)| wait.clone()).unwrap_or_else(|| target.clone());
    let mut builder = WebviewBuilder::new(&id, WebviewUrl::External(initial_url))
        .devtools(true)
        .initialization_script(include_str!("workspace_diagnostics.js"))
        .on_navigation(move |url| url.origin() == origin)
        .on_new_window(|url, _| {
            if cnb_project_link(url.as_str()) {
                let _ = open_https_browser(&url);
            }
            NewWindowResponse::Deny
        })
        .disable_drag_drop_handler()
        .enable_clipboard_access();
    // Directory workspaces have an ephemeral cookie store independent of personal connections.
    if from_catalog { builder=builder.incognito(true); }
    if let Some(script) = script {
        builder = builder.initialization_script(script);
    }
    // Revoke an explicitly replaced lease before creating its successor view;
    // some WebView implementations share an ephemeral cookie store.
    if from_catalog && !recover_only {
        if let Some(old)=replaced_view.as_ref(){let _=connection::native_logout(old,&target).await;}
    }
    let view = window.add_child(builder, LogicalPosition::new(0.0, BAR),
        LogicalSize::new(size.width.max(1.0), (size.height-BAR).max(1.0))).map_err(error)?;
    if !from_catalog {
      if let Some((start, _, _)) = enterprise.as_ref() {
        if let Err(err) = open_https_browser(start) {
            let _ = view.close();
            return Err(err);
        }
      }
    }
    let local=is_loopback(&target);
    if let Err(err) = activate_workspace(&window, &app, target, &view, catalog_instance_id) {
        let _ = view.close();
        return Err(err);
    }
    observe_workspace(app.clone(),id,local);
    Ok(if recover_only {"restored"} else {"ready"})
}

#[tauri::command]
async fn catalog_maintain(webview:Webview,app:AppHandle,url:String)->Result<&'static str,String>{
    trusted(&webview)?;
    let mut bytes=[0u8;32];
    getrandom::fill(&mut bytes).map_err(|_| "无法生成企业会话交接凭据")?;
    let verifier=bytes.iter().map(|b|format!("{b:02x}")).collect();
    connect_workspace(app,url,None,Some(false),Some(verifier),None,Some(true),None,true).await
}

fn activate_workspace(window: &Window, app: &AppHandle, url: Url, view: &Webview, catalog_id: Option<String>) -> Result<(), String> {
    let state = app.state::<Host>();
    let previous = state.layout.lock().map_err(error)?.clone();
    let label = view.label().to_owned();
    if let Some(old) = previous.active.as_deref().filter(|id| *id != label)
        .and_then(|id| app.get_webview(id))
    {
        old.hide().map_err(error)?;
    }
    let retired = {
        let mut state = state.layout.lock().map_err(error)?;
        state.active = Some(label.clone());
        state.last_cloudcli = Some(label.clone());
        state.panel = false;
        state.switcher = false;
        state.remember(url, label, catalog_id)
    };
    if let Err(err) = layout(window, app) {
        let _ = view.hide();
        *state.layout.lock().map_err(error)? = previous;
        let _ = layout(window, app);
        return Err(error(err));
    }
    for workspace in retired {
        if let Some(old) = app.get_webview(&workspace.label) {
            if let Err(err) = old.close() {
                eprintln!("Unable to close cached workspace: {err}");
            }
        }
    }
    let _ = view.set_focus();
    Ok(())
}

// Separate product view: not part of the CloudCLI connection cache.
fn chatgpt_navigation(url: &Url) -> bool {
    url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
        && url.host_str().is_some_and(|host|
        matches!(host, "chatgpt.com" | "auth.openai.com" | "auth0.openai.com" |
            "accounts.google.com" | "appleid.apple.com" | "login.microsoftonline.com" |
            "login.live.com" | "chat.openai.com"))
}

// Remote content never receives shell capabilities. External HTTPS links
// leave the content view rather than silently failing or gaining local access.
fn chatgpt_external_link(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str().is_some()
        && url.username().is_empty() && url.password().is_none()
        && !chatgpt_navigation(url)
        && !matches!(url.host_str(), Some("localhost" | "tauri.localhost" | "ipc.localhost" | "asset.localhost" | "app.localhost"))
        && !url.host_str().is_some_and(|host| host.ends_with(".localhost"))
}

// Only the explicit link bridge requests an external browser. Navigation
// callbacks themselves carry no reliable user gesture or frame information.
fn chatgpt_link_intent(url: &Url) -> Option<Url> {
    if url.scheme() != "lingmiao-external" || url.host_str() != Some("open") || url.path() != "/" { return None; }
    let mut pairs = url.query_pairs();
    let (key, value) = pairs.next()?;
    if key != "url" || pairs.next().is_some() { return None; }
    let target = Url::parse(&value).ok()?;
    chatgpt_external_link(&target).then_some(target)
}

fn chatgpt_content_navigation(url: &Url) -> bool {
    if let Some(target) = chatgpt_link_intent(url) {
        if let Err(err) = open_https_browser(&target) { eprintln!("External browser open failed: {err}"); }
        return false;
    }
    chatgpt_navigation(url) || url.as_str() == "about:blank" || url.as_str() == "about:srcdoc"
        || (url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
            && url.host_str().is_some_and(|host| host == "oaiusercontent.com" || host.ends_with(".oaiusercontent.com")
                || host == "web-sandbox.oaiusercontent.com" || host == "oaistatic.com" || host.ends_with(".oaistatic.com")))
}

#[tauri::command]
async fn select_product(webview: Webview, app: AppHandle, product: String, hide_chromium: Option<bool>) -> Result<bool, String> {
    trusted(&webview)?;
    let state = app.state::<Host>();
    let _gate = state.gate.lock().await;
    let window = app.get_window("main").ok_or("窗口不存在")?;
    let previous = state.layout.lock().map_err(error)?.clone();
    let target = match product.as_str() {
        "cloudcli" => previous.last_cloudcli.clone().filter(|label| app.get_webview(label).is_some()),
        "chatgpt" => {
            if app.get_webview(CHATGPT).is_none() {
                let size = dimensions(&window).map_err(error)?;
                let builder = WebviewBuilder::new(CHATGPT, WebviewUrl::External(
                    Url::parse("https://chatgpt.com/").map_err(error)?))
                    .devtools(false)
                    .data_directory(app.path().app_data_dir().map_err(error)?.join("chatgpt-profile"))
                    .initialization_script(include_str!("chatgpt_links.js"))
                    .on_navigation(chatgpt_content_navigation)
                    .on_new_window(|url, _| {
                        // Background popup requests must not launch the system browser.
                        if let Some(target) = chatgpt_link_intent(&url) {
                            if let Err(err) = open_https_browser(&target) { eprintln!("External browser open failed: {err}"); }
                        }
                        NewWindowResponse::Deny
                    })
                    .disable_drag_drop_handler()
                    .enable_clipboard_access();
                let view = window.add_child(builder, LogicalPosition::new(0.0, BAR),
                    LogicalSize::new(size.width.max(1.0), (size.height-BAR).max(1.0))).map_err(error)?;
                view.hide().map_err(error)?;
            }
            Some(CHATGPT.to_owned())
        },
        _ => return Err("未知工作空间".into()),
    };
    if let Some(old) = previous.active.as_ref().filter(|label| Some(*label) != target.as_ref())
        .and_then(|label| app.get_webview(label)) {
        old.hide().map_err(error)?;
    }
    {
        let mut display = state.layout.lock().map_err(error)?;
        display.active = target.clone();
        display.panel = target.is_none();
        display.switcher = false;
    }
    if let Err(err) = layout(&window, &app) {
        if let Some(view) = target.as_ref().and_then(|label| app.get_webview(label)) { let _ = view.hide(); }
        *state.layout.lock().map_err(error)? = previous;
        let _ = layout(&window, &app);
        return Err(error(err));
    }
    // Explicitly switching back from the external Chromium experiment keeps
    // its profile/process intact and brings the existing workspace forward.
    if hide_chromium.unwrap_or(true) {
        if let Ok(mut browser) = state.chromium_poc.lock() {
            if browser.hide_for_switch() { let _ = window.set_focus(); }
        }
    }
    if let Some(view) = target.as_ref().and_then(|label| app.get_webview(label)) { let _ = view.set_focus(); }
    Ok(target.is_some())
}

// Reload only the active content view; never recreate its profile or restart services.
#[tauri::command]
async fn refresh_workspace(webview: Webview, app: AppHandle) -> Result<(), String> {
    trusted(&webview)?;
    let state = app.state::<Host>();
    let _gate = state.gate.lock().await;
    let active = {
        let display = state.layout.lock().map_err(error)?;
        if display.panel { return Err("请先返回工作空间".into()); }
        display.active.clone().ok_or("没有打开的工作空间")?
    };
    let view = app.get_webview(&active).ok_or("工作空间不存在")?;
    view.reload().map_err(error)
}

#[tauri::command]
fn open_chatgpt_browser(webview: Webview, app: AppHandle) -> Result<(), String> {
    trusted(&webview)?;
    let url = app.get_webview(CHATGPT).and_then(|view| view.url().ok())
        .filter(|url| url.scheme() == "https" && url.host_str() == Some("chatgpt.com") && url.username().is_empty() && url.password().is_none())
        .unwrap_or(Url::parse("https://chatgpt.com/").map_err(error)?);
    open_https_browser(&url)
}

#[derive(Clone, Copy, serde::Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Appearance { Dark, Light, System }

#[derive(serde::Deserialize, Serialize)]
struct WorkspaceTheme {
    mode: Appearance,
    dark: bool,
}

#[tauri::command]
async fn workspace_theme(
    webview: Webview,
    app: AppHandle,
    desired: Option<Appearance>,
) -> Result<Option<WorkspaceTheme>, String> {
    trusted(&webview)?;
    let state = app.state::<Host>();
    let active = {
        let layout = state.layout.lock().map_err(error)?;
        layout.workspaces.iter()
            .find(|workspace| Some(&workspace.label) == layout.active.as_ref())
            .cloned()
    };
    let Some(workspace) = active else { return Ok(None); };
    let Some(view) = app.get_webview(&workspace.label) else { return Ok(None); };
    let parameters = serde_json::json!({
        "origin": workspace.url.origin().ascii_serialization(),
        "path": workspace.url.path(),
        "desired": desired,
    });
    let script = format!("({})({parameters})", include_str!("workspace_theme.js").trim());
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let sender = Mutex::new(Some(sender));
    view.eval_with_callback(script, move |result| {
        if let Ok(mut sender) = sender.lock() {
            if let Some(sender) = sender.take() {
                let _ = sender.send(result);
            }
        }
    }).map_err(error)?;

    let Ok(Ok(response)) = tokio::time::timeout(Duration::from_secs(1), receiver).await else {
        return Ok(None);
    };
    if state.layout.lock().map_err(error)?.active.as_ref() != Some(&workspace.label) {
        return Ok(None);
    }
    Ok(serde_json::from_str::<WorkspaceTheme>(&response).ok())
}

#[tauri::command]
async fn workspace_settings(webview: Webview, app: AppHandle, url: String, tab: String) -> Result<bool,String> {
    trusted(&webview)?;
    if !["agents","harness","browser","zentao"].contains(&tab.as_str()) {return Err("不支持的设置入口".into());}
    let target=normalize(&url)?;
    let state=app.state::<Host>();
    let _gate=state.gate.lock().await;
    let workspace={
        let layout=state.layout.lock().map_err(error)?;
        layout.workspaces.iter().find(|w|Some(&w.label)==layout.active.as_ref() && w.url==target).cloned()
    };
    let Some(workspace)=workspace else {return Ok(false);};
    let Some(view)=app.get_webview(&workspace.label) else {return Ok(false);};
    let parameters=serde_json::json!({"origin":workspace.url.origin().ascii_serialization(),"path":workspace.url.path(),"tab":tab});
    let script=format!("({})({parameters})",include_str!("workspace_settings.js").trim());
    let (sender,receiver)=tokio::sync::oneshot::channel();
    let sender=Mutex::new(Some(sender));
    view.eval_with_callback(script,move |result| {
        if let Ok(mut sender)=sender.lock(){if let Some(sender)=sender.take(){let _=sender.send(result);}}
    }).map_err(error)?;
    let Ok(Ok(response))=tokio::time::timeout(Duration::from_secs(2),receiver).await else{return Ok(false);};
    Ok(serde_json::from_str::<bool>(&response).unwrap_or(false))
}

#[derive(serde::Deserialize, Serialize)]
struct SwitcherRow {
    name: String,
    address: String,
    selected: bool,
    group: Option<String>,
}

#[derive(serde::Deserialize, Serialize)]
struct SwitcherPopup {
    dark: bool,
    #[serde(default)]
    product: bool,
    #[serde(default, rename = "anchorX")]
    anchor_x: Option<f64>,
    rows: Vec<SwitcherRow>,
    notice: Option<String>,
}

#[tauri::command]
async fn switcher(webview: Webview, app: AppHandle, open: bool, popup: Option<SwitcherPopup>) -> Result<(), String> {
    trusted(&webview)?;
    let state = app.state::<Host>();
    let _gate = state.gate.lock().await;
    let window = app.get_window("main").ok_or("窗口不存在")?;
    if !open {
        state.layout.lock().map_err(error)?.switcher = false;
        layout(&window, &app).map_err(error)?;
        return webview.set_focus().map_err(error);
    }
    let (expanded, revision) = {
        let mut state = state.layout.lock().map_err(error)?;
        state.switcher_revision = state.switcher_revision.wrapping_add(1);
        state.switcher = true;
        state.switcher_count = 0;
        (state.panel || state.active.is_none(), state.switcher_revision)
    };
    // On the full settings page the existing DOM popover can float normally.
    if expanded {
        layout(&window, &app).map_err(error)?;
        return webview.set_focus().map_err(error);
    }
    let create = || -> Result<(), String> {
        let popup = popup.ok_or("缺少实例列表")?;
        if popup.rows.is_empty() || popup.rows.len() > 512 || popup.rows.iter().any(|row|
            row.name.len() > 1024 || row.address.len() > 4096 || row.group.as_ref().is_some_and(|v| v.len() > 1024))
            || popup.notice.as_ref().is_some_and(|v| v.len() > 2048)
            || popup.anchor_x.is_some_and(|x| !x.is_finite() || x < 0.0 || x > 32768.0) {
            return Err("实例列表超出允许范围".into());
        }
        state.layout.lock().map_err(error)?.switcher_count = popup.rows.len();
        // Never send credentials, arbitrary URLs to navigate, or shell commands
        // to the overlay. Its only privileged action is a checked row index.
        let payload = serde_json::json!({"revision":revision,"popup":popup});
        let init = format!("window.__lingmiaoSwitcher = {};", payload);
        if let Some(old) = app.get_webview(SWITCHER) {
            old.close().map_err(error)?;
        }
        let size = dimensions(&window).map_err(error)?;
        let builder = WebviewBuilder::new(SWITCHER, WebviewUrl::App("switcher.html".into()))
            .devtools(false)
            .transparent(true)
            .focused(true)
            .initialization_script(init)
            .on_navigation(|url| ((url.scheme() == "tauri" && url.host_str() == Some("localhost")) ||
                ((url.scheme() == "http" || url.scheme() == "https") && url.host_str() == Some("tauri.localhost")))
                && url.path() == "/switcher.html")
            .on_new_window(|_, _| NewWindowResponse::Deny);
        let overlay = window.add_child(builder, LogicalPosition::new(0.0, BAR),
            LogicalSize::new(size.width.max(1.0), (size.height - BAR).max(1.0))).map_err(error)?;
        overlay.set_focus().map_err(error)
    };
    if let Err(err) = create() {
        state.layout.lock().map_err(error)?.switcher = false;
        let _ = layout(&window, &app);
        return Err(err);
    }
    Ok(())
}

// Narrow bridge: the local overlay has no shell capabilities, never performs
// a connection itself, and cannot replay a selection from a previous opening.
#[tauri::command]
async fn switcher_action(webview: Webview, app: AppHandle, revision: u64, action: String, index: Option<usize>) -> Result<(), String> {
    if webview.label() != SWITCHER { return Err("仅实例选择浮层可调用".into()); }
    let state = app.state::<Host>();
    let _gate = state.gate.lock().await;
    {
        let mut current = state.layout.lock().map_err(error)?;
        if !current.switcher || current.panel || current.active.is_none() || revision != current.switcher_revision {
            return Err("实例列表已失效".into());
        }
        match action.as_str() {
            "select" if index.is_some_and(|i| i < current.switcher_count) => {},
            "dismiss" | "manage" if index.is_none() => {},
            _ => return Err("无效实例选择".into()),
        }
        current.switcher = false;
    }
    let window = app.get_window("main").ok_or("窗口不存在")?;
    layout(&window, &app).map_err(error)?;
    let shell = app.get_webview(SHELL).ok_or("控制页面不存在")?;
    let payload = serde_json::json!({"action":action,"index":index});
    shell.eval(format!("window.__lingmiaoSwitcherAction?.({});", payload)).map_err(error)?;
    shell.set_focus().map_err(error)
}

#[tauri::command]
async fn panel(webview: Webview, app: AppHandle, open: bool) -> Result<(), String> {
    trusted(&webview)?;
    let state = app.state::<Host>();
    let _gate = state.gate.lock().await;
    let active = {
        let mut layout = state.layout.lock().map_err(error)?;
        layout.panel = open;
        layout.switcher = false;
        layout.active.clone()
    };
    let window = app.get_window("main").ok_or("窗口不存在")?;
    layout(&window, &app).map_err(error)?;
    if open {
        webview.set_focus().map_err(error)?;
    } else if let Some(workspace) = active.and_then(|id| app.get_webview(&id)) {
        workspace.set_focus().map_err(error)?;
    }
    Ok(())
}
fn local_candidates(app: &AppHandle) -> Vec<Url> {
    let mut raw = Vec::new();
    if let Ok(url) = std::env::var("CLOUDCLI_LOCAL_SERVER_URL") { raw.push(url); }
    // CloudCLI advertises localhost, but managed bootstrap uses one exact IPv4 origin.
    if install_root(app).ok().and_then(|root|release::installed(&root).ok().flatten()).is_some() {
        raw.push("http://127.0.0.1:3001/".into());
    }
    if let Ok(home) = app.path().home_dir() {
        let marker = home.join(".cloudcli").join("local-server.json");
        if std::fs::metadata(&marker).map(|m| m.len() < 65536).unwrap_or(false) {
            if let Ok(bytes) = std::fs::read(marker) {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if let Some(u) = v["url"].as_str() { raw.push(u.to_string()); }
                    if let Some(p) = v["port"].as_u64().filter(|p| *p > 0 && *p <= 65535) {
                        raw.push(format!("http://127.0.0.1:{p}/"));
                    }
                }
            }
        }
    }
    raw.push("http://127.0.0.1:3001/".into());
    let mut result = Vec::new();
    for u in raw.into_iter().filter_map(|u| normalize(&u).ok()).filter(is_loopback) {
        if !result.contains(&u) { result.push(u); }
    }
    result
}
#[derive(Serialize)]
#[serde(rename_all="camelCase")]
struct Local { url: String, health: Health, service_id: Option<String> }
fn local_info(app: &AppHandle, url: &Url, health: Health) -> Local {
    let service_id = (|| {
        if url.as_str() != "http://127.0.0.1:3001/" { return None; }
        service::identity(&install_root(app).ok()?, &app.path().home_dir().ok()?, health.version.as_deref()?)
    })();
    Local { url:url.to_string(), health, service_id }
}
async fn discover_impl(app: &AppHandle) -> Option<Local> {
    for url in local_candidates(app) {
        if let Ok(health) = probe(&url).await {
            return Some(local_info(app, &url, health));
        }
    }
    None
}
#[tauri::command]
async fn discover(webview: Webview, app: AppHandle) -> Result<Option<Local>, String> {
    trusted(&webview)?;
    discover_impl(&app).await.map(Some).ok_or_else(|| "未发现本地 CloudCLI".into())
}
fn install_root(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_local_data_dir().map_err(error)?.join("cloudcli"))
}

async fn external_launcher(home: &Path) -> Result<Option<Command>, String> {
    if let Some(raw) = std::env::var_os("CLOUDCLI_BIN") {
        let path = PathBuf::from(raw);
        if path.is_absolute() && path.is_file() {
            return Ok(Some(Command::new(path)));
        }
        return Err("CLOUDCLI_BIN 必须是有效的绝对路径".into());
    }
    if cfg!(windows) {
        if let Some(shim) = release::executable("cloudcli.cmd", home) {
            let entry = shim.with_file_name("node_modules/@cloudcli-ai/cloudcli/dist-server/server/modules/cli/cli.js");
            if entry.is_file() {
                let mut command = release::node_command(home).await?;
                command.arg(entry);
                return Ok(Some(command));
            }
        }
        return Ok(None);
    }
    let Some(path) = release::executable("cloudcli", home) else { return Ok(None); };
    let mut command = Command::new(path);
    if let Ok(node) = release::node_command(home).await {
        command.envs(node.get_envs().filter_map(|(key, value)| value.map(|value| (key, value))));
    }
    Ok(Some(command))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CloudcliStatus {
    installed_version: Option<String>,
    external_detected: bool,
    external_version: Option<String>,
    launcher_override: bool,
    running: Option<Local>,
    runtime: release::RuntimeStatus,
}

#[tauri::command]
async fn cloudcli_status(webview: Webview, app: AppHandle, diagnostic_component: Option<String>) -> Result<CloudcliStatus, String> {
    trusted(&webview)?;
    let selected = diagnostic_component.as_deref().filter(|x|matches!(*x,"node"|"cloudcli")).and_then(|x|diagnostics::component(x).ok());
    let root = selected.and_then(|_|diagnostic_root(&app).ok());
    diagnostics::operation(root, selected.unwrap_or("cloudcli"), "check", async {
        let home = app.path().home_dir().map_err(error)?;
        let installed = release::installed(&install_root(&app)?)?;
        let external = if installed.is_none() { external_launcher(&home).await.ok().flatten() } else { None };
        let external_detected = external.is_some();
        let external_version = match external {
            Some(command) => release::external_version(command).await,
            None => None,
        };
        let runtime = release::runtime_status(&home).await;
        let running = discover_impl(&app).await;
        diagnostics::note("runtime-status", if runtime.has_problem() {"unavailable"} else {"ready"});
        diagnostics::note("cloudcli-health", if running.is_some() {"ready"} else {"not-running"});
        Ok(CloudcliStatus {
            external_detected,
            external_version,
            launcher_override: std::env::var_os("CLOUDCLI_BIN").is_some(),
            installed_version: installed.map(|active| active.version),
            running,
            runtime,
        })
    }).await
}

// CNB_LINK_POLICY_BEGIN
// Only canonical CNB job and personal preview links may leave a workspace.
// No query string, alternate authority, encoded separator, or handoff token.
fn cnb_project_link(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("https://cnb.cool/") else { return false };
    let Some((repo, route)) = rest.split_once("/-/") else { return false };
    if repo.len() > 256 || !repo.contains('/') || repo.contains("..") ||
        !repo.split('/').all(|p| p.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            && !p.ends_with('.') && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))) {
        return false;
    }
    let route = route.strip_suffix('/').unwrap_or(route);
    let (id, preview) = if let Some(id) = route.strip_prefix("workspace/vscode-web/cnb-") {
        (id, true)
    } else if let Some(id) = route.strip_prefix("build/logs/cnb-") {
        (id, false)
    } else { return false };
    let mut segments = id.split('-');
    let part = |p: &str| !p.is_empty() && p.len() <= 64 &&
        p.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if !segments.next().is_some_and(part) || !segments.next().is_some_and(part) { return false; }
    if preview && !segments.next().is_some_and(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    segments.next().is_none()
}

#[cfg(test)]
mod cnb_project_tests {
    use super::cnb_project_link;
    #[test]
    fn exact_job_links_only() {
        let root = "https://cnb.cool/example.com/Team/repo/-/";
        let preview = format!("{root}workspace/vscode-web/cnb-123-abcd-001");
        assert!(cnb_project_link(&preview));
        assert!(cnb_project_link(&format!("{preview}/")));
        assert!(cnb_project_link(&format!("{root}build/logs/cnb-123-abcd")));
        for bad in ["?secret=anything", "#extra", "/file", "%2f", "-extra", "//"] {
            assert!(!cnb_project_link(&format!("{preview}{bad}")));
        }
        for bad in ["http://cnb.cool", "https://cnb.cool.fake.invalid", "https://user@cnb.cool", "https://cnb.cool:444"] {
            assert!(!cnb_project_link(&preview.replace("https://cnb.cool", bad)));
        }
        assert!(!cnb_project_link(&format!("{root}build/logs/cnb-123-abcd-001")));
        assert!(!cnb_project_link(&format!("{root}workspace/vscode-web/cnb-123-abcd")));
    }
}
// CNB_LINK_POLICY_END

// Authentication flow URLs and the allowlisted CNB navigation above use this system browser helper.
fn open_https_browser(url: &Url) -> Result<(), String> {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err("拒绝打开不安全的认证地址".into());
    }
    #[cfg(target_os = "macos")]
    let opener = "/usr/bin/open";
    #[cfg(target_os = "windows")]
    let opener = "explorer.exe";
    #[cfg(all(unix, not(target_os = "macos")))]
    let opener = "xdg-open";
    Command::new(opener).arg(url.as_str())
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().map(|_| ()).map_err(|_| "无法打开系统浏览器，请重试".into())
}

#[tauri::command]
async fn desktop_update_check(webview: Webview, app: AppHandle, channel: app_update::Channel) -> Result<app_update::UpdateStatus,String> {
    trusted(&webview)?;
    app_update::check(&app.package_info().version.to_string(),channel).await
}

#[tauri::command]
async fn desktop_update_download(webview: Webview, app: AppHandle, selection: app_update::Selection) -> Result<String,String> {
    trusted(&webview)?;
    let state=app.state::<Host>();
    let version=&selection.version;
    let _guard=state.desktop_download.try_lock().map_err(|_|"已有灵妙安装包正在下载")?;
    let root=app.path().download_dir().map_err(error)?;
    let current=app.package_info().version.to_string();
    let report=|phase:&'static str,received_bytes:u64,total_bytes:Option<u64>| {
        if let Ok(mut p)=state.desktop_progress.lock(){
            *p=Some(app_update::DownloadProgress{version:version.clone(),phase,
                running:!matches!(phase,"complete"|"failed"),received_bytes,total_bytes});
        }
    };
    report("checking",0,None);
    let result=app_update::download(&root,&current,&selection,report).await;
    if result.is_err(){
        if let Ok(mut progress)=state.desktop_progress.lock(){
            if let Some(p)=progress.as_mut(){p.phase="failed";p.running=false;}
        }
    }
    result.map(|p|p.to_string_lossy().into_owned())
}

#[tauri::command]
fn desktop_update_progress(webview: Webview, app: AppHandle) -> Result<Option<app_update::DownloadProgress>,String> {
    trusted(&webview)?;
    let state=app.state::<Host>();
    let progress=state.desktop_progress.lock().map_err(error)?.clone();
    Ok(progress)
}

#[tauri::command]
async fn desktop_update_open_browser(webview: Webview, app: AppHandle, selection: app_update::Selection) -> Result<(),String> {
    trusted(&webview)?;
    let url=app_update::browser_download_url(&app.package_info().version.to_string(),&selection).await?;
    open_https_browser(&url)
}

#[tauri::command]
fn open_desktop_releases(webview: Webview) -> Result<(),String> {
    trusted(&webview)?;
    open_https_browser(&app_update::releases_url()?)
}

#[tauri::command]
fn open_downloads(webview: Webview, app: AppHandle) -> Result<(),String> {
    trusted(&webview)?;
    let dir=app.path().download_dir().map_err(error)?;
    if !dir.is_dir(){return Err("系统下载目录不可用".into());}
    #[cfg(target_os="macos")]
    let opener="/usr/bin/open";
    #[cfg(target_os="windows")]
    let opener="explorer.exe";
    #[cfg(all(unix,not(target_os="macos")))]
    let opener="xdg-open";
    Command::new(opener).arg(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().map(|_|()).map_err(|_|"无法打开下载目录".into())
}

#[tauri::command]
async fn catalog_start(webview: Webview, app: AppHandle, issuer: String, console: String, username: String) -> Result<catalog::Started,String> {
    trusted(&webview)?;
    let username=username.trim();
    if username.is_empty() || username.chars().count()>255 || username.chars().any(char::is_control) {
        return Err("请填写管理中心创建的员工用户名。".into());
    }
    let state=app.state::<Host>();
    let mut session=state.catalog.lock().await;
    if session.pending.is_some() || session.signed_in() { return Err("请先取消认证或退出当前企业账号。".into()); }
    let (flow,started,browser)=catalog::start(&issuer,&console).await?;
    open_https_browser(&browser)?;
    session.pending=Some((flow,username.to_owned()));
    Ok(started)
}

#[tauri::command]
async fn catalog_poll(webview: Webview, app: AppHandle) -> Result<catalog::Poll,String> {
    trusted(&webview)?;
    app.state::<Host>().catalog.lock().await.poll().await
}

#[tauri::command]
async fn catalog_cancel(webview: Webview, app: AppHandle) -> Result<(),String> {
    trusted(&webview)?;
    let state=app.state::<Host>();
    let mut session=state.catalog.lock().await;
    session.pending=None;
    // A final poll can complete while cancellation is queued.
    *state.delivery.lock().await=distribution::Session::default();
    if session.signed_in() { session.logout().await?; }
    Ok(())
}

#[tauri::command]
async fn catalog_restore(webview: Webview, app: AppHandle) -> Result<Option<catalog::Poll>,String> {
    trusted(&webview)?;
    app.state::<Host>().catalog.lock().await.restore().await
}

#[tauri::command]
async fn catalog_keepalive(webview: Webview, app: AppHandle) -> Result<&'static str,String> {
    trusted(&webview)?;
    app.state::<Host>().catalog.lock().await.keepalive().await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DirectoryUpdate {
    #[serde(flatten)]
    listing: catalog::Listing,
    workspace_closed: bool,
}

#[tauri::command]
async fn catalog_instances(webview: Webview, app: AppHandle, manual: Option<bool>) -> Result<Option<DirectoryUpdate>,String> {
    trusted(&webview)?;
    let state = app.state::<Host>();
    let _gate = state.gate.lock().await;
    let Some(listing) = state.catalog.lock().await.listing(manual.unwrap_or(false)).await? else {
        return Ok(None);
    };
    // Only an authoritative directory response may retire a workspace. A
    // transport error is not evidence of revocation. CloudCLI still enforces
    // every capability check independently of this shell.
    let workspace_closed = retire_catalog_views(&app, &listing.instances).await?;
    Ok(Some(DirectoryUpdate { listing, workspace_closed }))
}

async fn retire_catalog_views(app: &AppHandle, allowed: &[catalog::Instance]) -> Result<bool, String> {
    let state = app.state::<Host>();
    let labels = state.layout.lock().map_err(error)?.revoked_catalog_labels(allowed);
    if labels.is_empty() { return Ok(false); }
    let workspaces = state.layout.lock().map_err(error)?.workspaces.clone();
    for workspace in workspaces.iter().filter(|w| labels.contains(&w.label)) {
        if let Some(view) = app.get_webview(&workspace.label) {
            let _ = connection::native_logout(&view,&workspace.url).await;
            view.close().map_err(error)?;
        }
    }
    let closed = {
        let mut display = state.layout.lock().map_err(error)?;
        display.workspaces.retain(|w| !labels.contains(&w.label));
        let last_closed = display.last_cloudcli.as_ref().is_some_and(|label| labels.contains(label));
        if last_closed { display.last_cloudcli = None; }
        let closed = display.active.as_ref().is_some_and(|label| labels.contains(label));
        if closed {
            display.active = None;
            display.panel = true;
            display.switcher = false;
        }
        closed || last_closed
    };
    let window = app.get_window("main").ok_or("窗口不存在")?;
    layout(&window, app).map_err(error)?;
    Ok(closed)
}

#[tauri::command]
async fn catalog_diagnostics(webview: Webview, app: AppHandle) -> Result<catalog::Diagnostics, String> {
    trusted(&webview)?;
    Ok(app.state::<Host>().catalog.lock().await.diagnostics())
}

#[tauri::command]
async fn catalog_expire(webview: Webview, app: AppHandle) -> Result<(), String> {
    trusted(&webview)?;
    let state=app.state::<Host>();
    let _gate=state.gate.lock().await;
    // Verify native terminal state; never revoke a possibly rotated grant.
    state.catalog.lock().await.discard_terminal().await?;
    retire_catalog_views(&app, &[]).await?;
    *state.delivery.lock().await=distribution::Session::default();
    Ok(())
}

#[tauri::command]
async fn catalog_logout(webview: Webview, app: AppHandle) -> Result<(),String> {
    trusted(&webview)?;
    let state=app.state::<Host>();
    let _gate=state.gate.lock().await;
    retire_catalog_views(&app, &[]).await?;
    let mut session=state.catalog.lock().await;
    *state.delivery.lock().await=distribution::Session::default();
    session.logout().await
}

#[tauri::command]
async fn check_local_git(webview: Webview, app: AppHandle) -> Result<String, String> {
    trusted(&webview)?;
    diagnostics::operation(diagnostic_root(&app).ok(), "git", "check", async {
        release::check_git(&app.path().home_dir().map_err(error)?).await
    }).await
}

#[tauri::command]
async fn repair_local_git(webview: Webview, app: AppHandle, reinstall: bool) -> Result<String, String> {
    trusted(&webview)?;
    diagnostics::operation(diagnostic_root(&app).ok(), "git", "repair", async {
        release::prepare_git(&app.path().home_dir().map_err(error)?, reinstall).await
    }).await
}

#[tauri::command]
async fn repair_node_runtime(webview: Webview, app: AppHandle, reinstall: bool) -> Result<release::RuntimeStatus, String> {
    trusted(&webview)?;
    diagnostics::operation(diagnostic_root(&app).ok(), "node", "repair", async {
        let home=app.path().home_dir().map_err(error)?;
        release::prepare_runtime(&home, None, reinstall).await?;
        Ok(release::runtime_status(&home).await)
    }).await
}

#[tauri::command]
async fn prepare_local_git(webview: Webview, app: AppHandle) -> Result<String, String> {
    trusted(&webview)?;
    diagnostics::operation(diagnostic_root(&app).ok(), "git", "prepare", async {
        let home=app.path().home_dir().map_err(error)?;
        release::ensure_git(&home).await
    }).await
}

#[tauri::command]
async fn install_node_runtime(webview: Webview, app: AppHandle) -> Result<release::RuntimeStatus, String> {
    trusted(&webview)?;
    diagnostics::operation(diagnostic_root(&app).ok(), "node", "install", async {
        let home = app.path().home_dir().map_err(error)?;
        release::ensure_runtime(&home, None).await?;
        Ok(release::runtime_status(&home).await)
    }).await
}

#[tauri::command]
async fn cloudcli_latest(webview: Webview, app:AppHandle, tenant:Option<String>, channel:Option<String>) -> Result<distribution::Details, String> {
    trusted(&webview)?;
    diagnostics::operation(diagnostic_root(&app).ok(), "cloudcli", "check", async {
        let state=app.state::<Host>();
        let tenant=tenant.filter(|t|!t.is_empty()).ok_or("请先检查工作台授权。已有工作台可直接使用。")?;
        let mut employee=state.catalog.lock().await;
        let token=distribution::employee_access(&mut employee).await?;
        let mut session=state.delivery.lock().await;
        session.latest(token,&install_root(&app)?,&tenant,channel.as_deref().unwrap_or("stable")).await
    }).await
}

#[tauri::command]
async fn clear_cloudcli_dependency_cache(webview: Webview, app: AppHandle) -> Result<(),String> {
    trusted(&webview)?;
    let state = app.state::<Host>();
    let _guard = state.install.try_lock().map_err(|_| "CloudCLI 正在安装，请稍候")?;
    let root = install_root(&app)?;
    tokio::task::spawn_blocking(move || dependency_cache::clear(&root)).await.map_err(error)?
}

#[tauri::command]
async fn cloudcli_install(webview: Webview, app: AppHandle, selection: distribution::Selection, reinstall: Option<bool>) -> Result<String, String> {
    trusted(&webview)?;
    diagnostics::operation(diagnostic_root(&app).ok(), "cloudcli", "install", async {
        let version=selection.version.clone();
        let state = app.state::<Host>();
        let _guard = state.install.try_lock().map_err(|_| "CloudCLI 正在安装，请稍候")?;
        let root = install_root(&app)?;
        let home = app.path().home_dir().map_err(error)?;
        state.install_progress.begin(
            format!("cloudcli-install-{}", state.next.fetch_add(1, Ordering::Relaxed)),
            version.clone(),
        );
        let result = async {
            let (release,response)={
                let mut employee=state.catalog.lock().await;
                let token=distribution::employee_access(&mut employee).await?;
                let package=state.delivery.lock().await.package(token,&root,&selection).await?;
                package
            };
            release::install_or_repair_with_progress(&root, &home, &version, release, response, &state.install_progress, selection.downgrade_from.as_deref(), reinstall.unwrap_or(false), Some((&app,&selection))).await
        }.await;
        state.install_progress.phase(if result.is_ok() { "complete" } else { "failed" });
        result.map(|active| active.version)
    }).await
}

#[tauri::command]
fn cloudcli_install_progress(webview: Webview, app: AppHandle) -> Result<Option<release::InstallProgress>, String> {
    trusted(&webview)?;
    Ok(app.state::<Host>().install_progress.snapshot())
}

fn spawn_background(mut command: Command) -> std::io::Result<tokio::process::Child> {
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // The child must leave the app's session before executing CloudCLI.
        // This hook runs between fork and exec, using only async-signal-safe calls.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x00000008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }

    tokio::process::Command::from(command).spawn()
}

#[tauri::command]
async fn start_local(webview: Webview, app: AppHandle) -> Result<Local, String> {
    trusted(&webview)?;
    diagnostics::operation(diagnostic_root(&app).ok(), "cloudcli", "start", async {
        if let Some(found) = discover_impl(&app).await {
            return Ok(found);
        }
        let root = install_root(&app)?;
        std::fs::create_dir_all(&root).map_err(error)?;
        let gate = std::fs::OpenOptions::new().create(true).truncate(false).write(true)
            .open(root.join("start.lock")).map_err(error)?;
        gate.try_lock().map_err(|_| "另一个窗口正在启动 CloudCLI，请稍后重新发现")?;
        if let Some(found) = discover_impl(&app).await {
            return Ok(found);
        }

        launch(&app, &root).await
    }).await
}

#[tauri::command]
async fn control_local(webview: Webview, app: AppHandle, restart: bool, version: String, service_id: String) -> Result<Option<Local>, String> {
    trusted(&webview)?;
    let root = install_root(&app)?;
    let lock = |name: &str| -> Result<std::fs::File,String> {
        let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true)
            .open(root.join(name)).map_err(error)?;
        file.try_lock().map_err(|_| "正在安装或操作服务，请稍后再试")?;
        Ok(file)
    };
    let _start = lock("start.lock")?;
    let _install = lock("install.lock")?;
    let home = app.path().home_dir().map_err(error)?;
    if restart {
        if std::env::var_os("CLOUDCLI_BIN").is_some() { return Err("请先取消外部启动路径覆盖".into()); }
        let active=release::installed(&root)?.ok_or("请先安装托管版本")?;
        release::managed_node_command(&home,&root,&active).await?;
    }
    let current = discover_impl(&app).await.ok_or("未发现服务，请刷新")?;
    if current.url != "http://127.0.0.1:3001/" || current.health.version.as_deref()!=Some(version.as_str()) {
        return Err("服务已变化或不属于本机托管地址，请刷新".into());
    }
    service::stop(&root,&home,&version,&service_id).await?;
    if !restart { return Ok(None); }
    launch(&app,&root).await.map(Some).map_err(|e| format!("旧服务已停止，启动失败：{e}"))
}

async fn launch(app: &AppHandle, root: &Path) -> Result<Local,String> {
    let socket = std::net::TcpListener::bind(("127.0.0.1", 3001))
        .map_err(|_| "3001 端口已被占用，且不是已识别的 CloudCLI；请手动启动或连接".to_string())?;
    let home = app.path().home_dir().map_err(error)?;
    let mut command = if std::env::var_os("CLOUDCLI_BIN").is_some() {
        external_launcher(&home).await?.ok_or("未找到 CLOUDCLI_BIN")?
    } else if let Some(active) = release::installed(&root)? {
        let mut command = release::managed_node_command(&home,root,&active).await?;
        let entry=active.entry(&root)?;
        if entry.parent().and_then(Path::parent).is_some_and(|p|p.join("auth/desktop-proof.js").is_file()){
            let _=managed::prepare(&mut command);
        }
        if let Ok(folder)=diagnostic_root(app) {
            command.env("LINGMIAO_DESKTOP_DIAGNOSTICS",folder);
        }
        command.arg(entry);
        command
    } else {
        external_launcher(&home).await?.ok_or("未检测到 CloudCLI，请先从灵妙 OSS 安装")?
    };
    if let Some(claude) = agents::usable_claude_executable(&home).await {
        command.env("CLAUDE_CLI_PATH", claude);
    }
    command.arg("start").env("HOST", "127.0.0.1").env("SERVER_PORT", "3001").env("PORT", "3001")
        .current_dir(home);
    let target = normalize("http://127.0.0.1:3001/")?;
    drop(socket);
    // Keep the handle only for the readiness check. Dropping it leaves CloudCLI running.
    diagnostics::command_start(&command, "启动 CloudCLI");
    let mut child = spawn_background(command)
        .map_err(|e| { diagnostics::io_error("CloudCLI spawn", &e); "无法启动 CloudCLI，请检查 Node.js 和安装状态".to_string() })?;
    for _ in 0..30 {
        if let Some(status) = child.try_wait().map_err(error)? {
            diagnostics::note("cloudcli-exit", format!("exitCode={}", status.code().map(|n|n.to_string()).unwrap_or_else(||"-".into())));
            return Err("CloudCLI 启动进程退出，请导出诊断日志检查安装和运行环境".into());
        }
        if let Ok(health) = probe(&target).await {
            diagnostics::note("cloudcli-health", "ready");
            return Ok(local_info(app, &target, health));
        }
        tokio::time::sleep(Duration::from_millis(650)).await;
    }
    diagnostics::note("cloudcli-health", "readiness-timeout");
    Err("CloudCLI 尚未就绪，服务会在后台继续启动，请稍后重新发现".into())
}

#[tauri::command]
async fn local_agent(webview:Webview,app:AppHandle,agent:agents::Agent,action:String,edit:Option<agents::Edit>)->Result<serde_json::Value,String>{
    trusted(&webview)?;
    let component = match agent { agents::Agent::Claude => "claude", agents::Agent::Codex => "codex" };
    let verb = match action.as_str() { "inspect" => Some("check"), "install" => Some("install"), "repair" => Some("repair"), "update" => Some("update"), _ => None };
    let root = verb.and_then(|_|diagnostic_root(&app).ok());
    diagnostics::operation(root, component, verb.unwrap_or("other"), async {
        let host=app.state::<Host>();
        let _guard=host.agent_gate.try_lock().map_err(|_|"本机工具正在执行其他操作，请稍后重试")?;
        let home=app.path().home_dir().map_err(error)?;
        let task=agents::run(agent,&home,&action,edit);
        match action.as_str() {
            "inspect" | "test" => {
                let seconds=if action=="test" { 30 } else { 10 };
                tokio::time::timeout(Duration::from_secs(seconds),task).await
                    .map_err(|_|format!("检测超过 {seconds} 秒，请检查网络和工具配置后重试"))?
            }
            _=>task.await,
        }
    }).await
}

// Only the bundled shell can request the human-operated P0 browser.
#[tauri::command]
async fn open_chatgpt_chromium_poc(webview: Webview, app: AppHandle, login_mode: Option<bool>, resource_mode: Option<chromium_poc::ResourceMode>) -> Result<chromium_poc::BrowserStatus, String> {
    trusted(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        let home = app.path().home_dir().map_err(error)?;
        let data = app.path().app_data_dir().map_err(error)?;
        let host = app.state::<Host>();
        let mut browser = host.chromium_poc.lock().map_err(error)?;
        browser.set_mode(resource_mode.unwrap_or_default());
        if login_mode.unwrap_or(false) { browser.open_login(&home, &data) } else { browser.open(&home, &data) }
    }).await.map_err(error)?
}

#[tauri::command]
async fn chatgpt_chromium_resources(webview: Webview, app: AppHandle) -> Result<chromium_poc::Resources, String> {
    trusted(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        let host = app.state::<Host>();
        let result = match host.chromium_poc.try_lock() {
            Ok(mut browser) => browser.resources(),
            Err(_) => chromium_poc::Resources::status("busy"),
        };
        result
    }).await.map_err(error)
}

#[tauri::command]
async fn close_chatgpt_chromium(webview: Webview, app: AppHandle) -> Result<bool, String> {
    trusted(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        let host = app.state::<Host>();
        let mut browser = host.chromium_poc.lock().map_err(error)?;
        Ok(browser.shutdown())
    }).await.map_err(error)?
}

#[tauri::command]
async fn clear_chatgpt_chromium_cache(webview: Webview, app: AppHandle) -> Result<usize, String> {
    trusted(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        let data = app.path().app_data_dir().map_err(error)?;
        let host = app.state::<Host>();
        let mut browser = host.chromium_poc.lock().map_err(error)?;
        browser.clear_cache(&data)
    }).await.map_err(error)?
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![workspace_devtools, diagnostic_mark, diagnostic_read, diagnostic_export, open_chatgpt_chromium_poc, chatgpt_chromium_resources, close_chatgpt_chromium, clear_chatgpt_chromium_cache, check_local_git, repair_local_git, repair_node_runtime, select_product, refresh_workspace, open_chatgpt_browser, local_agent, health, check_connection, connect, workspace_theme, switcher, switcher_action, panel, discover, start_local, control_local, cloudcli_status, prepare_local_git, install_node_runtime, cloudcli_latest, cloudcli_install, cloudcli_install_progress, clear_cloudcli_dependency_cache, workspace_settings, desktop_update_check, desktop_update_download, desktop_update_progress, desktop_update_open_browser, open_desktop_releases, open_downloads, catalog_start, catalog_poll, catalog_cancel, catalog_restore, catalog_instances, catalog_logout, catalog_expire, catalog_diagnostics, catalog_maintain, catalog_keepalive, distribution::distribution_account])
        .setup(|app| {
            // Acquire the per-user lease before any window, vault or refresh task.
            match single_instance::InstanceGuard::acquire(&app.path().app_data_dir()?)? {
                single_instance::Launch::Secondary => std::process::exit(0),
                single_instance::Launch::Primary(guard) => { app.manage(guard); }
            }
            app.manage(Host {
                catalog: tokio::sync::Mutex::new(catalog::Session::new(&app.path().app_local_data_dir()?)),
                ..Host::default()
            });
            let activation_host = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    if activation_host.state::<single_instance::InstanceGuard>().take_activation() {
                        if let Some(window) = activation_host.get_window("main") {
                            let _ = window.show();
                            let _ = window.unminimize();
                            let _ = window.set_focus();
                        }
                    }
                }
            });
            let window = tauri::window::WindowBuilder::new(app, "main")
                .title("灵妙").inner_size(1200.0, 800.0).min_inner_size(650.0, 450.0);
            #[cfg(target_os = "macos")]
            let window = window.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
            let window = window.build()?;
            let size = dimensions(&window)?;
            let builder = WebviewBuilder::new(SHELL, WebviewUrl::App("index.html".into()))
                .devtools(false)
                .on_navigation(|url| url.scheme() == "tauri" ||
                    ((url.scheme() == "http" || url.scheme() == "https") && url.host_str() == Some("tauri.localhost")))
                .on_new_window(|_, _| NewWindowResponse::Deny);
            window.add_child(builder, LogicalPosition::new(0.0, 0.0), size)?;
            // The tray may hide the shell and throttle JS timers. Keep IAM
            // refresh native, while the trusted shell handles visible expiry.
            let employee_host = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    let state=employee_host.state::<Host>();
                    if let Ok(mut account)=state.catalog.try_lock() {
                        let _=account.keepalive().await;
                    };
                }
            });
            let handle = app.handle().clone();
            let w = window.clone();
            window.on_window_event(move |event| match event {
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                    if let Err(e) = layout(&w, &handle) { eprintln!("layout: {e}"); }
                }
                WindowEvent::CloseRequested { api, .. } => { api.prevent_close(); let _ = w.hide(); }
                _ => {}
            });
            let show = MenuItem::with_id(app, "show", "显示灵妙", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "退出灵妙", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &quit])?;
            let mut rgba = Vec::with_capacity(16*16*4);
            for y in 0..16 { for x in 0..16 {
                let visible = (3..13).contains(&x) && (3..13).contains(&y);
                rgba.extend_from_slice(&[35, 99, 215, if visible {255} else {0}]);
            }}
            TrayIconBuilder::new().icon(tauri::image::Image::new_owned(rgba, 16, 16))
                .menu(&menu).tooltip("灵妙")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => { if let Some(w) = app.get_window("main") { let _ = w.show(); let _ = w.set_focus(); } }
                    "quit" => app.exit(0),
                    _ => {}
                }).build(app)?;
            Ok(())
        }).build(tauri::generate_context!()).expect("error building Lingmiao").run(|app, event| {
            #[cfg(target_os="macos")]
            if matches!(event, tauri::RunEvent::Reopen { .. }) {
                if let Some(window) = app.get_window("main") {
                    let _ = window.show();
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                }
            }
            if matches!(event, tauri::RunEvent::Exit) {
                let host = app.state::<Host>();
                if let Ok(mut browser) = host.chromium_poc.lock() {
                    browser.shutdown();
                };
            }
        });
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn background_service_survives_launcher_exit() {
        const PID_FILE: &str = "LINGMIAO_TEST_BACKGROUND_PID_FILE";
        const TEST_NAME: &str = "tests::background_service_survives_launcher_exit";

        if let Some(path) = std::env::var_os(PID_FILE) {
            tauri::async_runtime::block_on(async {
                let mut command = Command::new("/bin/sleep");
                command.arg("20");
                let child = spawn_background(command).unwrap();
                std::fs::write(path, child.id().unwrap().to_string()).unwrap();
            });
            return;
        }

        let directory = tempfile::tempdir().unwrap();
        let pid_file = directory.path().join("service.pid");
        let launcher = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST_NAME])
            .env(PID_FILE, &pid_file)
            .output()
            .unwrap();
        assert!(launcher.status.success(), "{:?}", launcher);
        let pid: libc::pid_t = std::fs::read_to_string(pid_file).unwrap().parse().unwrap();
        // The launcher has already exited. The only process signalled here is our test child.
        assert!(pid > 0);
        let session = unsafe { libc::getsid(pid) };
        let stopped = unsafe { libc::kill(pid, libc::SIGTERM) };
        assert_eq!(session, pid, "background service must have its own live session");
        assert_eq!(stopped, 0, "background service must outlive its launcher");
    }
    #[test]
    fn enterprise_and_personal_views_of_same_origin_stay_isolated() {
        let mut layout = Layout::default();
        let url = normalize("https://team.example/").unwrap();
        assert!(layout.remember(url.clone(), "workspace-1".into(), None).is_empty());
        assert!(layout.remember(url.clone(), "workspace-catalog-2".into(), Some("id".into())).is_empty());
        assert_eq!(layout.workspaces.len(), 2);
        let retired = layout.remember(url, "workspace-catalog-3".into(), Some("id".into()));
        assert_eq!(retired.len(), 1);
        assert_eq!(retired[0].label, "workspace-catalog-2");
        assert!(layout.workspaces.iter().any(|w| w.label == "workspace-1"));
    }
    #[test]
    fn directory_reconciliation_ignores_personal_views_and_checks_both_id_and_url() {
        let mut layout = Layout::default();
        let url = |host| normalize(&format!("https://{host}.example.test/")).unwrap();
        layout.remember(url("personal"), "manual".into(), None);
        layout.remember(url("same"), "kept".into(), Some("same".into()));
        layout.remember(url("moved"), "changed-id".into(), Some("old-id".into()));
        layout.remember(url("old"), "changed-url".into(), Some("moved".into()));
        let allowed: Vec<catalog::Instance> = serde_json::from_str(r#"[
            {"instanceId":"same","name":"renamed","origin":"https://same.example.test"},
            {"instanceId":"new-id","name":"B","origin":"https://moved.example.test"},
            {"instanceId":"moved","name":"C","origin":"https://elsewhere.example.test"}
        ]"#).unwrap();
        assert_eq!(layout.revoked_catalog_labels(&allowed), ["changed-id", "changed-url"]);
        assert_eq!(layout.revoked_catalog_labels(&[]), ["kept", "changed-id", "changed-url"]);
    }
    #[test]
    fn chatgpt_navigation_excludes_local_and_unrelated_origins() {
        assert!(chatgpt_navigation(&Url::parse("https://chatgpt.com/").unwrap()));
        assert!(!chatgpt_navigation(&Url::parse("https://chatgpt.com.evil.test/").unwrap()));
        assert!(!chatgpt_navigation(&Url::parse("http://127.0.0.1:3001/").unwrap()));
    }

    #[test]
    fn chatgpt_external_links_are_separate_from_privileged_navigation() {
        for link in ["https://github.com/example/repo/pull/1", "https://cnb.cool/example/repo", "https://example.org/"] {
            let url = Url::parse(link).unwrap();
            assert!(chatgpt_external_link(&url));
            assert!(!chatgpt_navigation(&url));
        }
        for link in ["javascript:alert(1)", "file:///tmp/test", "tauri://localhost/", "https://tauri.localhost/", "https://user:secret@example.org/", "http://example.org/", "https://chatgpt.com/c/example"] {
            assert!(!chatgpt_external_link(&Url::parse(link).unwrap()));
        }
    }

    #[test]
    fn chatgpt_runner_navigation_stays_internal_and_external_intent_is_explicit() {
        for address in ["https://web-sandbox.oaiusercontent.com/runner", "https://cdn.oaistatic.com/assets", "about:blank", "about:srcdoc"] {
            let url = Url::parse(address).unwrap();
            assert!(chatgpt_content_navigation(&url));
            assert!(chatgpt_link_intent(&url).is_none());
        }
        let external = Url::parse("https://github.com/example/repo").unwrap();
        assert!(!chatgpt_content_navigation(&external));
        let mut intent = Url::parse("lingmiao-external://open/").unwrap();
        intent.query_pairs_mut().append_pair("url", external.as_str());
        assert_eq!(chatgpt_link_intent(&intent), Some(external));
        for target in ["file:///tmp/a", "https://tauri.localhost/", "https://chatgpt.com/", "https://user:pass@example.com/"] {
            let mut intent = Url::parse("lingmiao-external://open/").unwrap();
            intent.query_pairs_mut().append_pair("url", target);
            assert!(chatgpt_link_intent(&intent).is_none());
        }
    }

    #[test]
    fn workspace_height_is_independent_of_the_switcher() {
        for height in [450.0, 800.0, 1440.0] {
            let before = Layout { active: Some("workspace".into()), ..Default::default() };
            let opened = Layout { switcher: true, ..before.clone() };
            let geometry = |layout: &Layout| {
                let origin = shell_height(height, layout.panel || layout.active.is_none());
                (origin, height-origin)
            };
            assert_eq!(geometry(&before), (40.0, height-40.0));
            assert_eq!(geometry(&opened), geometry(&before));
        }
    }

    #[test]
    fn keeps_recent_workspaces_and_replaces_reauthenticated_views() {
        let mut layout = Layout::default();
        let target = |number| normalize(&format!("https://machine-{number}.example/")).unwrap();
        for number in 0..WORKSPACE_LIMIT {
            assert!(layout.remember(target(number), number.to_string(), None).is_empty());
        }
        assert!(layout.remember(target(0), "0".into(), None).is_empty());
        let retired = layout.remember(target(WORKSPACE_LIMIT), "new-machine".into(), None);
        assert_eq!(retired.iter().map(|item| item.label.as_str()).collect::<Vec<_>>(), ["1"]);

        let retired = layout.remember(target(0), "signed-in-again".into(), None);
        assert_eq!(retired.iter().map(|item| item.label.as_str()).collect::<Vec<_>>(), ["0"]);
        assert_eq!(layout.workspaces.last().unwrap().label, "signed-in-again");
        assert_eq!(layout.workspaces.len(), WORKSPACE_LIMIT);
    }

}

