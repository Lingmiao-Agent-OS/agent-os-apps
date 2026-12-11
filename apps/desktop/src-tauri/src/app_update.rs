//! Stable platform-specific desktop release discovery and verified download.
use serde::Serialize;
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
fn version_key(value:&str) -> Option<[u64;3]> {
    let fields:Vec<_>=value.split('.').collect();
    if fields.len()!=3 { return None; }
    let mut out=[0;3];
    for (i,v) in fields.into_iter().enumerate() {
        if v.is_empty() || !v.bytes().all(|b|b.is_ascii_digit()) || (v.len()>1 && v.starts_with('0')) {return None;}
        out[i]=v.parse().ok()?;
    }
    Some(out)
}
#[derive(Debug)]
struct Artifact { version:String, name:String, url:String, sha256:String, size:u64 }
fn select(releases:&Value, platform:Platform) -> Result<Option<Artifact>,String> {
    let rows=releases.as_array().filter(|v|v.len()<=100).ok_or("正式版列表格式无效")?;
    let mut best:Option<([u64;3],&str,&Value)>=None;
    for row in rows {
        if row["draft"]!=false || row["prerelease"]!=false {continue;}
        let Some(tag)=row["tag_name"].as_str() else {continue;};
        let Some(version)=tag.strip_prefix('v').and_then(|s|s.strip_suffix(platform.suffix())) else {continue;};
        let Some(key)=version_key(version) else {continue;};
        if best.as_ref().is_some_and(|(k,_,_)|*k==key) {return Err("正式版本标签重复".into());}
        if best.as_ref().is_none_or(|(k,_,_)|key>*k) { best=Some((key,version,row)); }
    }
    let Some((_,version,row))=best else {return Ok(None);};
    let assets=row["assets"].as_array().ok_or("正式版本缺少安装包")?;
    let matches:Vec<_>=assets.iter().filter(|a|a["name"].as_str().is_some_and(|n|platform.matches(version,n))).collect();
    if matches.len()!=1 {return Err("正式版本安装包缺失或不唯一".into());}
    let a=matches[0];
    let name=a["name"].as_str().unwrap_or_default();
    let tag=row["tag_name"].as_str().unwrap_or_default();
    let url=format!("{REPO}/releases/download/{tag}/{name}");
    let hash=a["digest"].as_str().and_then(|v|v.strip_prefix("sha256:"))
        .filter(|v|v.len()==64&&v.bytes().all(|b|b.is_ascii_hexdigit())).ok_or("安装包缺少发布 SHA-256")?;
    let size=a["size"].as_u64().filter(|v|*v>0&&*v<=MAX_BYTES).ok_or("安装包大小无效")?;
    if a["state"]!="uploaded" || a["browser_download_url"]!=url {return Err("正式安装包来源不符合发布契约".into());}
    Ok(Some(Artifact{version:version.into(),name:name.into(),url,sha256:hash.to_ascii_lowercase(),size}))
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
async fn latest(platform:Platform)->Result<Option<Artifact>,String> {
    let mut response=client(false)?.get(API).header("Accept","application/vnd.github+json")
        .header("Cache-Control","no-cache").send().await.map_err(|_|"无法访问灵妙正式发布源，请检查网络")?;
    if !response.status().is_success(){return Err(format!("正式版本查询返回 HTTP {}",response.status().as_u16()));}
    let mut data=Vec::new();
    while let Some(chunk)=response.chunk().await.map_err(|_|"正式版本列表读取失败")? {
        if data.len()+chunk.len()>4*1024*1024 {return Err("正式版本列表过大".into());}
        data.extend_from_slice(&chunk);
    }
    select(&serde_json::from_slice(&data).map_err(|_|"正式版本列表解析失败")?,platform)
}
#[derive(Serialize)]
#[serde(rename_all="camelCase")]
pub struct UpdateStatus {
    current_version:String, platform:String, latest_version:Option<String>,
    available:bool, supported:bool, size:Option<u64>,
}
pub async fn check(current:&str)->Result<UpdateStatus,String> {
    let key=version_key(current).ok_or("当前灵妙版本格式无效")?;
    let Some(platform)=Platform::current() else {return Ok(UpdateStatus{
        current_version:current.into(),platform:"当前平台".into(),latest_version:None,
        available:false,supported:false,size:None
    });};
    let candidate=latest(platform).await?;
    let available=candidate.as_ref().and_then(|a|version_key(&a.version)).is_some_and(|v|v>key);
    Ok(UpdateStatus{current_version:current.into(),platform:platform.label().into(),
        latest_version:candidate.as_ref().map(|a|a.version.clone()),available,supported:true,size:candidate.map(|a|a.size)})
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

pub async fn download(root:&Path,current:&str,expected:&str,report:impl Fn(&'static str,u64,Option<u64>))->Result<PathBuf,String>{
    let platform=Platform::current().ok_or("当前平台暂无桌面正式安装包")?;
    let key=version_key(current).ok_or("当前灵妙版本格式无效")?;
    let a=latest(platform).await?.ok_or("未找到正式安装包")?;
    if a.version!=expected || version_key(&a.version).is_none_or(|v|v<=key) {
        return Err("正式版本已变化或不高于当前版本，请重新检查".into());
    }
    if !root.is_dir(){return Err("系统下载目录不可用".into());}
    let target=root.join(&a.name);
    if target.exists(){return Err("下载目录已有同名安装包，请先核对或移走原文件；不会覆盖".into());}
    let mut temp=tempfile::Builder::new().prefix(".lingmiao-update-").tempfile_in(root).map_err(|_|"无法创建下载临时文件")?;
    let mut response=client(true)?.get(&a.url).header("Accept-Encoding","identity").send().await.map_err(|_|"无法下载正式安装包")?;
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
        assert_eq!(select(&rows,Platform::MacArm64).unwrap().unwrap().version,"1.10.0");
        assert_eq!(select(&rows,Platform::WindowsX64).unwrap().unwrap().version,"2.0.0");
        assert!(select(&json!([release("1.0.0",Platform::WindowsX64)]),Platform::MacArm64).unwrap().is_none());
    }
    #[test]
    fn rejects_untrusted_asset_and_metadata(){
        let original=release("1.2.3",Platform::MacArm64);
        for (field,value) in [("browser_download_url",json!("https://example.test/malicious.dmg")),
            ("digest",json!("sha256:bad")),("size",json!(MAX_BYTES+1)),("state",json!("new")),
            ("name",json!("../lingmiao.dmg"))] {
            let mut row=original.clone();row["assets"][0][field]=value;
            assert!(select(&json!([row]),Platform::MacArm64).is_err(),"{field}");
        }
        assert!(select(&json!([original.clone(),original]),Platform::MacArm64).is_err());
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
