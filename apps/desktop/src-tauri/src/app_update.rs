//! Channel-specific desktop release discovery and verified download.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{io::Write, path::{Path, PathBuf}, time::Duration};
use url::Url;

const REPO: &str = "https://github.com/Lingmiao-Agent-OS/agent-os-apps";
const API: &str = "https://api.github.com/repos/Lingmiao-Agent-OS/agent-os-apps/releases?per_page=100";
const MAX_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
enum Platform { MacArm64, WindowsX64 }
impl Platform {
    fn current() -> Option<Self> {
        if cfg!(all(target_os="macos",target_arch="aarch64")) { Some(Self::MacArm64) }
        else if cfg!(all(target_os="windows",target_arch="x86_64")) { Some(Self::WindowsX64) }
        else { None }
    }
    fn suffix(self) -> &'static str {
        match self { Self::MacArm64 => "-macos-arm64", Self::WindowsX64 => "-windows-x64" }
    }
    fn label(self) -> &'static str {
        match self { Self::MacArm64 => "macOS ARM64", Self::WindowsX64 => "Windows x64" }
    }
    fn matches(self, version:&str, name:&str) -> bool {
        match self {
            Self::MacArm64 => name.strip_prefix(&format!("lingmiao_{version}_aarch64_"))
                .and_then(|v|v.strip_suffix(".dmg"))
                .is_some_and(|v|v.len()==12 && v.bytes().all(|b|b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
            Self::WindowsX64 => name == format!("lingmiao_{version}_x64-setup.exe"),
        }
    }
}
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Channel { Stable, Preview }

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage { Beta(u32), Rc(u32), Stable }
type Version = ([u64; 3], Stage);

fn version_key(value: &str) -> Option<Version> {
    let (base, stage) = match value.split_once('-') {
        None => (value, Stage::Stable),
        Some((base, suffix)) => {
            let (kind, n) = suffix.split_once('.')?;
            if n.starts_with('0') || n.len() > 9 || !n.bytes().all(|b|b.is_ascii_digit()) {
                return None;
            }
            let index = n.parse().ok()?;
            (base, match kind {
                "beta" => Stage::Beta(index),
                "rc" => Stage::Rc(index),
                _ => return None,
            })
        }
    };
    let mut parts = base.split('.');
    let mut numbers = [0; 3];
    for number in &mut numbers {
        let part = parts.next()?;
        if (part.len() > 1 && part.starts_with('0')) || !part.bytes().all(|b|b.is_ascii_digit()) {
            return None;
        }
        *number = part.parse().ok()?;
    }
    if parts.next().is_some() { return None; }
    Some((numbers, stage))
}

// Returning from a preview to the current stable build is the only permitted downgrade.
fn transition(current: &str, target: &str, channel: Channel) -> Result<(bool, bool), String> {
    let from = version_key(current).ok_or("当前灵妙版本格式无效")?;
    let to = version_key(target).ok_or("发布版本格式无效")?;
    if (to.1 == Stage::Stable) != (channel == Channel::Stable) {
        return Err("版本与发行渠道不一致".into());
    }
    let rollback = from.1 != Stage::Stable && channel == Channel::Stable && to < from;
    Ok((to > from || rollback, rollback))
}

#[derive(Debug)]
struct Artifact {
    version: String, name: String, url: String, sha256: String, size: u64,
    published_at: Option<String>, release_notes: Option<String>,
}
fn select(releases: &Value, platform: Platform, channel: Channel) -> Result<Option<Artifact>, String> {
    let rows = releases.as_array().filter(|v|v.len()<=100).ok_or("版本列表格式无效")?;
    let preview = channel == Channel::Preview;
    let mut best: Option<(Version, &str, &Value)> = None;
    let mut seen = std::collections::BTreeSet::new();
    for row in rows {
        if row["draft"] != false || row["prerelease"] != preview {continue;}
        let Some(tag) = row["tag_name"].as_str() else {continue;};
        let Some(version) = tag.strip_prefix('v').and_then(|s|s.strip_suffix(platform.suffix())) else {continue;};
        let Some(key) = version_key(version) else {continue;};
        if (key.1 != Stage::Stable) != preview {continue;}
        if !seen.insert(key) {return Err("版本标签重复".into());}
        if best.as_ref().is_none_or(|(k,_,_)|key>*k) {best=Some((key,version,row));}
    }
    let Some((_,version,row))=best else {return Ok(None);};
    let assets=row["assets"].as_array().ok_or("发布版本缺少安装包")?;
    let matches:Vec<_>=assets.iter().filter(|a|a["name"].as_str().is_some_and(|n|platform.matches(version,n))).collect();
    if matches.len()!=1 {return Err("发布版本安装包缺失或不唯一".into());}
    let a=matches[0];
    let name=a["name"].as_str().unwrap_or_default();
    let tag=row["tag_name"].as_str().unwrap_or_default();
    let url=format!("{REPO}/releases/download/{tag}/{name}");
    let hash=a["digest"].as_str().and_then(|v|v.strip_prefix("sha256:"))
        .filter(|v|v.len()==64&&v.bytes().all(|b|b.is_ascii_hexdigit())).ok_or("安装包缺少发布 SHA-256")?;
    let size=a["size"].as_u64().filter(|v|*v>0&&*v<=MAX_BYTES).ok_or("安装包大小无效")?;
    if a["state"]!="uploaded" || a["browser_download_url"]!=url {return Err("安装包来源不符合发布契约".into());}
    Ok(Some(Artifact{version:version.into(),name:name.into(),url,sha256:hash.to_ascii_lowercase(),size,
        published_at:row["published_at"].as_str().map(str::to_owned),
        release_notes:row["body"].as_str().map(|s|s.chars().take(4096).collect()),
    }))
}
fn client(download:bool) -> Result<reqwest::Client,String> {
    let policy=if download {
        reqwest::redirect::Policy::custom(|attempt| {
            let u=attempt.url();
            if attempt.previous().len()<5 && trusted_redirect(u) {attempt.follow()}
            else {attempt.error("Untrusted release redirect")}
        })
    } else {reqwest::redirect::Policy::none()};
    reqwest::Client::builder().https_only(true).redirect(policy)
        .user_agent("Lingmiao-Desktop-Update").timeout(Duration::from_secs(if download {600} else {15}))
        .build().map_err(|_|"无法初始化版本检查".into())
}
fn trusted_redirect(u:&Url)->bool {
    u.scheme()=="https" && u.port().is_none() && u.username().is_empty()
        && u.password().is_none() && u.fragment().is_none()
        && matches!(u.host_str(),Some("release-assets.githubusercontent.com"|"objects.githubusercontent.com"|"github-releases.githubusercontent.com"))
}
async fn latest(platform:Platform,channel:Channel)->Result<Option<Artifact>,String> {
    let mut response=client(false)?.get(API).header("Accept","application/vnd.github+json")
        .header("Cache-Control","no-cache").send().await.map_err(|_|"无法访问灵妙发布源，请检查网络")?;
    if !response.status().is_success(){return Err(format!("发布版本查询返回 HTTP {}",response.status().as_u16()));}
    let mut data=Vec::new();
    while let Some(chunk)=response.chunk().await.map_err(|_|"发布版本列表读取失败")? {
        if data.len()+chunk.len()>4*1024*1024 {return Err("发布版本列表过大".into());}
        data.extend_from_slice(&chunk);
    }
    select(&serde_json::from_slice(&data).map_err(|_|"发布版本列表解析失败")?,platform,channel)
}
#[derive(Serialize)]
#[serde(rename_all="camelCase")]
pub struct UpdateStatus {
    current_version:String, platform:String, latest_version:Option<String>,
    available:bool, supported:bool, size:Option<u64>, downgrade:bool,
    published_at:Option<String>, release_notes:Option<String>, sha256:Option<String>,
}
pub async fn check(current:&str,channel:Channel)->Result<UpdateStatus,String> {
    let mut status = UpdateStatus {
        current_version:current.into(), platform:"当前平台".into(), latest_version:None,
        available:false, supported:false, size:None, downgrade:false,
        published_at:None, release_notes:None, sha256:None,
    };
    let Some(platform) = Platform::current() else {return Ok(status);};
    status.platform = platform.label().into();
    status.supported = true;
    if let Some(a) = latest(platform,channel).await? {
        (status.available,status.downgrade) = transition(current,&a.version,channel)?;
        status.latest_version = Some(a.version);
        status.size = Some(a.size);
        status.published_at = a.published_at;
        status.release_notes = a.release_notes;
        status.sha256 = Some(a.sha256);
    }
    Ok(status)
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase", deny_unknown_fields)]
pub struct Selection {
    pub version: String,
    channel: Channel,
    sha256: String,
    downgrade_from: Option<String>,
}
impl Selection {
    fn validate(&self, current:&str, a:&Artifact)->Result<(),String> {
        let (available, downgrade) = transition(current,&a.version,self.channel)?;
        if !available || a.version != self.version || a.sha256 != self.sha256 {
            return Err("版本或安装包已变化，请重新检查".into());
        }
        if self.downgrade_from.as_deref() != downgrade.then_some(current) {
            return Err("请重新确认回退版本".into());
        }
        Ok(())
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all="camelCase")]
pub struct DownloadProgress {
    pub version:String, pub phase:&'static str, pub running:bool,
    pub received_bytes:u64, pub total_bytes:Option<u64>,
}

// Preserve platform download trust checks. Do not remove quarantine or launch
// an unsigned installer from the privileged shell. Failure to apply metadata
// fails closed and the user can use the normal browser download path.
fn mark_download(path:&Path)->Result<(),String> {
    #[cfg(target_os="macos")]
    {
        use std::{process::{Command,Stdio},time::{SystemTime,UNIX_EPOCH}};
        let now=SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_|"系统时间无效")?.as_secs();
        let status=Command::new("/usr/bin/xattr").args(["-w","com.apple.quarantine",&format!("0081;{now:x};Lingmiao;")])
            .arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()
            .map_err(|_|"无法写入 macOS 下载安全标记，请改用浏览器下载")?;
        if !status.success(){return Err("无法写入 macOS 下载安全标记，请改用浏览器下载".into());}
    }
    #[cfg(target_os="windows")]
    {
        let mut stream=path.as_os_str().to_os_string();
        stream.push(":Zone.Identifier");
        std::fs::write(PathBuf::from(stream),b"[ZoneTransfer]\r\nZoneId=3\r\n")
            .map_err(|_|"无法写入 Windows 下载区域标记，请改用浏览器下载")?;
    }
    #[cfg(not(any(target_os="macos",target_os="windows")))]
    {let _=path;return Err("该平台暂不支持客户端下载安装包".into());}
    #[allow(unreachable_code)]
    Ok(())
}

// sha2 0.11 returns hybrid-array Array, which does not implement LowerHex.
fn verify_payload(received:u64,expected_size:u64,sha:Sha256,expected_hash:&str)->Result<(),String>{
    let digest=sha.finalize().iter().map(|byte|format!("{byte:02x}")).collect::<String>();
    if received!=expected_size || digest!=expected_hash {
        return Err("安装包 SHA-256 或长度不匹配，未保留文件".into());
    }
    Ok(())
}

pub async fn download(root:&Path,current:&str,selection:&Selection,report:impl Fn(&'static str,u64,Option<u64>))->Result<PathBuf,String>{
    let platform=Platform::current().ok_or("当前平台暂无桌面安装包")?;
    let a=latest(platform,selection.channel).await?.ok_or("当前渠道未找到安装包")?;
    selection.validate(current,&a)?;
    if !root.is_dir(){return Err("系统下载目录不可用".into());}
    let target=root.join(&a.name);
    if target.exists(){return Err("下载目录已有同名安装包，请先核对或移走原文件；不会覆盖".into());}
    let mut temp=tempfile::Builder::new().prefix(".lingmiao-update-").tempfile_in(root).map_err(|_|"无法创建下载临时文件")?;
    let mut response=client(true)?.get(&a.url).header("Accept-Encoding","identity").send().await.map_err(|_|"无法下载安装包")?;
    if !response.status().is_success(){return Err(format!("安装包下载返回 HTTP {}",response.status().as_u16()));}
    if response.content_length().is_some_and(|n|n!=a.size){return Err("安装包长度与发布记录不符".into());}
    let mut received=0u64;let mut sha=Sha256::new();
    report("downloading",0,Some(a.size));
    while let Some(chunk)=response.chunk().await.map_err(|_|"下载中断，请重新尝试")? {
        received=received.checked_add(chunk.len() as u64).filter(|n|*n<=a.size).ok_or("安装包长度超限")?;
        sha.update(&chunk);
        temp.write_all(&chunk).map_err(|_|"写入下载文件失败")?;
        report("downloading",received,Some(a.size));
    }
    report("verifying",received,Some(a.size));
    verify_payload(received,a.size,sha,&a.sha256)?;
    temp.as_file().sync_all().map_err(|_|"下载文件同步失败")?;
    mark_download(temp.path())?;
    temp.persist_noclobber(&target).map_err(|_|"保存失败或同名文件已存在，未覆盖原文件")?;
    report("complete",received,Some(a.size));
    Ok(target)
}

pub fn releases_url()->Result<Url,String>{Url::parse(&format!("{REPO}/releases")).map_err(|_|"发布地址无效".into())}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn release(version:&str,platform:Platform)->Value{
        let tag=format!("v{version}{}",platform.suffix());
        let name=match platform{
            Platform::MacArm64=>format!("lingmiao_{version}_aarch64_123456abcdef.dmg"),
            Platform::WindowsX64=>format!("lingmiao_{version}_x64-setup.exe"),
        };
        json!({"tag_name":tag,"draft":false,"prerelease":false,"assets":[{
            "name":name,"state":"uploaded","size":123,"digest":format!("sha256:{}","a".repeat(64)),
            "browser_download_url":format!("{REPO}/releases/download/{tag}/{name}")}]})
    }
    #[test]
    fn selects_highest_stable_for_exact_platform(){
        let mut preview=release("9.0.0",Platform::MacArm64);preview["prerelease"]=json!(true);
        let mut draft=release("10.0.0",Platform::MacArm64);draft["draft"]=json!(true);
        let rows=json!([release("1.2.0",Platform::MacArm64),release("1.10.0",Platform::MacArm64),
            release("2.0.0",Platform::WindowsX64),preview,draft]);
        assert_eq!(select(&rows,Platform::MacArm64,Channel::Stable).unwrap().unwrap().version,"1.10.0");
        assert_eq!(select(&rows,Platform::WindowsX64,Channel::Stable).unwrap().unwrap().version,"2.0.0");
        assert!(select(&json!([release("1.0.0",Platform::WindowsX64)]),Platform::MacArm64,Channel::Stable).unwrap().is_none());
    }
    #[test]
    fn preview_is_opt_in_and_platform_specific() {
        let p = Platform::MacArm64;
        let preview = |version, platform| {
            let mut row = release(version, platform);
            row["prerelease"] = json!(true);
            row["published_at"] = json!("2026-12-12T00:00:00Z");
            row["body"] = json!("修复更新页");
            row
        };
        let mut draft = preview("2.0.0-rc.1",p);
        draft["draft"] = json!(true);
        let rows = json!([preview("1.2.4-rc.2",p),preview("1.2.4-rc.10",p),
            preview("1.2.4-beta.99",p),release("1.2.3",p),draft,
            release("9.0.0-rc.1",p),preview("9.0.0",p),preview("9.0.0-rc.1",Platform::WindowsX64)]);
        let a = select(&rows,p,Channel::Preview).unwrap().unwrap();
        assert_eq!(a.version,"1.2.4-rc.10");
        assert_eq!(a.release_notes.as_deref(),Some("修复更新页"));
        assert_eq!(select(&rows,p,Channel::Stable).unwrap().unwrap().version,"1.2.3");
        assert!(select(&json!([release("1.2.3",p)]),p,Channel::Preview).unwrap().is_none());
        assert_eq!(transition("1.2.4-rc.10","1.2.4",Channel::Stable).unwrap(),(true,false));
        assert_eq!(transition("1.2.4","1.2.4-rc.10",Channel::Preview).unwrap(),(false,false));
        for bad in ["1.2.4-rc.01","1.2.4-beta.0","1.2.4-rc.1+test","1.2.4-alpha.1"] {
            assert!(version_key(bad).is_none());
        }
    }

    #[test]
    fn rollback_is_pinned_and_requires_separate_consent() {
        let p = Platform::WindowsX64;
        let a = select(&json!([release("1.2.3",p)]),p,Channel::Stable).unwrap().unwrap();
        let mut request = Selection {version:a.version.clone(),channel:Channel::Stable,
            sha256:a.sha256.clone(),downgrade_from:None};
        assert!(request.validate("1.2.4-rc.1",&a).is_err());
        request.downgrade_from = Some("1.2.4-rc.1".into());
        assert!(request.validate("1.2.4-rc.1",&a).is_ok());
        assert!(request.validate("1.2.4-rc.2",&a).is_err());
        assert!(request.validate("1.2.4",&a).is_err());
        request.sha256 = "b".repeat(64);
        assert!(request.validate("1.2.4-rc.1",&a).is_err());
    }

    #[test]
    fn rejects_untrusted_asset_and_metadata(){
        let original=release("1.2.3",Platform::MacArm64);
        for (field,value) in [("browser_download_url",json!("https://example.test/malicious.dmg")),
            ("digest",json!("sha256:bad")),("size",json!(MAX_BYTES+1)),("state",json!("new")),
            ("name",json!("../lingmiao.dmg"))] {
            let mut row=original.clone();row["assets"][0][field]=value;
            assert!(select(&json!([row]),Platform::MacArm64,Channel::Stable).is_err(),"{field}");
        }
        assert!(select(&json!([original.clone(),original]),Platform::MacArm64,Channel::Stable).is_err());
        for v in ["1.2.3-beta","1.2.3.4","01.2.3","../1.2.3","1.2","+1.2.3"] {assert!(version_key(v).is_none());}
    }
    #[test]
    fn verifies_streamed_sha256_and_size_before_activation(){
        // Published SHA-256 test vectors, including leading zero nibbles.
        let expected="ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let streamed=||{let mut sha=Sha256::new();sha.update(b"a");sha.update(b"bc");sha};
        assert!(verify_payload(3,3,streamed(),expected).is_ok());
        assert!(verify_payload(2,3,streamed(),expected).is_err());
        assert!(verify_payload(3,3,streamed(),&"0".repeat(64)).is_err());
        assert!(verify_payload(0,0,Sha256::new(),"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855").is_ok());
    }
    #[test]
    fn restricts_cdn_redirects(){
        assert!(trusted_redirect(&Url::parse("https://release-assets.githubusercontent.com/a?x=y").unwrap()));
        for raw in ["https://release-assets.githubusercontent.com.evil.test/a","http://release-assets.githubusercontent.com/a",
            "https://a@release-assets.githubusercontent.com/a","https://release-assets.githubusercontent.com:8443/a",
            "https://github.com/other/repo"] {assert!(!trusted_redirect(&Url::parse(raw).unwrap()));}
    }
}
