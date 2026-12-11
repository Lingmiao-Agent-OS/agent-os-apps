'use strict';
const $ = id => document.getElementById(id);
const invoke = (cmd, args={}) => {
  if (!window.__TAURI__?.core) return Promise.reject(new Error('请从 Tauri 客户端运行，而不是普通浏览器'));
  return window.__TAURI__.core.invoke(cmd,args);
};
if (navigator.platform.startsWith('Mac')) document.documentElement.classList.add('mac');
const KEY = 'lingmiao.shell.connections.v1';
function load() {
  try {
    const data = JSON.parse(localStorage.getItem(KEY) || '{}');
    return {items:Array.isArray(data.items)?data.items.filter(x=>x&&typeof x.id==='string'&&typeof x.name==='string'&&typeof x.url==='string'):[],last:typeof data.last==='string'?data.last:null,theme:['light','dark','system'].includes(data.theme)?data.theme:'dark'};
  } catch { return {items:[],last:null,theme:'dark'}; }
}
const state=load();
let active=null, editing=null, busy=false, poll=null, expanded=true, panelMode='connect';
let cloudcli=null, candidate=null, switcherOpen=false;
let installSnapshot=null, installPollBusy=false, installRequested=false;
const installLabels={checking:'检查环境与版本',downloading:'下载安装包',checksum:'校验安装包',dependencies:'安装依赖与原生模块',verifying:'验证版本及服务启动',activating:'激活已验证版本',complete:'安装完成',failed:'安装失败',fetching:'正在获取 npm 依赖',nativeModules:'正在准备原生模块',lifecycle:'正在执行安装脚本',npmError:'npm 报告错误，等待退出结果',processOutput:'安装进程有新输出'};
const connectionDialog=$('connection-dialog');
function save(){localStorage.setItem(KEY,JSON.stringify(state));}
function notice(msg,err=false){$('notice').textContent=String(msg||'');$('notice').dataset.error=String(err);}
function status(text,ok=false){$('status').textContent=text;$('dot').dataset.ok=String(ok);}
const themes=document.querySelectorAll('input[name="theme"]');
const systemAppearance=window.matchMedia('(prefers-color-scheme: dark)');
let observedTheme=null, themeRevision=0, themeInFlight=false;
function appearance(){
  if(state.theme==='system') delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme=state.theme;
  for(const theme of themes) theme.checked=theme.value===state.theme;
}
function requestThemeSync(){
  observedTheme=null;
  themeRevision++;
  void syncWorkspaceTheme();
}
async function syncWorkspaceTheme(){
  if(!active || themeInFlight)return;
  const current=active, revision=themeRevision;
  themeInFlight=true;
  try{
    const desired=observedTheme===null?state.theme:null;
    const result=await invoke('workspace_theme',{desired});
    if(!result || active!==current || themeRevision!==revision)return;
    if(desired===null && result.mode!==observedTheme){
      state.theme=result.mode;
      appearance();
      save();
    }
    observedTheme=result.mode;
    const dark=state.theme==='dark' || (state.theme==='system' && systemAppearance.matches);
    if(result.dark!==dark)observedTheme=null;
  }catch{
    // A workspace can be navigating or waiting for sign-in. Retry while it is active.
  }finally{
    themeInFlight=false;
  }
}

function normalize(raw){
  let u;
  try{u=new URL(raw.trim());}
  catch{throw Error('请输入完整的 CloudCLI 服务地址，例如 https://cloudcli.example.com/');}
  if(!u.hostname||u.username||u.password||u.search||u.hash||['tauri.localhost','ipc.localhost','asset.localhost','app.localhost'].includes(u.hostname)||!(u.protocol==='https:'||u.protocol==='http:'&&['127.0.0.1','localhost','[::1]'].includes(u.hostname))) throw Error('远程需 HTTPS；本地 HTTP 仅允许回环地址；地址不得包含凭证、查询参数或片段');
  return u.href.replace(/\/+$/,'')+'/';
}
function label(item){return item.name||item.url;}
function render(){
  const root=$('connections');root.replaceChildren();
  for(const item of state.items){
    const row=document.createElement('div');row.className='instance';
    const details=document.createElement('div');details.className='details';
    const name=document.createElement('strong');name.textContent=label(item);
    const url=document.createElement('small');url.textContent=item.url;details.append(name,url);row.append(details);
    for(const [title,fn] of [['连接',()=>run(()=>connect(item))],['编辑',()=>edit(item)],['删除',()=>{if(active?.id===item.id){notice('先切换到另一连接，再删除当前记录',true);return;}state.items=state.items.filter(x=>x.id!==item.id);if(state.last===item.id)state.last=null;save();render();}]]){
      const b=document.createElement('button');b.textContent=title;b.onclick=fn;b.disabled=busy;row.append(b);
    }
    root.append(row);
  }
  if(!state.items.length){const p=document.createElement('p');p.className='muted';p.textContent='还没有保存的连接。';root.append(p);}
  $('back').hidden=!active;
  $('enterprise-login').hidden=!active?.enterprise;
  $('enterprise-login').disabled=busy;
  $('current').setAttribute('aria-expanded',String(switcherOpen));
  $('settings').setAttribute('aria-expanded',String(expanded && panelMode==='settings'));
  for(const id of ['discover','start','test','new','reconnect','back','current','settings','cancel','checkRelease','installRelease','get-node','recheck-runtime'])$(id).disabled=busy;
  if(cloudcli && !cloudcli.installedVersion && !cloudcli.externalDetected && !cloudcli.running) $('start').disabled=true;
  if(cloudcli?.runtime.problem || installSnapshot?.running || installRequested) $('installRelease').disabled=true;
  for(const field of $('editor').elements) field.disabled=busy;
  connectionDialog.setAttribute('aria-busy',String(busy && connectionDialog.open));
}
async function run(fn){
  if(busy)return;busy=true;render();
  try{await fn();}catch(e){
    const message=e?.message||String(e);
    if(connectionDialog.open) connectionFeedback(message,true);
    else if(switcherOpen) $('quick-notice').textContent=message;
    else notice(message,true);
    if(!active)status('未连接');
  }
  finally{busy=false;render();}
}
async function showPanel(mode){
  panelMode=mode;await invoke('panel',{open:true});expanded=true;
  hideQuickSwitcher();
  $('panel').hidden=false;$('heading').textContent=mode==='settings'?'灵妙设置':'选择你的工作环境';$('preferences').hidden=mode!=='settings';
  $('client-actions').hidden=mode!=='settings';
  $('intro').hidden=mode==='settings';
  render();
  window.scrollTo(0,0);
  $('heading').focus();
  await refreshCloudcli();
}
async function closePanel(){
  if(!active)return;
  await invoke('panel',{open:false});
  expanded=false;
  hideQuickSwitcher();
  $('panel').hidden=true;
  render();
}
function hideQuickSwitcher(){
  switcherOpen=false;
  $('quick-switcher').hidden=true;
  $('quick-notice').textContent='';
}
function quickRow(name, address, selected, action){
  const button=document.createElement('button');
  button.className='quick-row';
  if(selected)button.setAttribute('aria-current','true');
  const title=document.createElement('strong');
  title.textContent=name;
  const detail=document.createElement('small');
  detail.textContent=address;
  button.append(title,detail);
  button.onclick=action;
  return button;
}
async function toggleSwitcher(){
  if(switcherOpen){
    await invoke('switcher',{open:false});
    hideQuickSwitcher();
    $('current').focus();
    return;
  }
  const list=$('quick-connections');
  list.replaceChildren();
  if(!state.items.some(item=>item.id==='local')){
    list.append(quickRow('本地 CloudCLI','发现或启动本机服务',false,
      ()=>run(()=>local('start_local'))));
  }
  for(const item of state.items){
    const selected=active?.id===item.id;
    list.append(quickRow(label(item),item.url,selected,
      ()=>run(()=>selected && !expanded ? toggleSwitcher() : connect(item))));
  }
  await invoke('switcher',{open:true});
  switcherOpen=true;
  $('quick-switcher').hidden=false;
  (list.querySelector('[aria-current]') || list.firstElementChild).focus();
}
async function connect(item, saveConnection=false, credentials=null, reload=false, enterpriseLogin=false){
  const url=normalize(item.url);
  status('切换中');
  if(switcherOpen)$('quick-notice').textContent='';
  try{
    // A per-attempt verifier never enters saved connection metadata or a URL.
    const enterpriseVerifier=enterpriseLogin?Array.from(crypto.getRandomValues(new Uint8Array(32)),b=>b.toString(16).padStart(2,'0')).join(''):null;
    await invoke('connect',{url,credentials,reload,enterpriseVerifier});
    active={...item,url};
    if(saveConnection){
      const index=state.items.findIndex(saved=>saved.id===item.id);
      if(index===-1)state.items.push(active);
      else state.items[index]=active;
    }
    state.last=active.id;save();
    $('currentName').textContent=label(active);status('工作区已打开');
    expanded=false;$('panel').hidden=true;
    hideQuickSwitcher();
    if(connectionDialog.open)connectionDialog.close();
    notice('');startPoll();requestThemeSync();
  }catch(e){status(active?'旧工作区保留':'连接失败');if(!expanded && !switcherOpen)await showPanel(panelMode);throw e;}
}
async function refreshActiveHealth(){
  const current=active;
  if(!current || busy)return;
  try{
    await invoke('health',{url:current.url});
    if(active===current && !busy)status('服务可达',true);
  }catch{
    if(active===current && !busy)status('连接异常 · 可重试');
  }
}
function startPoll(){
  clearInterval(poll);
  setTimeout(refreshActiveHealth,0);
  poll=setInterval(refreshActiveHealth,15000);
}

function connectionFeedback(message='', error=false){
  const feedback=$('connection-feedback');
  feedback.textContent=message;
  feedback.dataset.error=String(error);
}
function edit(item){
  editing=item?.id??null;
  $('editor').reset();
  $('connection-title').textContent=item?'编辑连接':'添加连接';
  $('name').value=item?.name||'';
  $('url').value=item?.url||'';
  $('login-fields').hidden=!!item?.enterprise;
  $('enterprise-hint').hidden=!item?.enterprise;
  connectionFeedback();
  connectionDialog.showModal();
}
async function checkConnection(url){
  connectionFeedback('正在检查目标 CloudCLI……');
  const result=await invoke('check_connection',{url});
  const version=result.health.version?' · '+result.health.version:'';
  $('login-fields').hidden=!!result.enterpriseSso;
  $('enterprise-hint').hidden=!result.enterpriseSso;
  if(result.enterpriseSso){
    $('username').value='';$('password').value='';
    connectionFeedback(result.ownerReady?'服务可达'+version+'。将通过系统浏览器进行 Agent-OS 企业登录。':'实例 Owner 未初始化，请联系管理员。',!result.ownerReady);
  }else connectionFeedback(result.needsSetup
    ? '服务可达'+version+'。打开后请在目标机创建首个 CloudCLI 账号。'
    : '服务可达'+version+'。可使用目标机上的 CloudCLI 账号登录。');
  return result;
}

function showCloudcli(){
  if(!cloudcli)return;
  const {installedVersion,externalDetected,externalVersion,running,runtime}=cloudcli;
  $('installedVersion').textContent=(installedVersion || (externalDetected?(externalVersion||'版本未知')+' · 已有安装':'尚未安装'));
  $('runningVersion').textContent=(running ? (running.health.version||'版本未知')+' · '+running.url : '未发现服务');
  $('runtime-guide').hidden=!runtime.problem;
  $('runtime-problem').textContent=runtime.problem||'';
  $('start').textContent=running?'连接本机':'启动本机';
  $('installRelease').hidden=!candidate;
  $('installRelease').disabled=Boolean(runtime.problem)||busy||Boolean(installSnapshot?.running)||installRequested;
  $('installRelease').textContent=candidate?(installedVersion?'更新至 '+candidate:'安装 '+candidate):'安装 CloudCLI';
}
async function refreshCloudcli(){
  cloudcli=await invoke('cloudcli_status');
  showCloudcli();
}
function newer(version,current){
  const a=version.split('.').map(BigInt),b=current.split('.').map(BigInt);
  for(let i=0;i<4;i++){
    const x=a[i]??0n,y=b[i]??0n;
    if(x!==y)return x>y;
  }
  return false;
}
async function checkRelease(refresh=true){
  candidate=null;showCloudcli();
  $('releaseInfo').textContent='正在检查灵妙 OSS 正式版……';
  try{
    if(refresh)await refreshCloudcli();
    const {version}=await invoke('cloudcli_latest');
    if(!cloudcli.installedVersion || newer(version,cloudcli.installedVersion))candidate=version;
    $('releaseInfo').textContent=candidate?'OSS 正式版 '+version:'已安装版本已达到 OSS 正式版 '+version;
  }catch(e){
    $('releaseInfo').textContent='检查失败，可以重新检查。';
    throw e;
  }finally{showCloudcli();}
}
$('checkRelease').onclick=()=>run(()=>checkRelease());
$('get-node').onclick=()=>run(()=>invoke('open_node_download'));
$('recheck-runtime').onclick=()=>run(async()=>{
  notice('');
  await refreshCloudcli();
  if(cloudcli.runtime.problem)return;
  if(!cloudcli.installedVersion && !cloudcli.externalDetected && !cloudcli.running){
    await checkRelease(false);
  }else{
    notice('Node.js '+cloudcli.runtime.nodeVersion+' 和 npm 已就绪。');
  }
});
function renderInstallProgress(p){
  if(!p)return;
  installSnapshot=p;
  $('install-progress').hidden=false;
  $('install-phase').textContent=(installLabels[p.phase]||'安装状态')+' · '+p.version;
  const end=p.running?Date.now():p.updatedAt;
  $('install-elapsed').textContent=Math.max(0,Math.floor((end-p.startedAt)/1000))+' 秒';
  const bar=$('install-bar');
  if(p.phase==='downloading' && p.totalBytes>0){
    bar.value=Math.min(100,100*p.receivedBytes/p.totalBytes);
  }else if(p.phase==='complete'){bar.value=100;}
  else if(!p.running){bar.value=0;}
  else{bar.removeAttribute('value');}
  const quiet=Math.max(0,Math.floor((Date.now()-p.updatedAt)/1000));
  $('install-detail').textContent=p.phase==='downloading'
    ? (p.receivedBytes/1048576).toFixed(1)+' MB'+(p.totalBytes?' / '+(p.totalBytes/1048576).toFixed(1)+' MB':'')
    : p.running?(quiet>=30?'最近 '+quiet+' 秒暂无新活动；仍在等待安装进程。':'正在执行当前阶段，依赖安装无法预估总量。')
      : p.phase==='failed'?'安装未通过，保留上一次已激活版本；请检查下方活动和错误提示。':'已通过版本与服务检查。';
  $('install-log').textContent=(p.activity||[]).map(e=>new Date(e.at).toLocaleTimeString()+'  '+(installLabels[e.kind]||'安装进程活动')).join('\n');
  $('install-progress').dataset.failed=String(p.phase==='failed');
  showCloudcli();
}
async function pollInstallProgress(){
  if(installPollBusy)return;
  installPollBusy=true;
  try{const p=await invoke('cloudcli_install_progress');if(p)renderInstallProgress(p);}
  catch{if(installRequested||installSnapshot?.running)$('install-detail').textContent='暂时无法读取安装状态，操作可能仍在运行。';}
  finally{installPollBusy=false;}
}
setInterval(()=>{void pollInstallProgress();},1000);
void pollInstallProgress();
$('installRelease').onclick=()=>run(async()=>{
  if(!candidate || cloudcli?.runtime.problem)return;
  notice('');
  $('releaseInfo').textContent='正在下载并安装 CloudCLI '+candidate+'，可能需要几分钟……';
  let version;
  installRequested=true;
  $('install-progress').hidden=false;
  $('install-phase').textContent='检查环境与版本';
  $('install-bar').removeAttribute('value');
  try{version=await invoke('cloudcli_install',{version:candidate});}
  catch(e){$('releaseInfo').textContent='安装未通过，请查看进度和错误提示后重试。';throw e;}
  finally{installRequested=false;await pollInstallProgress();}
  candidate=null;
  cloudcli={...cloudcli,installedVersion:version};
  showCloudcli();
  $('releaseInfo').textContent='已安装 '+version+'。新版本将在下次从灵妙安装目录启动时使用。';
  await refreshCloudcli();
});
async function local(cmd){
  notice(cmd==='start_local'?'正在启动本机服务……':'正在查找本机实例……');
  const found=await invoke(cmd);if(!found)throw Error('未发现本机 CloudCLI');
  if(cloudcli){cloudcli.running=found;showCloudcli();}
  const item={id:'local',name:'本地 CloudCLI',url:normalize(found.url)};
  state.items=state.items.filter(x=>x.id!=='local');state.items.unshift(item);save();await connect(item);
}
$('current').onclick=()=>run(toggleSwitcher);
$('manage-connections').onclick=()=>run(()=>showPanel('connect'));
$('settings').onclick=()=>run(()=>showPanel('settings'));
$('back').onclick=()=>run(closePanel);
document.addEventListener('keydown',event=>{
  if(event.key!=='Escape' || connectionDialog.open || busy)return;
  if(switcherOpen){
    event.preventDefault();
    run(toggleSwitcher);
  }else if(expanded && active){
    event.preventDefault();
    run(closePanel);
  }
});
// Catalog authorization is kept separate from manual connection metadata.
const catalogKey='lingmiao.shell.catalog.origin.v1';
let catalogEpoch=0,catalogTimer=null,catalogRunning=false,catalogCancelling=false;
try{
  const config=JSON.parse(localStorage.getItem(catalogKey)||'{}');
  $('catalog-issuer').value=typeof config.issuer==='string'?config.issuer:'';
  $('catalog-console').value=typeof config.console==='string'?config.console:'';
}catch{}
$('catalog-settings').open=!$('catalog-issuer').value||!$('catalog-console').value;
function catalogFeedback(message){$('catalog-feedback').textContent=message;}
function catalogControls(){
  $('catalog-discover').disabled=catalogRunning||catalogCancelling;
  $('catalog-cancel').hidden=!catalogRunning;
  $('catalog-issuer').disabled=catalogRunning||catalogCancelling;
  $('catalog-console').disabled=catalogRunning||catalogCancelling;
}
function stopCatalog(){
  catalogRunning=false;
  clearTimeout(catalogTimer);
  catalogTimer=null;
  $('catalog-code').hidden=true;
  $('catalog-user-code').textContent='';
  catalogControls();
}
function renderCatalog(rows){
  const root=$('catalog-instances');root.replaceChildren();
  for(const item of rows){
    const row=document.createElement('div');row.className='instance';
    const details=document.createElement('div');details.className='details';
    const title=document.createElement('strong');title.textContent=item.name;
    const address=document.createElement('small');address.textContent=item.origin;
    details.append(title,address);row.append(details);
    const button=document.createElement('button');button.type='button';button.textContent='连接';
    button.onclick=()=>run(async()=>{
      const url=normalize(item.origin);
      const result=await invoke('check_connection',{url});
      if(!result.enterpriseSso||!result.ownerReady||result.needsSetup)
        throw Error('该实例尚未启用企业模式或 Owner 未就绪，请联系管理员。');
      const existing=state.items.find(x=>x.enterprise&&normalize(x.url)===url);
      await connect({id:existing?.id||crypto.randomUUID(),name:item.name,url,enterprise:true},true,null,true,true);
    });
    row.append(button);root.append(row);
  }
  catalogFeedback(rows.length?'请选择已授权的实例。连接时仍需完成该实例的安全认证。':'当前员工没有已授权的可用实例。请联系管理员。');
}
async function pollCatalog(epoch,delay){
  if(epoch!==catalogEpoch||!catalogRunning)return;
  catalogTimer=setTimeout(async()=>{
    if(epoch!==catalogEpoch||!catalogRunning)return;
    try{
      const result=await invoke('catalog_poll');
      if(epoch!==catalogEpoch||!catalogRunning)return;
      if(result.status==='waiting'){void pollCatalog(epoch,Math.max(1000,result.retryAfterMs));return;}
      if(result.status!=='ready'||!Array.isArray(result.instances))throw Error('目录返回无效');
      stopCatalog();renderCatalog(result.instances);
    }catch(e){
      if(epoch!==catalogEpoch)return;
      stopCatalog();catalogFeedback(e?.message||String(e));
    }
  },delay);
}
$('catalog-discover').onclick=async()=>{
  if(catalogRunning||catalogCancelling)return;
  const issuer=$('catalog-issuer').value.trim(),consoleOrigin=$('catalog-console').value.trim();
  if(!issuer||!consoleOrigin){$('catalog-settings').open=true;catalogFeedback('请填写可信的 IAM 与 Console 地址。');return;}
  const epoch=++catalogEpoch;
  catalogRunning=true;catalogControls();$('catalog-instances').replaceChildren();
  catalogFeedback('正在打开系统浏览器进行员工认证……');
  try{
    const started=await invoke('catalog_start',{issuer,console:consoleOrigin});
    if(epoch!==catalogEpoch)return;
    localStorage.setItem(catalogKey,JSON.stringify({issuer,console:consoleOrigin}));
    $('catalog-user-code').textContent=started.userCode;
    $('catalog-code').hidden=false;
    catalogFeedback('请在系统浏览器输入上方校验码并确认授权，返回灵妙即可。');
    void pollCatalog(epoch,Math.max(1000,started.retryAfterMs));
  }catch(e){if(epoch===catalogEpoch){stopCatalog();catalogFeedback(e?.message||String(e));}}
};
$('catalog-cancel').onclick=async()=>{
  if(!catalogRunning)return;
  ++catalogEpoch;catalogCancelling=true;stopCatalog();catalogFeedback('正在取消认证……');
  try{await invoke('catalog_cancel');catalogFeedback('已取消本次目录认证，可关闭浏览器页面。');}
  catch{catalogFeedback('取消未确认，请重启灵妙后重试。');}
  finally{catalogCancelling=false;catalogControls();}
};
catalogControls();
$('discover').onclick=()=>run(()=>local('discover'));
$('start').onclick=()=>run(()=>local('start_local'));
$('new').onclick=()=>edit(null);
$('cancel').onclick=()=>connectionDialog.close();
connectionDialog.addEventListener('cancel',event=>{if(busy)event.preventDefault();});
connectionDialog.addEventListener('close',()=>{
  editing=null;
  $('editor').reset();
  connectionFeedback();
  if(expanded)$('new').focus();
});
$('url').oninput=()=>{connectionFeedback();$('login-fields').hidden=false;$('enterprise-hint').hidden=true;};
$('test').onclick=()=>run(()=>checkConnection(normalize($('url').value)));
$('editor').onsubmit=e=>{e.preventDefault();run(async()=>{
  const name=$('name').value.trim(),url=normalize($('url').value);
  if(!name)throw Error('请输入连接名称');
  const existing=state.items.find(item=>item.id===editing);
  const result=await checkConnection(url);
  const username=$('username').value.trim(),password=$('password').value;
  if(result.enterpriseSso){
    if(!result.ownerReady)throw Error('实例 Owner 尚未初始化，请联系管理员。');
    const item={id:editing||crypto.randomUUID(),name,url,enterprise:true};
    connectionFeedback('正在打开系统浏览器，请核对客户端校验码。');
    await connect(item,true,null,true,true);
    return;
  }
  if(Boolean(username)!==Boolean(password))throw Error('请同时填写用户名和密码');
  if(result.needsSetup && (username||password)){
    throw Error('目标机还没有账号。请清空账号密码后连接，在 CloudCLI 中创建首个账号。');
  }
  if(!result.needsSetup && !username && (!existing || normalize(existing.url)!==url)){
    throw Error('请填写目标机上的 CloudCLI 用户名和密码。');
  }
  const item={id:editing||crypto.randomUUID(),name,url};
  const credentials=username?{username,password}:null;
  if(credentials)connectionFeedback('正在登录目标 CloudCLI……');
  try{
    await connect(item,true,credentials);
  }finally{
    $('password').value='';
  }
});};
for(const theme of themes) theme.onchange=()=>{
  state.theme=theme.value;
  save();
  appearance();
  requestThemeSync();
};
$('reconnect').onclick=()=>run(async()=>{if(!active)throw Error('请先选择连接');await connect(active,false,null,true);});
$('enterprise-login').onclick=()=>run(async()=>{if(!active?.enterprise)throw Error('请先选择企业实例');await connect(active,false,null,true,true);});
appearance();render();
setInterval(syncWorkspaceTheme,500);
systemAppearance.addEventListener('change',()=>{
  if(state.theme==='system')requestThemeSync();
});
invoke('plugin:app|version').then(version=>{
  $('app-version').textContent='灵妙 '+version+' · 开发预览';
}).catch(error=>console.warn('无法读取应用版本',error));
const last=state.items.find(x=>x.id===state.last);
run(async()=>{
  if(last){
    try{await connect(last);return;}
    catch(e){notice(e?.message||String(e),true);}
  }
  await refreshCloudcli();
  if(!cloudcli.installedVersion && !cloudcli.externalDetected && !cloudcli.running && !cloudcli.runtime.problem) await checkRelease(false);
});
