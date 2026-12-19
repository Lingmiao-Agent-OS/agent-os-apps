'use strict';
const $ = id => document.getElementById(id);
const invoke = (cmd, args={}) => {
  if (!window.__TAURI__?.core) return Promise.reject(new Error('请从 Tauri 客户端运行，而不是普通浏览器'));
  const request=window.__TAURI__.core.invoke(cmd,args);
  if(!['distribution_account','cloudcli_latest','cloudcli_install'].includes(cmd))return request;
  return request.catch(error=>{
    const match=/^\[DELIVERY_(NETWORK|SERVICE|AUTH)\] (.+)$/.exec(error?.message||String(error));
    if(!match)throw error;
    throw Object.assign(new Error(match[2]),{delivery:match[1]});
  });
};
const isMac=navigator.platform.startsWith('Mac');
if(isMac)document.documentElement.classList.add('mac');
const isOwnerTarget=item=>item?.id==='local'&&item.url==='http://127.0.0.1:3001/'&&!item.enterprise;
const KEY = 'lingmiao.shell.connections.v1';
function load() {
  try {
    const data = JSON.parse(localStorage.getItem(KEY) || '{}');
    return {items:Array.isArray(data.items)?data.items.filter(x=>x&&typeof x.id==='string'&&typeof x.name==='string'&&typeof x.url==='string'):[],last:typeof data.last==='string'?data.last:null,appChannel:data.appChannel==='preview'?'preview':'stable',theme:['light','dark','system'].includes(data.theme)?data.theme:'dark',autoCheck:data.autoCheck!==false};
  } catch { return {items:[],last:null,theme:'dark',appChannel:'stable',autoCheck:true}; }
}
const state=load();
const CHROMIUM_PREFS_KEY='lingmiao.shell.chromium-preferences.v1';
const chromiumModes={saving:'节能',balanced:'均衡',performance:'性能优先'};
const chromiumLimits=[0,1024,2048,3072,4096,6144,8192];
function loadChromiumPrefs(){
  const defaults={mode:'balanced',warningMib:2048,hideOnSwitch:true,autoCache:false,nextCacheAt:0};
  try{
    const saved=JSON.parse(localStorage.getItem(CHROMIUM_PREFS_KEY)||'{}');
    return {mode:Object.hasOwn(chromiumModes,saved.mode)?saved.mode:defaults.mode,
      warningMib:chromiumLimits.includes(saved.warningMib)?saved.warningMib:defaults.warningMib,
      hideOnSwitch:saved.hideOnSwitch!==false,autoCache:saved.autoCache===true,
      nextCacheAt:Number.isFinite(saved.nextCacheAt)&&saved.nextCacheAt>=0?saved.nextCacheAt:0};
  }catch{return defaults;}
}
const chromiumPrefs=loadChromiumPrefs();
let chromiumSnapshot=null, chromiumPolling=false,cacheCleanupBusy=false;
const CACHE_INTERVAL=7*24*60*60*1000;
function persistChromiumPrefs(){try{localStorage.setItem(CHROMIUM_PREFS_KEY,JSON.stringify(chromiumPrefs));}catch{}}
function chromiumOverLimit(){
  return chromiumPrefs.warningMib>0&&chromiumSnapshot?.state==='running'&&Number.isFinite(chromiumSnapshot.rssMib)&&chromiumSnapshot.rssMib>=chromiumPrefs.warningMib;
}
function formatChromiumMemory(mib){
  return Number.isFinite(mib)?(mib>=1024?(mib/1024).toFixed(2)+' GiB':Math.round(mib)+' MiB'):'—';
}
function renderChromiumResources(){
  if(!isMac)return;
  const sample=chromiumSnapshot;
  const running=sample?.state==='running';
  const states={idle:'未运行',pending:'正在启动',busy:'正在处理',unavailable:'暂时无法采集',unsupported:'当前平台不支持'};
  $('chromium-resource-state').textContent=running?'运行中':states[sample?.state]||'等待采集';
  $('chromium-memory').textContent=running?formatChromiumMemory(sample.rssMib):'—';
  $('chromium-cpu').textContent=running&&Number.isFinite(sample.cpuPercent)?sample.cpuPercent.toFixed(1)+'%':'—';
  $('chromium-process-count').textContent=running&&Number.isInteger(sample.processCount)?String(sample.processCount):'—';
  const mode=sample?.loginMode?'登录兼容模式（原生默认）':chromiumModes[sample?.mode]||'';
  $('chromium-mode-active').textContent=running?'当前：'+mode+(sample.loginMode||sample.mode!==chromiumPrefs.mode?' · 所选模式下次正常启动生效':''):'所选模式将在下次启动生效';
  const exceeds=chromiumOverLimit();
  $('chromium-resource-warning').hidden=!exceeds;
  $('chromium-resource-warning').textContent=exceeds?'内存占用已达到预警阈值（'+formatChromiumMemory(chromiumPrefs.warningMib)+'）。可先完成当前任务，再正常退出释放资源。不会自动终止。':'';
  $('chromium-toolbar-warning').hidden=!exceeds;
  $('chromium-toolbar-warning').title=exceeds?'Chromium 内存约 '+formatChromiumMemory(sample.rssMib)+'，查看资源管理':'';
  $('chromium-resource-mode').disabled=busy;
  $('chromium-memory-limit').disabled=busy;
  $('chromium-hide-on-switch').disabled=busy;
  $('chromium-auto-cache').disabled=busy||cacheCleanupBusy;
  $('chromium-cache-schedule').textContent=chromiumPrefs.autoCache?'每 7 天检查一次，仅在没有受管实例且专用 Profile 未被占用时清理缓存。':'自动清理未开启。';
  $('chromium-resource-refresh').disabled=busy||chromiumPolling;
  $('chromium-close').disabled=busy||!(running||sample?.state==='pending'||sample?.mode);
  $('chromium-cache-clear').disabled=busy||cacheCleanupBusy||sample?.state!=='idle';
}
async function refreshChromiumResources(){
  if(!isMac||chromiumPolling)return;
  chromiumPolling=true;
  try{
    const sample=await invoke('chatgpt_chromium_resources');
    if(sample?.state==='busy'){
      // Avoid presenting an old sample as a current reading during a command.
      chromiumSnapshot={...sample};
    }else chromiumSnapshot=sample||{state:'unavailable'};
  }catch{chromiumSnapshot={state:'unavailable'};}
  finally{chromiumPolling=false;renderChromiumResources();}
  void maybeAutoCleanChromium();
}
async function maybeAutoCleanChromium(){
  if(!isMac||busy||cacheCleanupBusy||!chromiumPrefs.autoCache||chromiumSnapshot?.state!=='idle'||Date.now()<chromiumPrefs.nextCacheAt)return;
  cacheCleanupBusy=true;
  // Defer/retry at most daily if an external instance holds the lock.
  chromiumPrefs.nextCacheAt=Date.now()+24*60*60*1000;persistChromiumPrefs();renderChromiumResources();
  try{
    const count=await invoke('clear_chatgpt_chromium_cache');
    chromiumPrefs.nextCacheAt=Date.now()+CACHE_INTERVAL;
    if(count)$('chromium-poc-result').textContent='定期清理：已清理 '+count+' 个可再生成的缓存目录。';
  }catch(error){$('chromium-poc-result').textContent='定期清理已推迟：'+(error?.message||String(error));}
  finally{cacheCleanupBusy=false;persistChromiumPrefs();renderChromiumResources();}
}
const ONBOARD_KEY='lingmiao.shell.onboarding.v1';
function readOnboarding(){
  try{
    const data=JSON.parse(localStorage.getItem(ONBOARD_KEY)||'null');
    if(data&&['choose','local','remote'].includes(data.mode)){
      return {mode:data.mode,dismissed:!!data.dismissed,done:!!data.done,claude:!!data.claude,codex:!!data.codex};
    }
  }catch{}
  return {mode:'choose',dismissed:state.items.length>0,done:false,claude:true,codex:true};
}
let onboarding=readOnboarding(), preparing=false;
let environmentBusy=false,environmentStarted=false;
function saveOnboarding(){try{localStorage.setItem(ONBOARD_KEY,JSON.stringify(onboarding));}catch{}}

let active=null, editing=null, busy=false, poll=null, expanded=true, panelMode='connect';
let cloudcli=null, candidate=null, switcherOpen=false, nativeSwitcherRows=[];
let product='cloudcli', switcherKind='environment';
let installSnapshot=null, installPollBusy=false, installRequested=false;
let pane='workbench',localCheckPromise=null,checkingCloudcli=false,checkingApp=false,checkingAll=false;
let appStatus=null,appCandidate=null,appDownloading=false,appBrowserOpening=false,appProgress=null,downloadedVersion=null,appPollBusy=false;
const maintenance=window.LingmiaoMaintenance;
const updateDialog=$('update-confirm');
$('app-channel').value=state.appChannel;
const channelName=channel=>channel==='preview'?'预览版（Beta / RC）':'正式版';
function confirmUpdate(title,warning,button,cancelLabel='取消'){
  if(updateDialog.open)return Promise.resolve(false);
  $('update-title').textContent=title;
  $('update-warning').textContent=warning;
  $('update-accept').textContent=button;
  updateDialog.querySelector('button[value="cancel"]').textContent=cancelLabel;
  updateDialog.returnValue='cancel';
  return new Promise(resolve=>{
    // Finish before the browser queues 'close'. A rapid reopen must never
    // consume the previous dialog's decision.
    const form=updateDialog.querySelector('form');
    function finish(event){
      event.preventDefault();
      const accept=event.type==='submit'&&event.submitter?.value==='accept';
      form.removeEventListener('submit',finish);
      updateDialog.removeEventListener('cancel',finish);
      updateDialog.close(accept?'accept':'cancel');
      resolve(accept);
    }
    form.addEventListener('submit',finish);
    updateDialog.addEventListener('cancel',finish);
    updateDialog.showModal();
  });
}
function confirmChannel(product,channel){
  return confirmUpdate(product+' · 切换至'+channelName(channel),
    channel==='preview'?'预览版可能存在兼容问题，适合提前验证新功能。切换后只检查版本，不会自动安装。'
      :'切换后只检查正式版。若要安装较早的正式版，还需单独确认回退。','切换渠道');
}
function confirmReturn(product,current,target,action){
  return confirmUpdate(product+' · 回退到正式版',
    '将从 '+current+' 回退到 '+target+'。较早的版本可能无法读取新设置，请先保存工作并备份数据。'+action,
    '确认回退至 '+target);
}
function releaseDetails(prefix,info){
  const box=$(prefix+'-metadata');
  box.hidden=!info;
  box.querySelector('details').open=false;
  const date=Date.parse(info?.publishedAt);
  $(prefix+'-published').textContent=!info?'':Number.isFinite(date)
    ?'发布于 '+new Date(date).toLocaleString('zh-CN',{hour12:false}):'未提供发布时间';
  $(prefix+'-notes').textContent=info?.releaseNotes?.trim()||(info?'此版本未提供更新说明。':'');
}
const installLabels={platformLockRestored:'已补齐 CloudCLI 1.37.12.25 锁文件中的平台依赖',lockedTags:'已按发行锁文件固定 react-scan 依赖版本',
  runtimeSelected:'已选择与本机匹配的 Node.js',platformChecking:'核对平台依赖与版本',platformTicket:'验证平台依赖下载授权',platformDownloading:'下载平台依赖包',platformCached:'已校验本机平台依赖包',platformExtracting:'解压并核对平台依赖',platformVerified:'平台依赖清单校验通过',platformLegacy:'平台依赖包暂不可用，使用锁文件安装',platformRebuild:'离线执行依赖安装脚本',platformReady:'平台依赖及原生模块验证通过',cacheLookup:'正在查询 npm 缓存',
  nativeChecking:'检查 SQLite 版本和预编译缓存',nativeDownloading:'下载 SQLite 预编译包',nativeVerifying:'校验并加载 SQLite 原生模块',
  nativeCacheHit:'已复用校验通过的 SQLite 预编译包',nativeRetry:'正在重新下载 SQLite 预编译包',nativeVerified:'SQLite 预编译包校验通过',nativeCacheSkipped:'本次使用临时副本，未能保留 SQLite 缓存',
inspectLegacy:'正在核对旧版已安装依赖和原生模块',incrementalInstall:'保留可用依赖，补齐缺失或变更的包',incrementalReady:'增量安装及启动验证通过',checkingLocalTree:'检查已安装依赖的兼容性和完整性',localTreeReady:'已复用本机依赖并通过启动验证',localTreeFallback:'未找到可复用的完整依赖，正在准备安装',indexingDependencies:'记录已验证依赖，供下次升级复用',npmMemoryRetry:'npm 内存不足，保留缓存并改为逐个解包重试一次',npmIsolatedRetry:'npm 退出码 134，使用临时缓存降低并发重试一次',dependencyFiles:'依赖文件数量发生变化',legacyInstall:'旧版安装包，npm 在线解析依赖',checking:'检查环境与版本',runtime:'正在准备 Node.js / npm', 'runtime-verifying':'校验并解压 Node.js / npm',downloading:'下载安装包',checksum:'校验安装包',dependencies:'安装依赖与原生模块',verifying:'验证版本及服务启动',activating:'激活已验证版本',complete:'安装完成',failed:'安装失败',seedChecking:'正在获取并验证灵妙公共依赖缓存',seedVerified:'已匹配本地依赖，剩余项目由 npm 安装',seedFallback:'公共缓存不可用，已回退到 npm 锁定安装',lockedInstall:'正在按发行包锁定版本安装依赖',cacheFirst:'优先使用本机缓存，联网补齐缺失依赖',registryRefresh:'缓存未找到所需版本，正在刷新 npm 索引',cacheHit:'已命中 npm 缓存',networkRetry:'npm 请求尝试失败',fetching:'正在获取 npm 依赖',nativeModules:'正在准备原生模块',lifecycle:'正在执行安装脚本',npmError:'npm 报告错误，等待退出结果',processOutput:'安装进程有新输出'};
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
  $('local-resume').hidden=!state.items.some(isOwnerTarget);
  $('back').hidden=!active&&product!=='chatgpt';
  $('productName').textContent=product==='chatgpt'?(isMac?'ChatGPT · WebView':'ChatGPT'):'CloudCLI';
  $('product').disabled=busy;
  $('product').setAttribute('aria-expanded',String(switcherOpen&&switcherKind==='product'));
  $('current').hidden=product==='chatgpt';
  $('connection-status').hidden=product==='chatgpt';
  $('chatgpt-browser').hidden=product!=='chatgpt';
  $('workspace-refresh').hidden=expanded||(!active&&product!=='chatgpt');
  $('workspace-refresh').disabled=busy;
  $('enterprise-login').hidden=product==='chatgpt'||!active?.enterprise;
  $('enterprise-login').disabled=busy;
  $('current').setAttribute('aria-expanded',String(switcherOpen&&switcherKind==='environment'));
  $('settings').setAttribute('aria-expanded',String(expanded && panelMode==='settings'));
  for(const id of ['discover','start','test','new','reconnect','back','current','settings','cancel','checkRelease','get-node','recheck-runtime'])$(id).disabled=busy;
  if(cloudcli && !cloudcli.installedVersion && !cloudcli.externalDetected && !cloudcli.running) $('start').disabled=true;
  if(!candidate || installSnapshot?.running || installRequested) $('installRelease').disabled=true;
  for(const field of $('editor').elements) field.disabled=busy;
  connectionDialog.setAttribute('aria-busy',String(busy && connectionDialog.open));
  showCloudcli();renderMaintenanceControls();catalogControls();renderOnboarding();renderChromiumResources();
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
  $('panel').hidden=false;$('heading').textContent=mode==='settings'?'灵妙设置':'选择你的工作环境';
  $('intro').hidden=mode==='settings';
  selectPane(mode==='settings'?'workbench':'connections');
  render();
  window.scrollTo(0,0);
  $('heading').focus();
  if(mode==='settings')void refreshCloudcli().catch(e=>{$('runtime-status').textContent=e?.message||String(e);});
}
async function closePanel(){
  if(!active&&product!=='chatgpt')return;
  await invoke('panel',{open:false});
  expanded=false;
  $('agent-key').value='';
  hideQuickSwitcher();
  $('panel').hidden=true;
  render();
}
function hideQuickSwitcher(){
  $('product').setAttribute('aria-expanded','false');
  delete $('quick-switcher').dataset.product;
  $('manage-connections').hidden=false;
  switcherOpen=false;
  nativeSwitcherRows=[];
  $('current').setAttribute('aria-expanded','false');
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
function quickGroup(list,text){
  const heading=document.createElement('p');heading.className='quick-group';heading.textContent=text;list.append(heading);
}
function renderQuickConnections(){
  const list=$('quick-connections');
  const focused=document.activeElement?.dataset?.quickId;
  list.replaceChildren();
  const addSaved=item=>{
    const selected=!active?.catalog&&active?.id===item.id;
    const row=quickRow(label(item),item.url,selected,()=>run(()=>selected&&!expanded?toggleSwitcher():connect(item)));
    row.dataset.quickId='saved:'+item.id;list.append(row);
  };
  quickGroup(list,'本机工作台');
  const localItem=state.items.find(item=>item.id==='local');
  if(localItem)addSaved(localItem);
  else{
    const row=quickRow('本地 CloudCLI','发现或启动本机服务',false,()=>run(()=>local('start_local')));
    row.dataset.quickId='local-discover';list.append(row);
  }
  if(employee&&catalogPhase==='idle'){
    quickGroup(list,'企业授权实例 · '+employee.username);
    const epoch=catalogEpoch;
    for(const item of catalogRows){
      const id='catalog:'+item.instanceId;
      const selected=!!active?.catalog&&active.id===id;
      const row=quickRow(item.name,item.origin,selected,
        ()=>run(()=>selected&&!expanded?toggleSwitcher():connectCatalog(item,epoch)));
      row.dataset.quickId=id;list.append(row);
    }
    if(!catalogRows.length){
      const message=document.createElement('p');message.className='quick-empty';
      message.textContent=listing?'正在查询已授权实例…':$('catalog-result').textContent||'尚未分配可用实例';
      list.append(message);
    }
  }
  const saved=state.items.filter(item=>item.id!=='local');
  if(saved.length){quickGroup(list,'手动连接');for(const item of saved)addSaved(item);}
  if(focused){const row=Array.from(list.querySelectorAll('button')).find(b=>b.dataset.quickId===focused);row?.focus();}
}
async function toggleSwitcher(kind='environment'){
  if(switcherOpen){
    await invoke('switcher',{open:false});
    hideQuickSwitcher();
    if(switcherKind===kind){$(kind==='product'?'product':'current').focus();return;}
  }
  switcherKind=kind;
  if(kind==='product'){
    const anchorX=$('product').getBoundingClientRect().left;
    const popup=$('quick-switcher');popup.dataset.product='true';popup.style.setProperty('--product-anchor',`${anchorX}px`);
    const rows=[{id:'cloudcli',name:'CloudCLI',address:'AI 编程工作空间'},
      isMac?{id:'chatgpt-chromium',name:'ChatGPT',address:'独立 Chromium 窗口'}
        :{id:'chatgpt',name:'ChatGPT',address:'chatgpt.com 官方网页'}].map(row=>({...row,selected:product===row.id}));
    switcherOpen=true;
    nativeSwitcherRows=rows;
    try{
      if(!expanded){await invoke('switcher',{open:true,popup:{product:true,anchorX,dark:document.documentElement.dataset.theme==='dark',rows:rows.map(({name,address,selected})=>({name,address,selected}))}});}
      else{
        const list=$('quick-connections');list.replaceChildren();
        for(const row of rows){const button=document.createElement('button');button.className='quick-row';button.type='button';button.textContent=row.name;if(row.selected)button.setAttribute('aria-current','true');button.onclick=()=>run(()=>selectProduct(row.id));list.append(button);}
        $('manage-connections').hidden=true;await invoke('switcher',{open:true});$('quick-switcher').hidden=false;list.querySelector('button')?.focus();
      }
    }catch(error){hideQuickSwitcher();throw error;}
    return;
  }
  // Retain the current catalog grouping and all existing connection callbacks.
  // Before taking a native snapshot, refresh an expired directory so an old
  // enterprise entry is never presented as a fresh authorization.
  if(active&&!expanded&&employee&&!listing&&Date.now()-lastListing>30000)await refreshCatalog();
  renderQuickConnections();
  const list=$('quick-connections');
  switcherOpen=true;
  try{
    if(active&&!expanded){
      let group=null;
      nativeSwitcherRows=[];
      for(const element of list.children){
        if(element.classList.contains('quick-group'))group=element.textContent;
        if(element.classList.contains('quick-row')){
          nativeSwitcherRows.push({id:element.dataset.quickId,name:element.querySelector('strong').textContent,
            address:element.querySelector('small').textContent,selected:element.getAttribute('aria-current')==='true',group});
        }
      }
      const notice=list.querySelector('.quick-empty')?.textContent||null;
      await invoke('switcher',{open:true,popup:{dark:document.documentElement.dataset.theme==='dark',
        rows:nativeSwitcherRows.map(({name,address,selected,group})=>({name,address,selected,group})),notice}});
    }else{
      await invoke('switcher',{open:true});
      $('quick-switcher').hidden=false;
      (list.querySelector('[aria-current]')||list.querySelector('button'))?.focus();
      if(employee&&!listing&&Date.now()-lastListing>30000)void refreshCatalog();
    }
  }catch(error){hideQuickSwitcher();throw error;}
}
// The overlay returns only a validated row number. Re-resolve the frozen
// display entry against the current authorized directory before connecting.
window.__lingmiaoSwitcherAction=({action,index})=>{
  if(!switcherOpen||expanded)return;
  const selected=Number.isInteger(index)?nativeSwitcherRows[index]:null;
  if(switcherKind==='product'){hideQuickSwitcher();if(action==='select'&&selected)void run(()=>selectProduct(selected.id));else $('product').focus();return;}
  hideQuickSwitcher();
  renderQuickConnections();
  render();
  if(action==='manage'){void run(()=>showPanel('connect'));return;}
  if(action==='select'&&selected){
    const row=Array.from($('quick-connections').querySelectorAll('button')).find(b=>b.dataset.quickId===selected.id
      &&b.querySelector('strong')?.textContent===selected.name&&b.querySelector('small')?.textContent===selected.address);
    if(!row){status('实例列表已变化，请重新选择');$('current').focus();return;}
    if(row.getAttribute('aria-current')!=='true'){row.click();return;}
  }
  $('current').focus();
};
document.addEventListener('pointerdown',event=>{
  if(switcherOpen&&!busy&&!$('quick-switcher').contains(event.target)&&!$('current').contains(event.target)&&!$('product').contains(event.target)){
    hideQuickSwitcher();render();
    void invoke('switcher',{open:false}).catch(error=>notice(error?.message||String(error),true));
  }
});
async function openChromiumPoc(loginMode=false){
  await invoke('switcher',{open:false});
  hideQuickSwitcher();
  const feedback=$('chromium-poc-result');
  feedback.textContent='正在检查并启动 Harness Chromium…';
  try{
    const result=await invoke('open_chatgpt_chromium_poc', {loginMode,resourceMode:chromiumPrefs.mode});
    feedback.textContent=result.message;
  }catch(error){
    await showPanel('settings');
    selectPane('general');
    $('chromium-advanced').open=true;
    feedback.textContent=(error?.message||String(error))+' 可继续使用原有 ChatGPT 系统 WebView。';
  }finally{void refreshChromiumResources();}
}
$('chromium-poc-open').onclick=()=>run(()=>openChromiumPoc());
$('chromium-poc-login').onclick=()=>run(()=>openChromiumPoc(true));
$('chromium-webview-fallback').onclick=()=>run(()=>selectProduct('chatgpt'));
$('chromium-resource-mode').value=chromiumPrefs.mode;
$('chromium-resource-mode').onchange=()=>{
  const mode=$('chromium-resource-mode').value;
  if(Object.hasOwn(chromiumModes,mode)){chromiumPrefs.mode=mode;persistChromiumPrefs();renderChromiumResources();}
};
$('chromium-memory-limit').value=String(chromiumPrefs.warningMib);
$('chromium-memory-limit').onchange=()=>{
  const limit=Number($('chromium-memory-limit').value);
  if(chromiumLimits.includes(limit)){chromiumPrefs.warningMib=limit;persistChromiumPrefs();renderChromiumResources();}
};
$('chromium-hide-on-switch').checked=chromiumPrefs.hideOnSwitch;
$('chromium-hide-on-switch').onchange=()=>{
  chromiumPrefs.hideOnSwitch=$('chromium-hide-on-switch').checked;persistChromiumPrefs();
};
$('chromium-auto-cache').checked=chromiumPrefs.autoCache;
$('chromium-auto-cache').onchange=()=>{
  chromiumPrefs.autoCache=$('chromium-auto-cache').checked;
  chromiumPrefs.nextCacheAt=chromiumPrefs.autoCache?Date.now()+CACHE_INTERVAL:0;
  persistChromiumPrefs();renderChromiumResources();
};
$('chromium-resource-refresh').onclick=()=>void refreshChromiumResources();
$('chromium-toolbar-warning').onclick=()=>run(async()=>{await showPanel('settings');selectPane('general');});
$('chromium-close').onclick=()=>run(async()=>{
  if(!await confirmUpdate('退出 ChatGPT Chromium','请先完成正在生成的回复、文件下载等工作。将请求浏览器正常退出，保留登录资料；不会强制终止。','正常退出'))return;
  const closed=await invoke('close_chatgpt_chromium');
  $('chromium-poc-result').textContent=closed?'Chromium 已正常退出。':'退出尚未完成，请在 Chromium 中使用 ⌘Q；未强制终止。';
  await refreshChromiumResources();
});
$('chromium-cache-clear').onclick=()=>run(async()=>{
  if(!await confirmUpdate('清理 Chromium 缓存','仅清理已完全退出的专用 Profile 的可再生成缓存；保留 Cookie、登录资料、历史记录和网站存储。','清理缓存'))return;
  try{
    const count=await invoke('clear_chatgpt_chromium_cache');
    if(chromiumPrefs.autoCache){chromiumPrefs.nextCacheAt=Date.now()+CACHE_INTERVAL;persistChromiumPrefs();}
    $('chromium-poc-result').textContent=count?'已清理 '+count+' 个可再生成的缓存目录。':'没有需要清理的缓存。';
  }catch(error){$('chromium-poc-result').textContent=error?.message||String(error);}
});
if(isMac){
  void refreshChromiumResources();
  setInterval(()=>void refreshChromiumResources(),10000);
  window.addEventListener('focus',()=>void refreshChromiumResources());
}
async function selectProduct(next){
  if(next==='chatgpt-chromium'){await openChromiumPoc();return;}
  const opened=await invoke('select_product',{product:next,hideChromium:chromiumPrefs.hideOnSwitch});
  product=next;expanded=!opened;hideQuickSwitcher();$('panel').hidden=opened;
  if(next==='cloudcli'&&!opened){active=null;$('currentName').textContent='选择工作环境';status('未连接');await showPanel('connect');}
  render();
}
$('product').onclick=()=>run(()=>toggleSwitcher('product'));
$('chatgpt-browser').onclick=()=>run(()=>invoke('open_chatgpt_browser'));
$('workspace-refresh').onclick=()=>run(()=>invoke('refresh_workspace'));
async function connect(item, saveConnection=false, credentials=null, reload=false, enterpriseLogin=false, auth=null){
  const url=normalize(item.url);
  status('切换中');
  if(switcherOpen)$('quick-notice').textContent='';
  try{
    // A per-attempt verifier never enters saved connection metadata or a URL.
    const enterpriseVerifier=enterpriseLogin?Array.from(crypto.getRandomValues(new Uint8Array(32)),b=>b.toString(16).padStart(2,'0')).join(''):null;
    const localAuth=isOwnerTarget(item)?(auth||(!credentials?'auto':null)):null;
    await invoke('connect',{url,credentials,reload,enterpriseVerifier,localAuth,catalogInstance:!!item.catalog,catalogInstanceId:item.catalog?item.instanceId:null});
    product='cloudcli';active={...item,url};
    if(saveConnection){
      const index=state.items.findIndex(saved=>saved.id===item.id);
      if(index===-1)state.items.push(active);
      else state.items[index]=active;
    }
    if(!active.catalog){state.last=active.id;save();}
    // Opening a remote workspace is the end of desktop setup, not proof of
    // model authentication. Local completion is committed by the wizard only.
    if(onboarding.mode==='remote'&&!isOwnerTarget(active)){onboarding.done=true;saveOnboarding();}
    renderOnboarding();
    $('currentName').textContent=label(active);status('工作区已打开');
    expanded=false;$('panel').hidden=true;
    hideQuickSwitcher();
    if(connectionDialog.open)connectionDialog.close();
    notice('');startPoll();requestThemeSync();
  }catch(e){status(active?'旧工作区保留':'连接失败');if(!expanded && !switcherOpen)await showPanel(panelMode);throw e;}
}
let healthBusy=false;
async function refreshActiveHealth(){
  const current=active;
  if(!current || busy || healthBusy)return;
  healthBusy=true;
  try{
    await invoke('health',{url:current.url});
    if(active!==current||busy)return;
    if(product==='cloudcli'&&current.catalog&&!expanded&&!switcherOpen){
      const result=await invoke('catalog_maintain',{url:current.url});
      if(active!==current||busy)return;
      if(result==='signedOut'){status('实例已退出 · 可重新连接');return;}
      if(result==='waiting'||result==='restored'){status('正在恢复企业会话');return;}
      if(result==='inactive')return;
    }
    if(active===current && !busy)status('服务可达',true);
  }catch(error){
    if(active===current && !busy)status(current.catalog?'企业会话异常 · 自动重试':'连接异常 · 可重试');
  }finally{healthBusy=false;}
}
window.addEventListener('online',()=>void refreshActiveHealth());
window.addEventListener('focus',()=>void refreshActiveHealth());
document.addEventListener('visibilitychange',()=>{if(!document.hidden)void refreshActiveHealth();});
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
  $('remember-row').hidden=!isOwnerTarget(item);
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

$('resume-owner').onclick=()=>run(async()=>{
  const item=state.items.find(isOwnerTarget);
  if(!item)return;
  $('resume-feedback').textContent='正在验证本机服务…';
  try{await connect(item,false,null,true,false,'resume');$('resume-feedback').textContent='';}
  catch(error){$('resume-feedback').textContent=error?.message||String(error);}
});
function selectPane(next){
  if(!['initialize','general','maintenance','workbench','instance-tools','connections','claude','codex','diagnostics'].includes(next))return;
  $('local-agent').hidden=!['claude','codex'].includes(next);
  $('agent-key').value='';
  pane=next;
  for(const item of document.querySelectorAll('[data-pane]'))item.hidden=item.dataset.pane!==pane||(item.hasAttribute('data-macos-only')&&!isMac);
  for(const item of document.querySelectorAll('[data-tab]')){
    if(item.dataset.tab===pane)item.setAttribute('aria-current','page');
    else item.removeAttribute('aria-current');
  }
  renderMaintenanceControls();
  if(pane==='connections'&&employee&&Date.now()-lastListing>30000)void refreshCatalog();
  if(!$('local-agent').hidden)void agentAction('inspect');
  renderOnboarding();
  if(next==='initialize'&&!environmentStarted&&!environmentBusy)queueMicrotask(()=>void checkEnvironment());
  if(next==='general'&&isMac)void refreshChromiumResources();
}
function renderMaintenanceControls(){
  const scope=maintenance.workspaceScope(active);
  const canInspect=Boolean(active && product==='cloudcli');
  $('workspace-devtools').disabled=busy||!canInspect;
  $('devtools-shortcut').textContent=isMac?'⌥ ⌘ I':'F12 · Ctrl + Shift + I';
  $('devtools-target').textContent=canInspect
    ? '当前工作区 · '+label(active)+'。也可在工作区内按快捷键打开。'
    : '请先打开 CloudCLI 工作区。开发者工具仅用于检查当前 CloudCLI 页面。';
  if($('navigation-feedback').dataset.target!==active?.url){
    $('navigation-feedback').textContent='';$('navigation-feedback').dataset.target=active?.url||'';
  }
  $('instance-scope').textContent=scope==='local'?'本地实例':scope==='remote'?'远程实例':'尚未连接';
  $('dependency-target').textContent=active
    ? label(active)+' · '+active.url+'。安装、更新和认证由此实例管理。'
    : '先连接 CloudCLI，再管理该实例的开发工具。';
  for(const button of document.querySelectorAll('[data-settings-tab]'))button.disabled=busy||!active;
  $('auto-check').checked=state.autoCheck;
  $('check-all').disabled=busy||checkingAll||checkingApp||checkingCloudcli||installRequested||appDownloading;
  $('app-check').disabled=busy||checkingApp||appDownloading||appBrowserOpening;
  $('app-channel').disabled=busy||checkingApp||appDownloading||appBrowserOpening;
  $('app-download').textContent=appDownloading?'下载中…':appStatus?.downgrade?'下载正式版并手动回退':'下载安装包';
  const grant=deliveryRow();
  $('delivery-channel').disabled=!grant?.device||grant.status!=='active'||busy||deliveryStatus==='loading'||checkingCloudcli||installRequested||Boolean(installSnapshot?.running);
  $('delivery-tenant').disabled=installRequested||deliveryStatus==='loading';
  $('delivery-login').disabled=busy||installRequested||!!deliveryQuery||catalogPhase==='logout'||catalogPhase==='restore'||catalogPhase==='login';
  $('app-download').hidden=!appCandidate||appCandidate===downloadedVersion;
  $('app-download').disabled=busy||checkingApp||appDownloading||appBrowserOpening;
  $('app-browser-download').hidden=!appCandidate||appCandidate===downloadedVersion;
  $('app-browser-download').disabled=busy||checkingApp||appDownloading||appBrowserOpening;
  $('app-downloads').hidden=!downloadedVersion;
  renderOnboarding();
  const appUpdate=Boolean(appCandidate&&!appStatus?.downgrade);
  const workbenchUpdate=Boolean(candidate&&!candidate.downgradeFrom&&(cloudcli?.installedVersion||cloudcli?.externalDetected||cloudcli?.running)
    ||maintenance.pendingActivation(cloudcli));
  $('app-update-dot').hidden=!appUpdate;
  $('workbench-update-dot').hidden=!workbenchUpdate;
  $('update-dot').hidden=!(appUpdate||workbenchUpdate);
}
for(const button of document.querySelectorAll('[data-tab]'))button.onclick=()=>{
  panelMode='settings';$('heading').textContent='灵妙设置';$('intro').hidden=true;
  selectPane(button.dataset.tab);
};
$('auto-check').onchange=()=>{state.autoCheck=$('auto-check').checked;save();};
for(const button of document.querySelectorAll('[data-settings-tab]'))button.onclick=()=>run(async()=>{
  if(!active)return;
  const feedback=$('navigation-feedback');
  feedback.textContent='正在打开'+button.textContent+'…';
  try{
    const opened=await invoke('workspace_settings',{url:active.url,tab:button.dataset.settingsTab});
    if(opened){await closePanel();feedback.textContent='';return;}
    if(button.dataset.settingsTab==='zentao'){
      feedback.textContent='请在支持禅道的企业工作区中登录，进入看板或选择项目后再试。';
      return;
    }
    const next=maintenance.workspaceScope(active)==='local'
      ?'请更新并重启本机 CloudCLI，登录后重试。'
      :'请确认已登录，或联系管理员更新远程 CloudCLI。';
    feedback.textContent='当前实例不支持快捷导航或尚未就绪。'+next+'也可返回工作区，在设置中查看已有功能。';
  }catch(error){
    feedback.textContent='无法打开'+button.textContent+'：'+(error?.message||String(error));
  }
  feedback.scrollIntoView({block:'nearest'});
});

function showCloudcli(){
  if(!cloudcli)return;
  const {installedVersion,externalDetected,externalVersion,running,runtime,launcherOverride}=cloudcli;
  $('installedVersion').textContent=installedVersion?installedVersion+' · 灵妙托管':externalDetected?(externalVersion||'版本未知')+' · 外部安装':'尚未安装';
  $('runningVersion').textContent=running?(running.health.version||'版本未知')+' · '+running.url:'未发现服务';
  $('workbench-status').textContent=running?'运行中':installedVersion||externalDetected?'未运行':'尚未安装';
  $('workbench-status').dataset.running=String(Boolean(running));
  $('runtime-status').textContent=(runtime.nodeVersion?'Node.js '+runtime.nodeVersion+(runtime.platform?' · '+runtime.platform:''):'未检测到可用 Node.js')+' · '+(runtime.npmVersion?'npm '+runtime.npmVersion:'npm 未就绪');
  $('runtime-guide').hidden=!runtime.problem;
  $('runtime-problem').textContent=runtime.problem||'';
  $('get-node').hidden=!runtime.problem;
  $('get-node').disabled=busy||installRequested||Boolean(installSnapshot?.running);
  $('activation-info').textContent=launcherOverride?'已指定 CLOUDCLI_BIN，实际启动仍使用该外部路径；灵妙托管更新不会覆盖它。'
    :maintenance.pendingActivation(cloudcli)?'新版本已安装，后台仍运行旧版。请先保存工作，再点击「重启服务」切换到已安装版本。'
    :running&&installedVersion&&running.health.version&&running.health.version!==installedVersion?'安装版本与运行版本不同，当前运行服务不会被自动替换。'
    :externalDetected?'外部安装继续由原安装方式维护。若选择安装灵妙托管版本，将保留原外部安装。':'';
  for(const id of ['restart-service','stop-service']){
    $(id).hidden=!running||!installedVersion||running.url!=='http://127.0.0.1:3001/';
    $(id).disabled=busy||installRequested||Boolean(installSnapshot?.running)||!running?.health.version||!running?.serviceId||(id==='restart-service'&&launcherOverride);
  }
  $('start').textContent=running?'连接本机':'启动本机';
  $('start').disabled=busy||(!installedVersion&&!externalDetected&&!running);
  $('checkRelease').disabled=busy||checkingCloudcli||installRequested;
  $('clear-cloudcli-cache').disabled=busy||Boolean(installSnapshot?.running)||installRequested;
  $('installRelease').disabled=!candidate||busy||deliveryStatus==='loading'||checkingCloudcli||Boolean(installSnapshot?.running)||installRequested;
  $('installRelease').textContent=candidate?(candidate.downgradeFrom?'回退至正式版 ':installedVersion?'更新至 ':externalDetected||running?'安装托管版 ':'安装 ')+candidate.version+(runtime.problem?'（自动准备 Node.js）':''):installedVersion?'更新 CloudCLI':externalDetected||running?'安装托管版':'安装 CloudCLI';
}
async function refreshCloudcli(diagnosticComponent=null){
  if(diagnosticComponent){
    // Explicit environment checks own a native operation, even if a background
    // refresh was already in flight.
    if(localCheckPromise)await localCheckPromise.catch(()=>{});
    cloudcli=await invoke('cloudcli_status',{diagnosticComponent});
    showCloudcli();renderMaintenanceControls();return cloudcli;
  }
  if(localCheckPromise)return localCheckPromise;
  localCheckPromise=(async()=>{
    cloudcli=await invoke('cloudcli_status');
    showCloudcli();renderMaintenanceControls();return cloudcli;
  })();
  try{return await localCheckPromise;}finally{localCheckPromise=null;}
}
let chosenChannel='stable';
let deliveryRows=[], deliveryEpoch=0, deliveryRevision=0, deliveryQuery=null, deliveryStatus='idle';
const deliveryRow=()=>deliveryRows.find(r=>r.tenant===$('delivery-tenant').value);
function workbenchGateMessage(row=deliveryRow(),channel=$('delivery-channel').value){
  if(!row){
    if(!employee&&catalogPhase==='restore')return '正在恢复企业登录，稍后核验发行授权。';
    if(!employee&&catalogPhase==='recovery')return '暂时无法恢复企业登录，发行授权尚未核验。已有工作台仍可使用。';
    if(!employee)return '安装或更新前，请先登录企业账号。已有工作台仍可使用。';
    if(deliveryStatus==='loading')return '正在检查当前企业账号的工作台授权…';
    if(deliveryStatus==='error')return '暂时无法核验工作台授权，请查看下方详情并刷新。';
    if(deliveryStatus==='ready')return '当前账号没有工作台下载权限，请联系企业管理员。';
    return '正在等待企业发行授权，请刷新授权。';
  }
  if(row.status!=='active')return '企业授权不可用，请联系管理员。已安装工作台可继续使用。';
  if(!row.device)return '请在下方工作台授权中激活本机，再检查可用版本。';
  if(!channel)return '请选择企业授权允许的发行渠道。';
  return '点击「检查更新」查询当前渠道的 CloudCLI 版本。';
}
function resetCandidate(){
  releaseDetails('workbench',null);
  deliveryRevision++; candidate=null; $('installRelease').disabled=true;
  $('releaseInfo').textContent=workbenchGateMessage();
  showCloudcli();renderMaintenanceControls();
}
function displayGrant(autoCheck=true){
  resetCandidate();
  const row=deliveryRow();
  const previousChannel=chosenChannel;
  $('delivery-serial').value='';
  $('delivery-form').hidden=!row || Boolean(row.device) || row.status!=='active';
  $('delivery-fields').hidden=!row;
  if(!row){
    $('delivery-channel').replaceChildren(new Option(!employee?'登录后核验发行渠道':deliveryStatus==='ready'?'无可用发行渠道':'发行渠道待核验',''));
    chosenChannel='';
    $('releaseInfo').textContent=workbenchGateMessage();
    renderMaintenanceControls();return;
  }
  const state=({active:'有效',expired:'授权已到期',revoked:'授权已撤销',paused:'授权已暂停',unavailable:'合同核验暂不可用'})[row.status];
  $('delivery-channel').replaceChildren(...['stable','preview'].filter(k=>row.channels.includes(k)).map(k=>new Option(channelName(k),k)));
  if(!row.channels.includes('stable'))$('delivery-channel').prepend(new Option('请选择渠道','',true,true));
  if(previousChannel && row.channels.includes(previousChannel))$('delivery-channel').value=previousChannel;
  chosenChannel=$('delivery-channel').value;
  const expires=new Date(row.expires*1000).toLocaleDateString();
  $('delivery-note').textContent=state+' · '+expires+' 到期 · '+(row.device||'本机未激活')+' · '+new Date().toLocaleTimeString()+' 核验'
    +(row.status!=='active'?'。已安装版本仍可使用，在工作台「关于」页可下载本版源码。':'');
  $('releaseInfo').textContent=workbenchGateMessage();
  renderMaintenanceControls();
  if(autoCheck && row.device && row.status==='active' && $('delivery-channel').value)void checkRelease().catch(()=>{});
}
function showGrants(result, autoCheck=true){
  const chosen=$('delivery-tenant').value;
  if(!Array.isArray(result?.licenses))throw Error('发行授权响应无效。');
  deliveryStatus='ready';
  deliveryRows=result.licenses;
  $('delivery-tenant').replaceChildren(...deliveryRows.map(r=>new Option(r.name,r.tenant)));
  if(deliveryRows.some(row=>row.tenant===chosen))$('delivery-tenant').value=chosen;
  else chosenChannel='';
  $('delivery-login').textContent='刷新授权';
  $('delivery-note').textContent='当前账号没有工作台下载权限，请联系企业管理员。';
  displayGrant(autoCheck);
}
function deliveryError(error){
  deliveryRows=[];deliveryStatus='error';
  $('delivery-tenant').replaceChildren();
  displayGrant(false);
  $('delivery-note').textContent=error?.message||String(error);
}
function clearDelivery(){
  deliveryRows=[];deliveryEpoch++;deliveryQuery=null;deliveryStatus='idle';chosenChannel='';
  $('delivery-tenant').replaceChildren();
  $('delivery-login').textContent=employee?'刷新授权':'登录企业账号';
  $('delivery-note').textContent='复用连接管理中的企业账号。已安装工作台可直接连接。';
  displayGrant(false);
}
async function refreshDelivery(autoCheck=true){
  if(!employee||catalogPhase!=='idle'||installRequested)return;
  if(deliveryQuery)return deliveryQuery;
  const epoch=deliveryEpoch, who=employee.username;
  // Freeze the current selection during a read-only refresh. Only this same
  // employee can retry it, and installation always rechecks the live release.
  deliveryRevision++;
  deliveryStatus='loading';
  $('delivery-note').textContent='正在核验 '+who+' 的工作台授权…';
  $('delivery-login').textContent='刷新授权';
  showCloudcli();
  const task=(async()=>{
    try{
      const result=await invoke('distribution_account',{action:'me'});
      if(epoch!==deliveryEpoch||employee?.username!==who)return;
      showGrants(result,autoCheck);
    }catch(error){
      if(epoch!==deliveryEpoch||employee?.username!==who)return;
      if(deliveryRow()&&['NETWORK','SERVICE'].includes(error?.delivery)){
        deliveryStatus='ready';
        $('delivery-note').textContent=error.message+'。保留上次核验信息，安装时会重新核验。';
        showCloudcli();
      }else deliveryError(error);
    }
  })();
  deliveryQuery=task;renderMaintenanceControls();
  try{await task;}finally{
    if(deliveryQuery===task){deliveryQuery=null;renderMaintenanceControls();}
  }
}
$('delivery-login').onclick=()=>{
  if(employee){void refreshDelivery();return;}
  if(catalogPhase==='recovery'){void restoreCatalog();return;}
  selectPane('connections');
  $('catalog-username').focus();
};
$('delivery-tenant').onchange=()=>{chosenChannel='';displayGrant();};
$('delivery-channel').onchange=async()=>{
  const select=$('delivery-channel'), next=select.value, revision=deliveryRevision;
  select.value=chosenChannel;
  if(!next||next===chosenChannel||!deliveryRow()?.channels.includes(next))return;
  if(!await confirmChannel('本机灵妙工作台',next)||revision!==deliveryRevision)return;
  chosenChannel=select.value=next;
  resetCandidate();
  void checkRelease().catch(()=>{});
};
$('delivery-activate').onclick=async()=>{
  const tenant=deliveryRow()?.tenant, serial=$('delivery-serial').value.trim(), label=$('delivery-label').value.trim();
  const epoch=deliveryEpoch;
  if(!tenant||!serial||!label)return deliveryError('请填写设备名称和序列号。');
  $('delivery-serial').value='';
  $('delivery-activate').disabled=true;
  try{
    const result=await invoke('distribution_account',{action:'activate',tenant,serial,label});
    if(epoch===deliveryEpoch)showGrants(result);
  }catch(error){if(epoch===deliveryEpoch)deliveryError(error);}
  finally{$('delivery-activate').disabled=false;}
};


async function checkRelease(refresh=true,reinstall=false){
  if(checkingCloudcli||installRequested||deliveryStatus==='loading')return;
  checkingCloudcli=true;candidate=null;releaseDetails('workbench',null);showCloudcli();renderMaintenanceControls();
  const row=deliveryRow(), channel=$('delivery-channel').value, revision=deliveryRevision;
  $('releaseInfo').textContent='正在检查灵妙工作台版本…';
  try{
    if(refresh||!cloudcli)await refreshCloudcli();
    if(revision!==deliveryRevision)return;
    if(!row?.device || row.status!=='active' || !channel){
      $('releaseInfo').textContent=workbenchGateMessage(row,channel);
      return;
    }
    const info=await invoke('cloudcli_latest',{tenant:row.tenant,channel});
    if(revision!==deliveryRevision)return;
    const action=maintenance.workbenchAction(cloudcli,info.version,channel);
    candidate=action?{...action,tenant:row.tenant,channel,releaseId:info.releaseId}:reinstall&&cloudcli.installedVersion===info.version?{version:info.version,tenant:row.tenant,channel,releaseId:info.releaseId}:null;
    releaseDetails('workbench',info);
    const label=(info.version.includes('-')?'预览版 ':'正式版 ')+info.version;
    $('releaseInfo').textContent=candidate?.downgradeFrom?label+' 低于当前安装版本，可手动回退。'
      :candidate?'可安装'+label:label+' · 无需更新';
  }catch(e){
    if(revision!==deliveryRevision)return;
    if(e?.delivery==='AUTH')deliveryError(e);
    $('releaseInfo').textContent='检查失败：'+(e?.message||String(e))+'。可重新检查。';
    throw e;
  }finally{
    checkingCloudcli=false;showCloudcli();renderMaintenanceControls();
    if(revision!==deliveryRevision&&deliveryRow()?.device&&$('delivery-channel').value)
      void checkRelease().catch(()=>{});
  }
}
$('checkRelease').onclick=()=>employee?void refreshDelivery():void checkRelease().catch(()=>{});
$('app-channel').onchange=async()=>{
  const select=$('app-channel'), next=select.value;
  select.value=state.appChannel;
  if(next===state.appChannel||!await confirmChannel('灵妙 APP',next))return;
  select.value=state.appChannel=next;
  try{save();}catch{notice('发行渠道仅在本次启动期间生效。',true);}
  $('app-download-result').textContent='';
  $('app-download-progress').hidden=true;
  void checkApp().catch(()=>{});
};
async function checkApp(){
  if(checkingApp||appDownloading||appBrowserOpening)return;
  const channel=state.appChannel, label=channelName(channel);
  checkingApp=true;appCandidate=null;appStatus=null;
  releaseDetails('app',null);renderMaintenanceControls();
  $('app-release').textContent='正在检查本平台'+label+'…';
  try{
    const result=await invoke('desktop_update_check',{channel});
    appStatus=result;
    $('app-current').textContent='当前 '+result.currentVersion+' · '+result.platform;
    appCandidate=result.available?result.latestVersion:null;
    if(result.latestVersion)releaseDetails('app',result);
    const version=result.latestVersion;
    $('app-release').textContent=!result.supported?'当前平台没有受支持的客户端自助下载包。'
      :!version?'本平台暂无'+label+'。'
      :result.downgrade?'正式版 '+version+' 低于当前预览版，可手动回退。'
      :result.available?'可下载 '+version+' · '+(result.size/1048576).toFixed(1)+' MB'
      :version===result.currentVersion?'当前已是最新版本 '+version
      :label+' '+version+' · 当前版本更新，无需安装。';
  }catch(e){$('app-release').textContent='检查失败：'+(e?.message||String(e));throw e;}
  finally{checkingApp=false;renderMaintenanceControls();}
}
async function checkAllUpdates(){
  if(checkingAll)return;
  checkingAll=true;renderMaintenanceControls();
  $('maintenance-summary').textContent='正在检查客户端、本机运行环境与 灵妙工作台版本……';
  try{
    const results=await Promise.allSettled([checkApp(),employee?refreshDelivery():checkRelease()]);
    const failed=results.filter(r=>r.status==='rejected').length;
    $('maintenance-summary').textContent=failed
      ?'部分检查未完成（'+failed+' 项），请查看各组件反馈。当前工作区不受影响。'
      :'检查结束 · '+new Date().toLocaleTimeString()+'。请在「APP 更新」和「本机工作台」查看结果及授权状态。';
  }finally{checkingAll=false;renderMaintenanceControls();}
}
$('check-all').onclick=()=>void checkAllUpdates();
$('app-check').onclick=()=>void checkApp().catch(()=>{});
$('app-releases').onclick=()=>run(()=>invoke('open_desktop_releases'));
$('app-downloads').onclick=()=>run(()=>invoke('open_downloads'));
function renderAppProgress(progress){
  if(!progress)return;
  appProgress=progress;$('app-download-progress').hidden=false;
  const labels={checking:'核对发布版本与 SHA-256',connecting:'正在连接下载服务器',retrying:'网络异常，自动重试一次',downloading:'下载安装包',verifying:'校验 SHA-256 与下载安全标记',complete:'下载和校验完成',failed:'下载未通过'};
  $('app-download-phase').textContent=(labels[progress.phase]||'下载状态')+' · '+progress.version;
  const bar=$('app-download-bar');
  if(progress.phase==='complete')bar.value=100;
  else if(progress.phase==='failed')bar.value=0;
  else if(['downloading','verifying'].includes(progress.phase)&&progress.totalBytes>0)bar.value=Math.min(100,100*progress.receivedBytes/progress.totalBytes);
  else bar.removeAttribute('value');
  $('app-download-bytes').textContent=progress.totalBytes
    ?(progress.receivedBytes/1048576).toFixed(1)+' / '+(progress.totalBytes/1048576).toFixed(1)+' MB':'';
  $('app-download-progress').dataset.failed=String(progress.phase==='failed');
}
async function pollAppProgress(){
  if(appPollBusy)return;appPollBusy=true;
  try{const p=await invoke('desktop_update_progress');if(appDownloading&&p?.version===appCandidate)renderAppProgress(p);}
  catch{/* Keep last known progress; never claim success on a lost response. */}
  finally{appPollBusy=false;}
}
$('app-download').onclick=async()=>{
  if(busy||checkingApp||appDownloading||appBrowserOpening||!appCandidate)return;
  const version=appCandidate, status=appStatus;
  if(status.downgrade&&!await confirmReturn('灵妙 APP',status.currentVersion,version,'下载安装包后需手动安装。'))return;
  if(status!==appStatus||version!==appCandidate||appDownloading||appBrowserOpening)return;
  const selection={version,channel:state.appChannel,sha256:status.sha256,downgradeFrom:status.downgrade?status.currentVersion:null};
  appDownloading=true;downloadedVersion=null;
  $('app-download-result').textContent='正在准备 '+version+'，下载后由你手动安装。';
  renderAppProgress({version,phase:'checking',receivedBytes:0,totalBytes:null});
  renderMaintenanceControls();
  try{
    const file=await invoke('desktop_update_download',{selection});
    downloadedVersion=version;
    $('app-download-result').textContent='安装包校验完成：'+file+'。请先保存工作，并通过托盘菜单「退出灵妙」完全退出旧版（关闭窗口仅隐藏），再手动安装；系统可能要求确认来源。';
    renderAppProgress({version,phase:'complete',running:false,receivedBytes:status.size,totalBytes:status.size});
  }catch(e){
    $('app-download-result').textContent='下载未完成：'+(e?.message||String(e))+'。可重试，或点击「浏览器下载」。';
    renderAppProgress({version,phase:'failed',running:false,receivedBytes:appProgress?.receivedBytes||0,totalBytes:status.size});
  }finally{appDownloading=false;renderMaintenanceControls();}
};
$('app-browser-download').onclick=async()=>{
  if(busy||checkingApp||appDownloading||appBrowserOpening||!appCandidate)return;
  const version=appCandidate,status=appStatus;
  if(status.downgrade&&!await confirmReturn('灵妙 APP',status.currentVersion,version,'浏览器下载后需手动安装。'))return;
  if(status!==appStatus||version!==appCandidate||appDownloading||appBrowserOpening)return;
  const selection={version,channel:state.appChannel,sha256:status.sha256,downgradeFrom:status.downgrade?status.currentVersion:null};
  appBrowserOpening=true;renderMaintenanceControls();
  $('app-download-result').textContent='正在核对浏览器下载地址…';
  try{
    await invoke('desktop_update_open_browser',{selection});
    $('app-download-result').textContent='已打开系统浏览器下载 '+version+'。请在浏览器查看进度，并核对发布页 SHA256SUMS.txt 后手动安装。';
  }catch(e){$('app-download-result').textContent='无法打开安装包：'+(e?.message||String(e))+'。可打开发布页下载。';}
  finally{appBrowserOpening=false;renderMaintenanceControls();}
};
setInterval(()=>{if(appDownloading)void pollAppProgress();},500);
$('get-node').onclick=()=>run(async()=>{
  if(installRequested||installSnapshot?.running)return;
  const result=$('runtime-result');
  result.textContent='正在下载、校验和安装 Node.js / npm，请勿关闭 APP…';
  try{
    await invoke('install_node_runtime');
    await refreshCloudcli();
    if(cloudcli.runtime.problem)throw Error(cloudcli.runtime.problem);
    result.textContent='环境已准备就绪：Node.js '+cloudcli.runtime.nodeVersion+' · npm '+cloudcli.runtime.npmVersion+'。可以继续安装工作台。';
    if(!cloudcli.installedVersion&&!cloudcli.externalDetected&&!cloudcli.running)
      await checkRelease(false).catch(()=>{});
  }catch(e){result.textContent='环境准备失败：'+(e?.message||String(e))+'。可以重试，原有安装不会被覆盖。';}
});
$('recheck-runtime').onclick=async()=>{
  if(busy||installRequested)return;
  $('recheck-runtime').disabled=true;
  try{
    await refreshCloudcli();
    if(!cloudcli.runtime.problem&&!cloudcli.installedVersion&&!cloudcli.externalDetected&&!cloudcli.running)
      await checkRelease(false).catch(()=>{});
  }catch(e){$('runtime-status').textContent='检查失败：'+(e?.message||String(e));}
  finally{$('recheck-runtime').disabled=false;renderMaintenanceControls();}
};
function renderInstallProgress(p){
  if(!p)return;
  if(installSnapshot?.operationId!==p.operationId)$('install-log-result').textContent='';
  installSnapshot=p;
  $('install-progress').hidden=false;
  $('install-phase').textContent=(installLabels[p.phase]||'安装状态')+' · '+p.version+(p.platform?' · '+p.platform:'');
  const end=p.running?Date.now():p.updatedAt;
  $('install-elapsed').textContent=Math.max(0,Math.floor((end-p.startedAt)/1000))+' 秒';
  const bar=$('install-bar');
  const transfer=['downloading','runtime','nativeDownloading','platformDownloading'].includes(p.phase) || (p.phase==='dependencies' && p.seedStatus==='seedChecking');
  const tracked=p.running&&p.phase==='dependencies'&&!transfer&&p.dependencyTotal>0;
  const age=at=>Math.max(0,Math.floor((end-at)/1000));
  const coverage=$('dependency-coverage');
  const warning=$('dependency-warning');
  coverage.hidden=!tracked;
  warning.hidden=true;
  bar.setAttribute('aria-label',tracked?'依赖清单写入比例':'当前阶段进度');
  if(tracked){
    const found=p.manifestsFound||0;
    const percent=Math.min(100,100*found/p.dependencyTotal);
    bar.value=percent;
    $('dependency-count').textContent='已检测到 '+found+' / '+p.dependencyTotal+' 个依赖清单';
    $('dependency-percent').textContent=Math.floor(percent)+'%';
    const files=p.filesChangedAt?'文件数量上次变化在 '+age(p.filesChangedAt)+' 秒前':'尚未检测到依赖清单写入';
    const output=p.npmOutputAt?'npm 上次输出在 '+age(p.npmOutputAt)+' 秒前':'等待 npm 首次输出';
    $('dependency-sample').textContent=files+' · '+output+(p.scannedAt&&age(p.scannedAt)>15?' · 文件扫描延迟':'');
  }else if(transfer && p.totalBytes>0){
    bar.value=Math.min(100,100*p.receivedBytes/p.totalBytes);
  }else if(p.phase==='complete'){bar.value=100;}
  else if(!p.running){bar.value=0;}
  else{bar.removeAttribute('value');}
  const quiet=Math.max(0,Math.floor((Date.now()-p.updatedAt)/1000));
  const idle=p.progressAt?age(p.progressAt):quiet;
  const totalLeft=p.dependencyStart&&p.totalLimitSecs?Math.max(0,p.totalLimitSecs-age(p.dependencyStart)):null;
  if(p.running&&p.phase==='dependencies'&&!transfer&&idle>=30){
    warning.hidden=false;
    const remaining=p.progressAt&&p.idleLimitSecs?Math.min(totalLeft??Infinity,Math.max(0,p.idleLimitSecs-idle)):totalLeft;
    warning.textContent='已 '+idle+' 秒未检测到新的依赖写入、下载或脚本完成。'
      +(idle>=120?'可能在等待网络或原生模块编译，可先查看诊断日志，确认下载是否反复失败。':'仍在等待当前步骤。')
      +(remaining===null?'':remaining?'若无新进展，约 '+remaining+' 秒后超时。':'正在等待安装进程退出。');
  }
  const seconds=(end-p.downloadStart)/1000;
  const speed=seconds>=1&&p.receivedBytes?' · 平均 '+(p.receivedBytes/1048576/seconds).toFixed(2)+' MiB/s':'';
  const last=p.activity?.at(-1);
  const activity=(e)=>(installLabels[e.kind]||'安装进程活动')+(e.package?' · '+e.package:'');
  const info=[];
  if(p.phase==='dependencies'){
    if(p.npmMemory?.[0])info.push('已解包 '+p.npmMemory[2]+' 个依赖，并发上限 '+p.npmMemory[0]+'，安装进程采样内存最高 '+p.npmMemory[4]+' MiB');
    if(p.installMode)info.push(installLabels[p.seedStatus==='incrementalInstall'?'incrementalInstall':p.installMode]);
    if(p.seedStatus&&p.seedStatus!==p.installMode)info.push(p.seedMatches?'公共缓存匹配 '+p.seedMatches+' 项':installLabels[p.seedStatus]);
    if(p.installMode&&p.installMode!=='platformRebuild')info.push('npm 获取记录 '+(p.npmFetches||0)+' 次，已确认缓存命中 '+(p.npmHits||0)+' 次，请求尝试失败 '+(p.npmFailures||0)+' 次');
    if(last&&last.kind!==p.seedStatus&&last.kind!==p.installMode)info.push('最近活动 '+activity(last));
    if(p.dependencyStart)info.push('依赖阶段已用 '+age(p.dependencyStart)+' 秒');
    if(p.idleLimitSecs&&p.totalLimitSecs)info.push('连续 '+p.idleLimitSecs/60+' 分钟无进展超时，整个阶段最多 '+p.totalLimitSecs/60+' 分钟');
  }
  if(transfer&&p.receivedBytes)info.push((p.receivedBytes/1048576).toFixed(1)+' MiB'+(p.totalBytes?' / '+(p.totalBytes/1048576).toFixed(1)+' MiB':'')+speed);
  if(p.running&&(transfer||(p.phase==='dependencies'&&!tracked&&quiet<30)))info.push(quiet>=30?'已 '+quiet+' 秒无新活动，仍在等待当前步骤':'上次活动距今 '+quiet+' 秒');
  if(p.phase==='failed'){
    if(Number.isInteger(p.npmExitCode)) info.push('npm 退出码 '+p.npmExitCode);
    if(p.npmErrorCode)info.push(p.npmErrorCode);
    if(p.npmFailure==='LOCK_MISMATCH')info.push('安装包依赖清单与锁文件不一致，请检查发行版本，无需清理缓存');
    const reasons={NPM_EXIT_134:'安装进程异常退出，具体原因未确认',NODE_OOM:'npm 安装进程内存不足，可关闭占用内存较多的应用后重试，无需清缓存',NODE_ASSERT:'安装进程断言失败',NODE_FATAL:'Node.js 严重错误',IDLE_TIMEOUT:'连续 10 分钟无进展，安装超时',TOTAL_TIMEOUT:'依赖安装达到 30 分钟上限'};
    if(reasons[p.npmFailure])info.push(reasons[p.npmFailure]);
    if(info.length)info.push('未切换版本，请查看诊断日志');
  }
  $('install-detail').textContent=info.length?info.join(' · '):['downloading','runtime','nativeDownloading','platformDownloading'].includes(p.phase)
    ? (p.receivedBytes/1048576).toFixed(1)+' MB'+(p.totalBytes?' / '+(p.totalBytes/1048576).toFixed(1)+' MB':'')
    : p.running?(quiet>=30?'最近 '+quiet+' 秒暂无新活动；仍在等待安装进程。':'正在执行当前阶段，依赖安装无法预估总量。')
      : p.phase==='failed'?'安装未通过，保留上一次已激活版本；请检查下方活动和错误提示。':'已通过版本与服务检查。';
  $('install-log').textContent=(p.activity||[]).map(e=>new Date(e.at).toLocaleTimeString()+'  '+activity(e)).join('\n');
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
async function installWorkbench(fromWizard=false,reinstall=false){
  if((busy&&!fromWizard)||deliveryStatus==='loading'||checkingCloudcli||installRequested||installSnapshot?.running||!candidate)return false;
  const selection=candidate, requested=selection.version;
  const previouslyInstalled=cloudcli?.installedVersion;
  if(selection.downgradeFrom&&!await confirmReturn('本机灵妙工作台',selection.downgradeFrom,requested,'当前服务继续运行，下次从托管目录启动时切换。'))return;
  if(selection!==candidate||deliveryStatus==='loading'||installRequested||selection.tenant!==deliveryRow()?.tenant||selection.channel!==chosenChannel)return false;
  $('releaseInfo').textContent='正在下载并安装灵妙工作台 '+requested+'，可切换设置页或继续使用工作区。';
  installRequested=true;
  $('install-progress').hidden=false;
  $('install-phase').textContent='检查环境与版本';
  $('dependency-coverage').hidden=true;
  $('dependency-warning').hidden=true;
  $('install-bar').removeAttribute('value');showCloudcli();renderMaintenanceControls();
  try{
    const version=await invoke('cloudcli_install',reinstall?{selection,reinstall:true}:{selection});
    candidate=null;
    cloudcli={...cloudcli,installedVersion:version};
    $('releaseInfo').textContent='已安装 '+version+'。新版本将在下次从灵妙安装目录启动时使用；不会自动停止旧服务。';
    if(localCheckPromise)await localCheckPromise.catch(()=>{});
    const current=await refreshCloudcli().catch(()=>null);
    if(previouslyInstalled&&previouslyInstalled!==version&&current?.installedVersion===version){
      queueRestartOffer(current,version);
    }
    return true;
  }catch(e){
    if(e?.delivery==='AUTH'&&candidate===selection)deliveryError(e);
    const hint=e?.delivery==='AUTH'?'。请重新核验工作台授权。'
      :e?.delivery?'。当前安装未变，可以直接重试。':'。保留旧版本，请核对进度后重试。';
    $('releaseInfo').textContent='安装未通过：'+(e?.message||String(e))+hint;
    if(fromWizard)throw e;
    return false;
  }finally{
    installRequested=false;await pollInstallProgress();showCloudcli();renderMaintenanceControls();
  }
}
$('installRelease').onclick=()=>void installWorkbench();

// Keep installation success independent from the user's restart choice. A
// background install can finish while another dialog or operation owns the shell.
let restartOffer=null;
function queueRestartOffer(snapshot,installed){
  const running=snapshot.running;
  if(snapshot.launcherOverride||running?.url!=='http://127.0.0.1:3001/'||!running.serviceId
    ||!running.health?.version||running.health.version===installed)return;
  const request={restart:true,version:running.health.version,serviceId:running.serviceId};
  restartOffer=request;
  const sameService=current=>current?.installedVersion===installed&&!current.launcherOverride
    &&current.running?.url===running.url&&current.running.serviceId===request.serviceId
    &&current.running.health?.version===request.version;
  function offer(){
    if(restartOffer!==request)return;
    if(busy||installRequested||document.querySelector('dialog[open]')){
      setTimeout(offer,300);
      return;
    }
    restartOffer=null;
    if(!sameService(cloudcli))return;
    void run(async()=>{
      // The workspace can be a separate native WebView above the collapsed shell.
      const returnToWorkspace=!expanded;
      if(returnToWorkspace)await showPanel('settings');
      const confirmed=await confirmUpdate('CloudCLI 已更新，是否重启本地环境？',
        '已安装 '+installed+'，本机仍在运行 '+request.version+'。立即重启将断开本机连接，正在进行的任务可能中断，请先保存工作。稍后可在「本机工作台」中重启服务。',
        '立即重启','稍后重启');
      if(!confirmed){
        if(returnToWorkspace)await closePanel();
        return;
      }
      selectPane('workbench');
      const current=await refreshCloudcli().catch(()=>null);
      if(!sameService(current)){
        $('service-result').textContent='本机服务或安装版本已变化，未执行重启。请核对后手动重启。';
        return;
      }
      await controlService(request);
    });
  }
  setTimeout(offer,0);
}
$('clear-cloudcli-cache').onclick=()=>run(async()=>{
  if(!await confirmUpdate('清理 CloudCLI 依赖缓存','删除灵妙专用的依赖下载缓存和复用记录。保留已安装版本、项目、配置和系统 npm 缓存。下次安装将重新下载依赖。','清理缓存'))return;
  const status=$('cloudcli-cache-result');
  status.textContent='正在清理…';
  try{
    await invoke('clear_cloudcli_dependency_cache');
    status.textContent='依赖缓存已清理。需要重装时，请在本机环境中选择 CloudCLI 重装。';
  }catch(e){status.textContent='清理失败，请确认当前没有正在运行的安装任务。';}
});
async function local(cmd){
  notice(cmd==='start_local'?'正在启动本机服务……':'正在查找本机实例……');
  $('service-result').textContent='';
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
  if((event.key==='F12'||(event.key.toLowerCase()==='i'&&(isMac?event.altKey&&event.metaKey:event.ctrlKey&&event.shiftKey))) &&
      !event.repeat && !document.querySelector('dialog[open]') && !$('workspace-devtools').disabled){
    event.preventDefault();
    $('workspace-devtools').click();
    return;
  }
  if(event.key!=='Escape' || connectionDialog.open || updateDialog.open || $('agent-confirm').open || busy)return;
  if(switcherOpen){
    event.preventDefault();
    run(()=>toggleSwitcher(switcherKind));
  }else if(expanded && (active||product==='chatgpt') && !$('diagnostics-dialog').open){
    event.preventDefault();
    run(closePanel);
  }
});
// Catalog authorization is kept separate from manual connection metadata.
const help=$('catalog-help'),tip=$('catalog-tip');
function showHelp(open){
  tip.hidden=!open;
  help.setAttribute('aria-expanded',String(open));
}
help.onmouseenter=()=>showHelp(true);
help.onfocus=()=>showHelp(true);
help.onclick=()=>showHelp(true);
help.onblur=()=>showHelp(false);
help.parentElement.onmouseleave=()=>showHelp(false);
document.addEventListener('pointerdown',event=>{
  if(!help.parentElement.contains(event.target))showHelp(false);
});
document.addEventListener('keydown',event=>{
  if(event.key==='Escape'&&!tip.hidden){
    event.stopPropagation();
    showHelp(false);
  }
},true);
const catalogKey='lingmiao.shell.catalog.origin.v1';
let catalogEpoch=0,catalogTimer=null,catalogPhase='idle',employee=null,listing=false;
let lastListing=0,catalogRows=[],catalogKeepaliveBusy=false;
try{
  const config=JSON.parse(localStorage.getItem(catalogKey)??'{"issuer":"https://auth.agent-os.lingmiaoai.com/realms/agent-os","console":"https://console.agent-os.lingmiaoai.com"}');
  $('catalog-issuer').value=typeof config.issuer==='string'?config.issuer:'';
  $('catalog-console').value=typeof config.console==='string'?config.console:'';
}catch{}
$('catalog-settings').open=!$('catalog-issuer').value||!$('catalog-console').value;
function catalogFeedback(message,error=false){
  $('catalog-feedback').textContent=message;
  $('catalog-feedback').dataset.error=String(error);
}
function catalogControls(){
  const signed=!!employee, running=catalogPhase==='login';
  if(!signed){
    $('delivery-login').textContent=({restore:'恢复中…',recovery:'重试恢复',login:'等待验证'})[catalogPhase]||'登录企业账号';
    $('delivery-login').disabled=busy||installRequested||!['idle','recovery'].includes(catalogPhase);
    $('releaseInfo').textContent=workbenchGateMessage();
  }
  $('catalog-login').hidden=signed||catalogPhase!=='idle';
  $('catalog-challenge').hidden=!running;
  $('catalog-recovery').hidden=catalogPhase!=='recovery';
  $('catalog-identity').hidden=!signed;
  $('catalog-directory').hidden=!signed;
  $('catalog-status').dataset.signed=String(signed);
  $('catalog-status').textContent=({login:'等待验证',restore:'正在恢复',recovery:'待验证',cancel:'正在取消',logout:'正在退出'})[catalogPhase]||(signed?'已登录':'未登录');
  for(const id of ['catalog-refresh','catalog-logout','catalog-switch']){
    $(id).disabled=catalogPhase!=='idle'||busy||(id==='catalog-refresh'&&listing);
  }
  if(switcherOpen&&switcherKind==='environment')renderQuickConnections();
}
function stopChallenge(){
  clearTimeout(catalogTimer);
  $('catalog-user-code').textContent='';
  $('catalog-verification').textContent='';
}
function showAccount(result){
  if(!result?.employee?.username||result.status!=='signedIn')throw Error('未能核验企业账号，请重新登录。');
  employee=result.employee;
  $('catalog-username').value='';
  $('catalog-name').textContent=employee.displayName;
  $('catalog-account').textContent=employee.username===employee.displayName?'':'@'+employee.username;
  $('catalog-company').textContent=new URL(result.console).hostname;
  $('catalog-storage').hidden=!!result.remembered;
  catalogPhase='idle';stopChallenge();catalogFeedback('');clearDelivery();catalogControls();
  void refreshCatalog();void refreshDelivery(state.autoCheck);
}
function clearRows(){
  catalogRows=[];lastListing=0;
  $('catalog-instances').replaceChildren();
  $('catalog-count').textContent='';
  $('catalog-result').textContent='';
  $('catalog-ai').hidden=true;
  $('catalog-result').dataset.error='false';
}
async function connectCatalog(item,epoch,reload=false){
  if(!employee||epoch!==catalogEpoch||catalogPhase!=='idle'||!catalogRows.includes(item))return;
  const url=normalize(item.origin);
  const result=await invoke('check_connection',{url});
  if(!result.enterpriseSso||!result.ownerReady||result.needsSetup)
    throw Error('该实例尚未启用企业模式或 Owner 未就绪，请联系管理员。');
  if(!employee||epoch!==catalogEpoch||!catalogRows.includes(item))return;
  await connect({id:'catalog:'+item.instanceId,name:item.name,url,enterprise:true,catalog:true,instanceId:item.instanceId},false,null,reload,true);
}
function renderCatalog(rows,epoch){
  catalogRows=rows;
  const root=$('catalog-instances');
  $('catalog-count').textContent=String(rows.length);
  $('catalog-ai').hidden=!rows.length;
  $('catalog-result').textContent=rows.length?'选择实例后，自动使用当前企业身份连接。':'尚未分配可用实例，请联系管理员在「实例管理」中授权。';
  for(const item of rows){
    const row=document.createElement('div');row.className='instance';
    const details=document.createElement('div');details.className='details';
    const title=document.createElement('strong');title.textContent=item.name;
    const address=document.createElement('small');address.textContent=item.origin;
    details.append(title,address);row.append(details);
    const button=document.createElement('button');button.type='button';button.textContent='连接';
    button.onclick=()=>run(()=>connectCatalog(item,epoch));
    row.append(button);root.append(row);
  }
}
async function refreshCatalog(manual=false){
  if(!employee||listing||catalogPhase!=='idle')return;
  const epoch=++catalogEpoch;
  listing=true;clearRows();
  $('catalog-result').textContent='正在查询已授权实例…';catalogControls();
  try{
    const result=await invoke('catalog_instances',{manual});
    if(epoch!==catalogEpoch)return;
    if(!result){
      await leaveCatalog(false,true);
      return;
    }
    if(result.workspaceClosed && active?.catalog){
      clearCatalogWorkspace();
      catalogFeedback('当前实例的授权或地址已变更，已关闭该工作区。请选择仍有权限的实例。');
      render();
    }else catalogFeedback('');
    $('catalog-storage').hidden=!!result.remembered;
    lastListing=Date.now();
    renderCatalog(result.instances,epoch);
  }catch(error){
    if(epoch!==catalogEpoch)return;
    clearRows();
    $('catalog-result').textContent=error?.message||String(error);
    $('catalog-result').dataset.error='true';
  }finally{if(epoch===catalogEpoch){listing=false;catalogControls();}}
}
function loginError(error){
  stopChallenge();catalogPhase='idle';catalogControls();
  catalogFeedback(error?.message||String(error),true);
}
function pollCatalog(epoch,delay){
  catalogTimer=setTimeout(async()=>{
    if(epoch!==catalogEpoch)return;
    try{
      const result=await invoke('catalog_poll');
      if(epoch!==catalogEpoch)return;
      if(result.status==='waiting'){pollCatalog(epoch,result.retryAfterMs);return;}
      showAccount(result);
    }catch(e){if(epoch===catalogEpoch)loginError(e);}
  },Math.max(250,delay));
}
$('catalog-form').onsubmit=async event=>{
  event.preventDefault();
  if(catalogPhase!=='idle'||employee)return;
  const username=$('catalog-username').value.trim();
  if(!username){catalogFeedback('请填写管理中心创建的员工用户名。',true);$('catalog-username').focus();return;}
  const issuer=$('catalog-issuer').value.trim(),consoleOrigin=$('catalog-console').value.trim();
  if(!issuer||!consoleOrigin){$('catalog-settings').open=true;catalogFeedback('请填写可信的 IAM 与管理中心地址。',true);return;}
  const epoch=++catalogEpoch;
  catalogPhase='login';catalogControls();$('catalog-code').hidden=true;
  catalogFeedback('正在打开系统浏览器…');
  try{
    const started=await invoke('catalog_start',{issuer,console:consoleOrigin,username});
    if(epoch!==catalogEpoch)return;
    try{localStorage.setItem(catalogKey,JSON.stringify({issuer,console:consoleOrigin}));}catch{}
    $('catalog-user-code').textContent=started.userCode;
    $('catalog-verification').textContent=issuer+'/device';
    $('catalog-code').hidden=false;
    catalogFeedback('请在浏览器中输入校验码，使用 '+username+' 登录并确认授权。');
    pollCatalog(epoch,started.retryAfterMs);
  }catch(e){if(epoch===catalogEpoch)loginError(e);}
};
$('catalog-cancel').onclick=async()=>{
  if(catalogPhase!=='login')return;
  ++catalogEpoch;stopChallenge();catalogPhase='cancel';catalogControls();
  try{await invoke('catalog_cancel');catalogPhase='idle';catalogFeedback('已取消本次企业登录。');}
  catch{catalogPhase='recovery';catalogFeedback('取消未确认，请重试或退出企业账号。',true);}
  catalogControls();
};
// Only failed startup restores are retried. Never undo an explicit sign-out or cancellation.
let retryRestore=false,catalogKeepaliveNotice='';
const employeeStorageError='无法读取或保存本机企业凭据文件。';
const employeeMigrationError='无法迁移旧版企业登录凭据。';
async function restoreCatalog(){
  if(employee||!['idle','recovery'].includes(catalogPhase))return;
  retryRestore=false;
  const epoch=++catalogEpoch;
  catalogPhase='restore';catalogControls();catalogFeedback('');
  try{
    const result=await invoke('catalog_restore');
    if(epoch!==catalogEpoch)return;
    if(result){showAccount(result);return;}
    catalogPhase='idle';catalogControls();
  }catch(error){
    if(epoch!==catalogEpoch)return;
    const message=error?.message||String(error);
    const terminal=message==='企业登录已失效，请重新登录。'||message==='企业续期结果无法确认，为保护账号安全，请重新验证企业账号。';
    const storage=message===employeeStorageError,migration=message===employeeMigrationError;
    retryRestore=!terminal&&!storage&&!migration;catalogPhase=terminal?'idle':'recovery';
    const notice=migration?'旧版企业凭据尚未迁移。请允许访问后点「重试登录」，也可以点「退出企业账号」跳过迁移，再重新登录。':
      storage?'无法读取本机加密文件，请检查当前系统用户、文件权限和磁盘空间后重试。退出企业账号会清除本机登录记录。':message;
    catalogFeedback(notice,true);catalogControls();
  }
}
async function keepCatalogAlive(){
  if(retryRestore&&catalogPhase==='recovery'&&!employee&&!busy)return restoreCatalog();
  if(!employee||catalogPhase!=='idle'||catalogKeepaliveBusy||busy||listing)return;
  const epoch=catalogEpoch;
  catalogKeepaliveBusy=true;
  try{
    const result=await invoke('catalog_keepalive');
    if(epoch!==catalogEpoch||!employee||catalogPhase!=='idle')return;
    if(result==='expired')await leaveCatalog(false,true);
    else if(result==='reauth')await leaveCatalog(false,'uncertain');
    else if(result==='ready'){
      if(catalogKeepaliveNotice){
        if($('catalog-feedback').textContent===catalogKeepaliveNotice)catalogFeedback('');
        catalogKeepaliveNotice='';
        catalogControls();
      }
      if(deliveryStatus==='error')void refreshDelivery(false);
    }
  }catch(error){
    // Transport, file or profile verification failure is not proof of expiry.
    // Keep the UI intact and retry; APIs continue to enforce live permissions.
    if(epoch===catalogEpoch&&employee){
      const reason=error?.message||String(error);
      catalogKeepaliveNotice=reason===employeeStorageError
        ?'本机加密文件暂时无法读写。请检查文件权限和磁盘空间后点「刷新列表」重试。'
        :'企业会话待恢复：'+reason;
      catalogFeedback(catalogKeepaliveNotice,true);
      $('catalog-status').textContent='待恢复';
    }
  }finally{catalogKeepaliveBusy=false;}
}
function clearCatalogWorkspace(){
  if(!active?.catalog)return;
  if(product==='chatgpt'){active=null;clearInterval(poll);$('currentName').textContent='选择工作环境';return;}
  expanded=true;hideQuickSwitcher();$('panel').hidden=false;
  active=null;clearInterval(poll);status('未连接');$('currentName').textContent='选择工作环境';
}
async function leaveCatalog(switching,expired=false){
  if((busy&&!expired)||!['idle','recovery'].includes(catalogPhase))return;
  retryRestore=false;catalogKeepaliveNotice='';
  ++catalogEpoch;listing=false;catalogPhase='logout';clearRows();clearDelivery();catalogControls();
  catalogFeedback('正在退出企业账号…');
  try{
    await invoke(expired?'catalog_expire':'catalog_logout');
    clearCatalogWorkspace();
    employee=null;lastListing=0;catalogPhase='idle';clearDelivery();
    for(const id of ['catalog-name','catalog-account','catalog-company'])$(id).textContent='';
    $('catalog-username').value='';$('catalog-settings').open=false;
    catalogFeedback(expired==='uncertain'?'企业续期结果无法确认，为保护账号安全，请重新验证企业账号。':expired?'企业登录已失效，请重新登录。':switching?'请输入另一位员工的用户名，验证时请在浏览器切换为相同账号。':'已退出灵妙企业账号。本机连接和系统浏览器登录保持不变。');
    render();catalogControls();
    if(switching)$('catalog-username').focus();
  }catch(error){
    catalogPhase=employee?'idle':'recovery';
    catalogFeedback(error?.message||String(error),true);catalogControls();
  }
}
$('catalog-refresh').onclick=()=>refreshCatalog(true);
$('catalog-switch').onclick=()=>leaveCatalog(true);
$('catalog-logout').onclick=$('catalog-forget').onclick=()=>leaveCatalog(false);
$('catalog-retry').onclick=restoreCatalog;
void restoreCatalog();
setInterval(keepCatalogAlive,60000);
async function refreshCatalogDiagnostics(){
  try{
    const d=await invoke('catalog_diagnostics');
    const labels={ready:'会话正常',retry:'网络异常，等待重试',storage:'等待写入本机加密文件',locked:'本机加密文件读写失败',migration:'旧版企业凭据尚未迁移',missing:'本机没有企业登录记录',checking:'待核验身份',reauth:'续期结果不确定，需要重新验证',expired:'已失效',inactive:'未登录'};
    $('catalog-diag-state').textContent='状态：'+(labels[d?.state]||'未能检查')+(d?.profileVerified?' · 身份已核验':'');
    const storage=d?.state==='locked'?'文件暂时无法读写':d?.state==='migration'?'等待迁移到本机加密文件':
      d?.state==='reauth'&&d?.remembered?'本机加密文件（续期中断，旧凭据已停用）':d?.remembered?'本机加密文件（enterprise/employee.v1）':'没有可用记录';
    $('catalog-diag-storage').textContent='凭据存储：'+storage+(d?.legacyCleanup?'。旧版系统凭据可能仍在，灵妙不会再读取。':'');
    $('catalog-diag-renewal').textContent='本次运行最近续期：'+(d?.lastRefreshAt?new Date(d.lastRefreshAt*1000).toLocaleString():'暂无');
  }catch{
    $('catalog-diag-state').textContent='暂时无法读取认证诊断，请稍后重试。';
    $('catalog-diag-storage').textContent='';
    $('catalog-diag-renewal').textContent='';
  }
}
$('catalog-diagnostics').addEventListener('toggle',()=>{if($('catalog-diagnostics').open)void refreshCatalogDiagnostics();});
$('catalog-diag-refresh').onclick=()=>void refreshCatalogDiagnostics();

window.addEventListener('online',()=>void keepCatalogAlive());
window.addEventListener('focus',()=>void keepCatalogAlive());
document.addEventListener('visibilitychange',()=>{if(!document.hidden)void keepCatalogAlive();});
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
$('url').oninput=()=>{$('remember-owner').checked=false;$('remember-row').hidden=true;connectionFeedback();$('login-fields').hidden=false;$('enterprise-hint').hidden=true;};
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
    await connect(item,true,credentials,false,false,credentials&&$('remember-owner').checked?'remember':null);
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
$('reconnect').onclick=()=>run(async()=>{if(!active)throw Error('请先选择连接');await connect(active,false,null,true,!!active.catalog);});
$('enterprise-login').onclick=()=>run(async()=>{if(!active?.enterprise)throw Error('请先选择企业实例');await connect(active,false,null,true,true);});
function renderOnboarding(){
  const visible=pane==='initialize'&&!onboarding.dismissed&&!onboarding.done;
  $('onboarding').hidden=!visible;
  $('onboard-reopen-row').hidden=pane!=='initialize'||visible;
  $('onboard-local-steps').hidden=onboarding.mode!=='local';
  $('onboard-remote-steps').hidden=onboarding.mode!=='remote';
  for(const mode of ['local','remote']){
    $('onboard-'+mode).setAttribute('aria-pressed',String(onboarding.mode===mode));
    $('onboard-'+mode).disabled=preparing||busy||installRequested||Boolean(installSnapshot?.running);
  }
  $('onboard-claude').checked=onboarding.claude;
  $('onboard-codex').checked=onboarding.codex;
  const hasLocal=Boolean(cloudcli?.installedVersion||cloudcli?.externalDetected||cloudcli?.running);
  const grant=deliveryRow()?.device&&deliveryRow()?.status==='active';
  $('onboard-auth').textContent=hasLocal?'已有本机工作台，无需重新授权':grant?'本机已获发行授权':'请在下方验证企业授权';
  $('onboard-runtime').textContent=!cloudcli?'正在检测':cloudcli.runtime.problem?'缺失或不可用 · 安装时自动处理':'已就绪 · '+cloudcli.runtime.nodeVersion;
  $('onboard-workbench').textContent=cloudcli?.running?'运行中':hasLocal?'已安装':cloudcli?'待安装':'正在检测';
  $('onboard-prepare').disabled=environmentBusy||preparing||busy||!cloudcli||installRequested||Boolean(installSnapshot?.running);
  $('onboard-prepare').textContent=preparing?'正在准备工作环境…':hasLocal?'检查所选工具并进入工作台':!grant?'验证授权并继续':'一键准备并进入工作台';
  $('onboard-later').disabled=preparing;
  for(const id of ['onboard-claude','onboard-codex'])$(id).disabled=preparing;
}
function chooseOnboarding(mode){
  onboarding.mode=mode;onboarding.done=false;onboarding.dismissed=false;
  saveOnboarding();$('onboard-result').textContent='';
  selectPane(mode==='remote'?'connections':'initialize');
  renderOnboarding();
}
$('onboard-local').onclick=()=>chooseOnboarding('local');
$('onboard-remote').onclick=()=>chooseOnboarding('remote');
$('onboard-login').onclick=()=>{selectPane('connections');$('employee-catalog').scrollIntoView({block:'start'});};
$('onboard-later').onclick=()=>{onboarding.dismissed=true;saveOnboarding();renderOnboarding();};
$('onboard-reopen').onclick=()=>{onboarding.dismissed=false;onboarding.done=false;saveOnboarding();renderOnboarding();};
for(const agent of ['claude','codex'])$('onboard-'+agent).onchange=()=>{
  onboarding[agent]=$('onboard-'+agent).checked;saveOnboarding();
};
$('onboard-prepare').onclick=async()=>{
  if(environmentBusy||preparing||busy||onboarding.mode!=='local')return;
  const result=$('onboard-result');
  $('onboard-diagnostics').hidden=true;
  $('onboard-diagnostics-result').textContent='';
  if(!cloudcli?.installedVersion&&!cloudcli?.externalDetected&&!cloudcli?.running&&!(deliveryRow()?.device&&deliveryRow()?.status==='active')){
    result.textContent='请先完成企业授权与本机激活，再点击继续。';
    await recordEnvironment('auth','prepare','manual');$('onboard-diagnostics').hidden=false;
    selectPane('workbench');$('delivery-login').scrollIntoView({block:'center'});$('delivery-login').focus();return;
  }
  preparing=true;renderOnboarding();
  await run(async()=>{
    try{
      await refreshCloudcli('cloudcli');
      if(!cloudcli.installedVersion&&!cloudcli.externalDetected&&!cloudcli.running){
        result.textContent='正在检查已授权工作台版本…';
        await checkRelease(false);
        if(!candidate)throw Error('未取得可安装的工作台版本，请检查企业发行授权。');
        result.textContent='正在安装工作台和缺失的 Node.js / npm，详细进度见下方。';
        if(!await installWorkbench(true))throw Error('工作台安装未完成，请重试。');
      }
      if(onboarding.claude||onboarding.codex){
        $('onboard-git').textContent='正在检查并准备 Git / Git Bash…';
        const git=await invoke('prepare_local_git');
        $('onboard-git').textContent=git+' · 已就绪';
      }else $('onboard-git').textContent='未选择编程工具 · 按需安装';
      for(const agent of ['claude','codex']){
        if(!onboarding[agent])continue;
        const name=agent==='claude'?'Claude Code':'Codex';
        $('onboard-agent-state').textContent='正在检查 '+name;
        const before=await invoke('local_agent',{agent,action:'inspect',edit:null});
        if(!before.executable||!/^\d+\.\d+/.test(before.version||'')){
          $('onboard-agent-state').textContent='正在安装 '+name+'（自动补齐运行时）';
          await invoke('local_agent',{agent,action:before.executable?'repair':'install',edit:null});
        }
        const after=await invoke('local_agent',{agent,action:'inspect',edit:null});
        if(!after.executable||!/^\d+\.\d+/.test(after.version||''))throw Error(name+' 未通过安装检测，请重试。');
        $('onboard-agent-state').textContent=name+' '+after.version+' 已就绪';
      }
      result.textContent='正在启动并连接本机工作台…';
      await local('start_local');
      onboarding.done=true;saveOnboarding();
      await recordEnvironment('onboarding','prepare','ok');
      // This is a handoff, not an assertion that the Harness or AI credentials
      // have been prepared. The instance UI owns those operations.
      const opened=await invoke('workspace_settings',{url:active.url,tab:'harness'}).catch(()=>false);
      await recordEnvironment('harness','handoff',opened?'manual':'error');
    }catch(error){
      result.textContent='准备未完成：'+(error?.message||String(error))+'。已完成的组件会在重试时复用。';
      await recordEnvironment('onboarding','prepare','error');$('onboard-diagnostics').hidden=false;
    }finally{preparing=false;renderOnboarding();}
  });
};

// Opening the pane is a read-only inventory. Explicit checks also prepare missing dependencies.
const environmentItems=[
  ['auth','企业授权'],['node','Node.js / npm'],['git','Git / Git Bash'],
  ['cloudcli','CloudCLI'],['claude','Claude Code'],['codex','Codex'],['harness','Agent-OS Harness']
];
const environmentState=new Map(environmentItems.map(([id])=>[id,{status:'pending',detail:'等待检查'}]));
const runtimeScopes={frontend:'前端运行',network:'网络请求',service:'CloudCLI 服务'};
const runtimeStages={exception:'脚本异常',rejection:'未处理的 Promise',console:'Console 错误',asset:'资源加载失败',
  loading:'正在加载历史',committed:'聊天内容已显示',empty:'暂无消息',failed:'历史加载失败',invalid:'历史响应无效',
  decoded:'历史响应已解析',request:'开始请求',pending:'等待超过 10 秒',response:'请求结束',
  unresponsive:'工作区响应超时',dropped:'记录过多，已丢弃部分事件',finish:'请求完成',slow:'慢请求',closed:'连接中断'};
$('runtime-view').onclick=()=>showDiagnostic();
$('runtime-export').onclick=()=>void exportDiagnostic(null,'runtime-feedback',$('runtime-export'));
for(const button of document.querySelectorAll('[data-log-scope]'))button.onclick=()=>showDiagnostic(button.dataset.logScope);
$('workspace-devtools').onclick=()=>run(async()=>{
  if(!active||product!=='cloudcli')return;
  diagnosticFeedback('devtools-feedback','');
  try{
    await invoke('workspace_devtools');
    if(expanded)await closePanel();
  }catch(e){
    const message=e?.message||String(e);
    if(expanded&&pane==='diagnostics')diagnosticFeedback('devtools-feedback',message,true);
    else notice(message,true);
  }
});
const diagnosticDialog=$('diagnostics-dialog');
let diagnosticRange='hour',diagnosticComponent=null,diagnosticRevision=0,diagnosticTimer=null,diagnosticReading=null;
function diagnosticFeedback(id,message,failed=false){
  const output=$(id);output.textContent=message;output.dataset.error=String(failed);
}
async function recordEnvironment(component,action,status){
  try{await invoke('diagnostic_mark',{component,action,status});}
  catch{
    diagnosticFeedback('environment-diagnostics-result','本机诊断日志写入失败，请检查磁盘空间及目录权限。',true);
    diagnosticFeedback('onboard-diagnostics-result','本机诊断日志写入失败，请检查磁盘空间及目录权限。',true);
  }
}
function formatDiagnostic(text){
  return String(text||'').split('\n').filter(Boolean).map(line=>{
    try{
      const e=JSON.parse(line),runtime=runtimeScopes[e.component];
      const action=runtime?({local:'本机',remote:'远程',history:'历史',api:'接口'}[e.action]||e.action):e.action;
      const step=runtime?(runtimeStages[e.step]||e.step):e.step;
      return [new Date(e.at).toLocaleString(),runtime||e.component,action,e.operationId,step,e.detail].filter(Boolean).join('  |  ');
    }
    catch{return '无法读取该日志记录';}
  }).join('\n');
}
async function readDiagnostic(){
  const revision=diagnosticRevision,component=diagnosticComponent;
  if(diagnosticReading===revision)return;
  diagnosticReading=revision;
  const field=$('diagnostics-content');
  try{
    const report=await invoke('diagnostic_read',{component,range:diagnosticRange});
    if(revision!==diagnosticRevision||!diagnosticDialog.open)return;
    const content=formatDiagnostic(report.text);
    if(field.value!==content){
      const follow=!field.value||field.scrollHeight-field.scrollTop-field.clientHeight<24;
      const scroll=field.scrollTop,selection=[field.selectionStart,field.selectionEnd];
      field.value=content;
      if(follow)field.scrollTop=field.scrollHeight;
      else{field.setSelectionRange(...selection);field.scrollTop=scroll;}
    }
    $('diagnostics-copy').disabled=!report.total;
    $('diagnostics-summary').textContent=report.total
      ? '共 '+report.total+' 条记录 · 每 2 秒自动刷新'+(report.truncated?' · 仅显示最近 1500 条，导出包含所选范围全部记录':'')
      : '暂无日志，正在自动刷新。';
  }catch(e){
    if(revision!==diagnosticRevision||!diagnosticDialog.open)return;
    $('diagnostics-summary').textContent='读取失败：'+(e?.message||String(e))+' · 将自动重试';
  }finally{if(diagnosticReading===revision)diagnosticReading=null;}
}
for(const range of ['install','hour','day','week']){
  $('logs-'+range).onclick=()=>showDiagnostic(diagnosticComponent,range);
}
function showDiagnostic(component=null,range='hour'){
  diagnosticRange=range;
  $('logs-install').hidden=component!=='cloudcli';
  for(const key of ['install','hour','day','week']){
    $('logs-'+key).classList.toggle('primary',key===range);
    $('logs-'+key).setAttribute('aria-pressed',String(key===range));
  }
  diagnosticComponent=component;++diagnosticRevision;
  $('diagnostics-title').textContent=(runtimeScopes[component]||environmentItems.find(([id])=>id===component)?.[1]||'全部组件')+' · 实时诊断日志';
  diagnosticFeedback('diagnostics-feedback','');$('diagnostics-open-downloads').hidden=true;
  $('diagnostics-content').value='';$('diagnostics-copy').disabled=true;
  $('diagnostics-summary').textContent='正在读取本机日志…';
  if(!diagnosticDialog.open)diagnosticDialog.showModal();
  if(diagnosticTimer!==null)clearInterval(diagnosticTimer);
  diagnosticTimer=setInterval(()=>void readDiagnostic(),2000);
  void readDiagnostic();
}
async function exportDiagnostic(component=null,target='environment-diagnostics-result',button=null,range='hour'){
  if(button)button.disabled=true;
  diagnosticFeedback(target,'正在生成诊断 ZIP…');
  try{
    const path=await invoke('diagnostic_export',{component,range});
    diagnosticFeedback(target,'已导出至系统下载目录：'+path);
    if(target==='diagnostics-feedback')$('diagnostics-open-downloads').hidden=false;
  }catch(e){diagnosticFeedback(target,'导出失败：'+(e?.message||String(e)),true);}
  finally{if(button)button.disabled=false;}
}
$('diagnostics-close').onclick=()=>diagnosticDialog.close();
diagnosticDialog.addEventListener('close',()=>{++diagnosticRevision;if(diagnosticTimer!==null)clearInterval(diagnosticTimer);diagnosticTimer=null;});
$('diagnostics-refresh').onclick=()=>void readDiagnostic();
$('diagnostics-copy').onclick=async()=>{
  const field=$('diagnostics-content');
  try{
    if(navigator.clipboard?.writeText)await navigator.clipboard.writeText(field.value);
    else {field.select();if(!document.execCommand('copy'))throw Error('copy unavailable');}
    diagnosticFeedback('diagnostics-feedback','日志已复制');
  }catch{field.select();diagnosticFeedback('diagnostics-feedback','无法自动复制，已选中日志，请使用系统快捷键复制。',true);}
};
$('diagnostics-export').onclick=()=>void exportDiagnostic(diagnosticComponent,'diagnostics-feedback',$('diagnostics-export'),diagnosticRange);
$('diagnostics-open-downloads').onclick=async()=>{
  try{await invoke('open_downloads');}catch(e){diagnosticFeedback('diagnostics-feedback','无法打开下载目录：'+(e?.message||String(e)),true);}
};
$('install-view-logs').onclick=()=>showDiagnostic('cloudcli','install');
$('install-export-logs').onclick=()=>void exportDiagnostic('cloudcli','install-log-result',$('install-export-logs'),'install');
$('environment-view-logs').onclick=()=>showDiagnostic();
$('environment-export-logs').onclick=()=>void exportDiagnostic(null,'environment-diagnostics-result',$('environment-export-logs'));
$('onboard-view-logs').onclick=()=>showDiagnostic();
$('onboard-export-logs').onclick=()=>void exportDiagnostic(null,'onboard-diagnostics-result',$('onboard-export-logs'));
let environmentLogReading=false;
async function refreshActiveEnvironmentLogs(){
  if(!environmentBusy||environmentLogReading)return;
  environmentLogReading=true;
  try{
    for(const [id,item] of environmentState){
      if(!['checking','repairing'].includes(item.status))continue;
      const preview=document.querySelector('[data-live-component="'+id+'"]');
      if(!preview)continue;
      try{
        const report=await invoke('diagnostic_read',{component:id});
        if(!preview.isConnected)continue;
        const entries=String(report.text||'').split('\n').flatMap(line=>{try{return [JSON.parse(line)];}catch{return [];}});
        const begin=entries.findLastIndex(e=>e.step==='begin');
        const current=begin>=0?entries.slice(begin).filter(e=>e.operationId===entries[begin].operationId):[];
        const pending=current.length&&current[0].at>=item.startedAt-1000&&!current.some(e=>e.step==='finish');
        if(pending){
          const progress=current.findLast(e=>e.step==='download-progress');
          const elapsed=Math.max(0,Math.floor((Date.now()-current[0].at)/1000));
          const bytes=progress?.detail.match(/bytes=(\d+); total=(\d+|-)/);
          const received=bytes?Number(bytes[1]):0,total=bytes&&bytes[2]!=='-'?Number(bytes[2]):0;
          const download=bytes?' · 已下载 '+(received/1048576).toFixed(1)+' MiB'+(total?' / '+(total/1048576).toFixed(1)+' MiB ('+Math.min(100,Math.floor(received/total*100))+'%)':''):'';
          preview.textContent='已运行 '+elapsed+' 秒'+download+'\n'+formatDiagnostic(current.slice(-4).map(e=>JSON.stringify(e)).join('\n'));
        }else preview.textContent='正在等待本次操作的实时日志…';
      }catch{if(preview.isConnected)preview.textContent='暂时无法读取实时日志；将自动重试。';}
    }
  }finally{environmentLogReading=false;}
}
setInterval(()=>void refreshActiveEnvironmentLogs(),2000);
function setEnvironment(id,status,detail){environmentState.set(id,{status,detail,startedAt:Date.now()});renderEnvironment();if(['checking','repairing'].includes(status))void refreshActiveEnvironmentLogs();}
function renderEnvironment(){
  const root=$('environment-rows');root.replaceChildren();
  const labels={pending:'未检查',checking:'检查中',ok:'通过',missing:'待安装',error:'异常',stopped:'未运行',manual:'需核验',repairing:'修复中'};
  for(const [id,name] of environmentItems){
    const item=environmentState.get(id),row=document.createElement('div');row.className='environment-row';
    const info=document.createElement('div'),title=document.createElement('strong'),detail=document.createElement('p');
    title.textContent=name;detail.className='detail';detail.textContent=item.detail;info.append(title,detail);
    if(item.status!=='pending'){
      const logs=document.createElement('div');logs.className='environment-diagnostic-actions';
      const view=document.createElement('button');view.type='button';view.textContent='查看日志';view.setAttribute('aria-label',name+' 查看日志');view.onclick=()=>showDiagnostic(id);
      const exportLogs=document.createElement('button');exportLogs.type='button';exportLogs.textContent='导出日志';exportLogs.setAttribute('aria-label',name+' 导出日志');exportLogs.onclick=()=>void exportDiagnostic(id,'environment-diagnostics-result',exportLogs);
      logs.append(view,exportLogs);info.append(logs);
      if(['checking','repairing'].includes(item.status)){
        const preview=document.createElement('pre');preview.className='environment-live-log';preview.dataset.liveComponent=id;
        preview.textContent='正在等待本次操作的实时日志…';info.append(preview);
      }
    }
    const status=document.createElement('span');status.className='environment-status';status.dataset.state=item.status;status.textContent=labels[item.status];
    const check=document.createElement('button');check.type='button';check.textContent='检查并补齐';check.disabled=environmentBusy;check.onclick=()=>void checkEnvironment([id],true);
    const action=document.createElement('button');action.type='button';action.textContent=id==='auth'?'授权管理':id==='harness'?'打开诊断':id==='git'&&!navigator.platform.startsWith('Win')&&item.status==='ok'?'系统管理':item.status==='ok'?'重装':item.status==='stopped'?'启动':item.status==='missing'?'安装':'修复';
    action.disabled=environmentBusy||['pending','checking','repairing'].includes(item.status);
    action.onclick=()=>void repairEnvironment([id],true);
    row.append(info,status,check,action);root.append(row);
  }
  const values=[...environmentState.values()],done=values.filter(x=>!['pending','checking','repairing'].includes(x.status)).length;
  $('environment-progress').value=done;
  $('environment-summary').textContent=values.filter(x=>x.status==='ok').length+' 项通过 · '+done+'/'+values.length+' 项已检查';
  $('environment-check').disabled=environmentBusy;$('environment-repair').disabled=environmentBusy||!values.some(x=>['missing','error','stopped'].includes(x.status));$('environment-enter').disabled=environmentBusy;
}
async function probeEnvironment(id){
  setEnvironment(id,'checking','正在检测…');
  try{
    if(id==='auth'){
      if(employee)await refreshDelivery(false);
      const row=deliveryRow();
      setEnvironment(id,row?.device&&row.status==='active'?'ok':'manual',row?.device&&row.status==='active'?'企业发行授权及本机激活有效':'未核验有效发行授权；已有工作台仍可使用');
    }else if(id==='node'){
      const data=await refreshCloudcli('node'),rt=data.runtime;
      setEnvironment(id,rt.problem?'error':'ok',rt.problem||('Node.js '+rt.nodeVersion+' · npm '+rt.npmVersion));
    }else if(id==='git'){
      setEnvironment(id,'ok',await invoke('check_local_git'));
    }else if(id==='cloudcli'){
      const data=await refreshCloudcli('cloudcli'),version=data.installedVersion||data.externalVersion;
      setEnvironment(id,data.running?'ok':version?'stopped':data.externalDetected?'error':'missing',data.running?'健康接口正常 · '+data.running.health.version:version?'已安装 '+version+'，未运行':data.externalDetected?'发现外部安装，但版本检测失败':'未发现本机工作台');
    }else if(id==='harness'){
      setEnvironment(id,'manual','由本机 CloudCLI 的 Harness 页面检测组件完整性；此处不将未验证状态标记为通过');
    }else{
      const data=await invoke('local_agent',{agent:id,action:'inspect',edit:null});
      const valid=data.executable&&/^\d+\.\d+/.test(data.version||'');
      setEnvironment(id,valid?'ok':data.executable?'error':'missing',valid?data.version+' · '+data.executable:data.executable?'命令版本检测失败':'未发现可执行文件');
    }
  }catch(e){setEnvironment(id,'error',e?.message||String(e));}
  finally{await recordEnvironment(id,'check',environmentState.get(id).status);}
}
// A failed component never prevents later independent probes. Automatic
// preparation never upgrades an already healthy component or starts a stopped service.
async function checkEnvironment(ids=environmentItems.map(([id])=>id),prepare=false){
  if(environmentBusy||busy||preparing||installRequested||installSnapshot?.running)return;
  environmentStarted=true;environmentBusy=true;renderEnvironment();renderOnboarding();
  try{
    for(const id of ids){
      await probeEnvironment(id);
      const state=environmentState.get(id).status;
      if(prepare&&['missing','error'].includes(state)&&['node','git','claude','codex','cloudcli'].includes(id)){
        if(id==='cloudcli'&&(state!=='missing'||!deliveryRow()?.device||deliveryRow()?.status!=='active'))continue;
        await repairEnvironmentItem(id,state,false);
      }
    }
  }finally{environmentBusy=false;renderEnvironment();renderOnboarding();}
}
async function repairEnvironmentItem(id,before,explicit){
  setEnvironment(id,'repairing','正在安装或修复，保留原有配置…');
  let failed=false;
  try{
    if(id==='node')await invoke('repair_node_runtime',{reinstall:explicit&&before==='ok'});
    else if(id==='git')await invoke('repair_local_git',{reinstall:explicit&&before==='ok'});
    else if(id==='cloudcli'){
      if(before==='stopped'){await invoke('start_local');}
      else{
        await checkRelease(true,explicit);
        if(!candidate)throw Error('未取得授权安装包；请先核验工作台授权及发行渠道。');
        if(!await installWorkbench(true,explicit))throw Error('安装未完成');
      }
    }else await invoke('local_agent',{agent:id,action:before==='missing'?'install':'repair',edit:null});
    await probeEnvironment(id);
  }catch(e){
    failed=true;
    const reason=e?.message||String(e);
    if(explicit&&before==='ok'){
      await probeEnvironment(id);
      if(environmentState.get(id).status==='ok')setEnvironment(id,'ok','重装失败，但原有版本仍可用：'+reason);
      else setEnvironment(id,'error',reason);
    }else setEnvironment(id,'error',reason);
  }
  finally{await recordEnvironment(id,'repair',failed?'error':environmentState.get(id).status);}
}
async function repairEnvironment(ids,individual=false){
  if(environmentBusy||busy||preparing||installRequested||installSnapshot?.running)return;
  if(!await confirmUpdate('本机环境修复',individual?'按所选组件执行安装或重装，保留配置和已有项目。':'只修复检测异常或未安装的组件，正常组件不会重复安装。','确认执行'))return;
  if(environmentBusy||busy||preparing||installRequested||installSnapshot?.running)return;
  environmentBusy=true;renderEnvironment();renderOnboarding();
  try{
    for(const id of ids){
      const before=environmentState.get(id).status;
      if(!individual&&!['missing','error','stopped'].includes(before))continue;
      if(id==='auth'){await recordEnvironment(id,'handoff','manual');selectPane('workbench');$('delivery-login').focus();continue;}
      if(id==='harness'){
        try{if(!isOwnerTarget(active))await local('start_local');const opened=await invoke('workspace_settings',{url:active.url,tab:'harness'});await recordEnvironment(id,'handoff',opened?'manual':'error');if(!opened)setEnvironment(id,'error','无法打开本机 Harness 诊断，请先启动本机工作台。');}
        catch(e){setEnvironment(id,'error',e?.message||String(e));await recordEnvironment(id,'handoff','error');}
        continue;
      }
      if(id==='git'&&!navigator.platform.startsWith('Win')&&before==='ok'){
        $('environment-result').textContent='系统 Git 已正常，不覆盖已安装版本。';await recordEnvironment(id,'repair','manual');continue;
      }
      await repairEnvironmentItem(id,before,true);
    }
  }finally{environmentBusy=false;renderEnvironment();renderOnboarding();}
}
$('environment-check').onclick=()=>void checkEnvironment(undefined,true);
$('environment-repair').onclick=()=>void repairEnvironment(environmentItems.map(([id])=>id));
$('environment-enter').onclick=()=>run(()=>local('start_local'));
renderEnvironment();

appearance();render();
if(!onboarding.dismissed&&!onboarding.done&&onboarding.mode==='remote')selectPane('connections');
setInterval(syncWorkspaceTheme,500);
systemAppearance.addEventListener('change',()=>{
  if(state.theme==='system')requestThemeSync();
});
invoke('plugin:app|version').then(version=>{
  $('app-version').textContent='灵妙 '+version;
  if(!appStatus)$('app-current').textContent='当前 '+version;
}).catch(()=>{$('app-current').textContent='无法读取当前客户端版本';});
selectPane(!onboarding.dismissed&&!onboarding.done?(onboarding.mode==='remote'?'connections':'initialize'):'workbench');
const last=state.items.find(x=>x.id===state.last);
function startMaintenanceChecks(){
  if(state.autoCheck){void checkAllUpdates();return;}
  void refreshCloudcli().then(()=>{
    if(!active&&!cloudcli.installedVersion&&!cloudcli.externalDetected&&!cloudcli.running)
      void checkRelease(false).catch(()=>{});
  }).catch(e=>{$('runtime-status').textContent='检查失败：'+(e?.message||String(e));});
}
// Only remembered connection restoration is awaited; local environment
// probing and release queries never block a new remote connection.
if(last){
  void run(async()=>{try{await connect(last);}catch(e){
    if(isOwnerTarget(last)){
      try{await local('start_local');return;}catch(error){notice(error?.message||String(error),true);return;}
    }
    notice(e?.message||String(e),true);
  }}).finally(startMaintenanceChecks);
}else startMaintenanceChecks();

let serviceRequest=null;
for(const id of ['restart-service','stop-service'])$(id).onclick=()=>{
  const restart=id==='restart-service',version=cloudcli.running.health.version;
  serviceRequest={restart,version,serviceId:cloudcli.running.serviceId};
  $('agent-confirm-title').textContent=$(id).textContent+' · CloudCLI '+version;
  $('agent-confirm-text').textContent='所有连接将断开，进行中的任务可能中断，请先保存工作。'+(restart?'将启动已安装的 '+cloudcli.installedVersion+'。':'停止后可点击「启动本机」恢复。');
  $('agent-confirm').showModal();
};
async function controlService(request){
  const result=$('service-result');
  result.textContent=request.restart?'正在重启本机服务…':'正在停止本机服务…';
  try{
    const found=await invoke('control_local',request);
    cloudcli.running=found;
    showCloudcli();
    $('releaseInfo').textContent='';
    if(!found){
      if(state.last==='local'){state.last=null;save();}
      if(isOwnerTarget(active)){clearInterval(poll);status('本机服务已停止');}
      result.textContent='已停止本机服务。';
    }else{
      result.textContent=found.health.version===cloudcli.installedVersion?'已重启，当前版本 '+found.health.version+'。':'服务已启动，运行版本与已安装版本不一致，请核对。';
      if(isOwnerTarget(active))await connect(active,false,null,true);
    }
  }catch(e){
    result.textContent=e?.message||String(e);
    await refreshCloudcli().catch(()=>{});
  }
}
let agentRevision='',agentRequest=0,pendingAction='';
const confirmations={
  install:'自动准备缺少的 Node.js / npm，再在本机用户目录安装工具，仅供灵妙托管服务使用。',
  update:'使用 Claude 原生更新器或在原 npm 安装目录更新程序，终端也会使用更新后的版本。正在运行的会话不会重启。',
  repair:'在灵妙托管目录重新安装最新版本，保留用户配置。',
  remove:'仅卸载灵妙安装的工具，保留配置与备份。',
  save:'更新用户配置并保留上一个版本。填写的新密钥将以明文写入工具配置，备份可能含旧密钥。请核对地址是否可信。',
  restore:'用上次备份替换当前用户配置，同时将当前内容保存为新的备份。'
};
let codexInfo=null,codexMode='';
function selectCodexMode(mode){
  codexMode=mode;
  const custom=mode==='custom';
  for(const b of document.querySelectorAll('[data-codex-mode]')){
    b.setAttribute('aria-pressed',String(b.dataset.codexMode===mode));
    b.hidden=b.dataset.codexMode==='existing'&&codexInfo.mode!=='existing';
    b.disabled=!!codexInfo.locked;
  }
  for(const id of ['agent-endpoint','agent-key'])$(id).closest('label').hidden=!custom;
  $('agent-key').value='';
  $('agent-endpoint').value=custom?codexInfo.customEndpoint||'':'';
  $('agent-key').placeholder=codexInfo.customKey?'留空使用已保存的密钥':'请输入 API Key';
  $('agent-note').textContent=codexInfo.locked?'当前 profile 覆盖连接或模型，请在原配置中修改。':
    (mode!==codexInfo.mode?'尚未切换，请点击「备份并保存」。':'')+
    (custom?'使用 Responses API。首次配置或更换地址需填写新密钥，配置与备份以明文保存。':
    mode==='official'?'使用 Codex 官方登录。未登录时请在终端执行 codex login。保留已保存的自定义供应商。':'沿用当前供应商配置。切换到自定义 API Key 会单独保存灵妙供应商。');
}
for(const b of document.querySelectorAll('[data-codex-mode]'))b.onclick=()=>{
  if(codexMode!==b.dataset.codexMode)selectCodexMode(b.dataset.codexMode);
};
async function agentAction(action){
  const agent=pane,request=++agentRequest;
  const name=agent==='claude'?'Claude Code':'Codex';
  const model=agent==='claude'?'Haiku':'gpt-6-luna';
  $('probe-note').textContent='手动检测会使用当前 CLI 配置向 '+model+' 发送一次简短请求，可能产生费用。未保存的编辑不会生效。';
  const buttons=document.querySelectorAll('[data-agent]');
  $('agent-name').textContent=name;
  if(action==='inspect'){
    $('agent-form').hidden=true;
    $('codex-current').hidden=true;
    $('agent-version').textContent='正在检测…';
    $('agent-executable').textContent=$('agent-auth').textContent='';
    for(const b of buttons)b.hidden=b.dataset.agent!=='inspect';
  }
  for(const b of buttons)b.disabled=true;
  const result=$('agent-result');
  result.textContent=action==='test'?'正在等待 '+model+' 回复，最多 30 秒…':action==='inspect'?'正在读取安装信息…':'正在处理本机 '+name+'…';
  let timer;
  const edit=['save','restore'].includes(action)?{revision:agentRevision,model:$('agent-model').value.trim(),endpoint:$('agent-endpoint').value.trim(),key:$('agent-key').value.trim()}:null;
  if(edit&&agent==='codex')edit.mode=codexMode;
  if(edit)$('agent-key').value='';
  try{
    const task=invoke('local_agent',{agent,action,edit});
    const limit=action==='test'?32000:action==='inspect'?12000:0;
    const data=await (limit?Promise.race([task,new Promise((_,reject)=>{
      timer=setTimeout(()=>reject(Error('检测超时，请重试。')),limit);
    })]):task);
    if(request!==agentRequest||pane!==agent)return;
    if(action==='test'){result.textContent=data.result;return;}
    agentRevision=data.revision;
    $('agent-version').textContent=data.executable?(data.version+' · '+(data.managed?'灵妙托管':data.npm?'npm 安装':data.native?'原生安装':'外部安装')):'未找到可执行程序';
    $('agent-executable').textContent=data.executable||'可以先填写配置，或点击安装（缺少依赖时自动准备）。';
    $('agent-auth').textContent=(agent==='codex'?'当前连接 · ':'')+data.auth;
    $('codex-current').hidden=agent!=='codex'||!data.endpoint;
    $('codex-current').textContent=data.endpoint||'';
    $('agent-path').textContent=data.path;
    $('agent-form').hidden=false;
    $('agent-model').value=data.model;
    $('agent-endpoint').value=data.endpoint;
    $('agent-key').value='';
    $('codex-modes').hidden=agent!=='codex';
    if(agent==='codex'){
      codexInfo=data;
      selectCodexMode(data.mode);
    }else{
      for(const id of ['agent-endpoint','agent-key'])$(id).closest('label').hidden=false;
      $('agent-key').placeholder='留空保留已有凭据';
      $('agent-note').textContent='保留现有认证方式。密钥写入用户配置文件。环境变量和项目配置可能影响实际生效值。';
    }
    const show={save:!data.locked,test:!!data.executable,install:!data.executable,update:data.managed||data.native||data.npm,remove:data.managed,repair:data.managed,restore:data.backup};
    for(const b of buttons)b.hidden=show[b.dataset.agent]===false;
    result.textContent=action==='inspect'?'已读取本机信息。':'操作完成。新配置将在下次启动工具时读取。';
  }catch(error){
    if(request!==agentRequest||pane!==agent)return;
    if(action==='inspect')$('agent-version').textContent='检测未完成';
    result.textContent=error?.message||String(error);
  }finally{clearTimeout(timer);if(request===agentRequest)for(const b of buttons)b.disabled=false;}
}
for(const b of document.querySelectorAll('[data-agent]'))b.onclick=()=>{
  const action=b.dataset.agent;
  if(!confirmations[action])return void agentAction(action);
  serviceRequest=null;pendingAction=action;
  $('agent-confirm-title').textContent=b.textContent+' · '+$('agent-name').textContent;
  const target=pane==='codex'&&codexMode!=='custom'?(codexMode==='official'?'官方 OpenAI':'原有供应商'):($('agent-endpoint').value.trim()||'默认地址');
  $('agent-confirm-text').textContent=confirmations[action]+(action==='save'?' 保存后使用 '+target+'。':'');
  $('agent-confirm').showModal();
};
$('agent-accept').onclick=()=>{const request=serviceRequest;
  $('agent-confirm').close();
  if(request)void run(()=>controlService(request));
  else void agentAction(pendingAction);};
$('agent-cancel').onclick=()=>$('agent-confirm').close();
