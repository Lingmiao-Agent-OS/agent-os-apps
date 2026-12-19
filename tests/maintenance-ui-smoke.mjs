// Actual Chromium UI acceptance with a controlled native IPC fixture.
// Run with LINGMIAO_PLAYWRIGHT_MODULE pointing to Playwright's index.mjs.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { readFile, mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';
const root=fileURLToPath(new URL('../apps/desktop/ui/',import.meta.url));
const out=path.resolve(process.env.LINGMIAO_SCREENSHOT_DIR||'maintenance-artifacts');
await mkdir(out,{recursive:true});
const modulePath=process.env.LINGMIAO_PLAYWRIGHT_MODULE;
if(!modulePath)throw Error('Missing LINGMIAO_PLAYWRIGHT_MODULE');
const {chromium}=await import(pathToFileURL(modulePath).href);
const mime={'.html':'text/html; charset=utf-8','.js':'text/javascript; charset=utf-8','.css':'text/css; charset=utf-8'};
const assets=new Set(['index.html','main.js','maintenance-policy.js','style.css','switcher.html','switcher.css','switcher.js']);
const server=createServer(async(req,res)=>{
  const name=req.url==='/'?'index.html':req.url.slice(1);
  if(!assets.has(name)){res.writeHead(404);res.end();return;}
  try{res.writeHead(200,{'Content-Type':mime[path.extname(name)],'Cache-Control':'no-store'});res.end(await readFile(path.join(root,name)));}
  catch{res.writeHead(500);res.end();}
});
await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
const base='http://127.0.0.1:'+server.address().port;
let browser;
const report=[];
try{
  browser=await chromium.launch({headless:true,executablePath:process.env.CHROMIUM_PATH,args:['--no-sandbox']});
  async function open(fixture,viewport={width:1100,height:850}){
    const context=await browser.newContext({viewport});
    const page=await context.newPage();
    const errors=[];page.on('pageerror',e=>errors.push(e.message));
    await page.addInitScript(({fixture})=>{
      if(fixture.platform)Object.defineProperty(navigator,'platform',{configurable:true,get:()=>fixture.platform==='mac'?'MacIntel':'Win32'});
      const remote={id:'team',name:'远程团队',url:'https://team.example.test/'};
      const local={id:'local',name:'本地 CloudCLI',url:'http://127.0.0.1:3001/'};
      const saved=fixture.mode==='remote'?remote:fixture.mode==='local'?local:null;
      // Seed once. A reload must keep the user's confirmed channel.
      if(!localStorage.getItem('lingmiao.shell.connections.v1'))localStorage.setItem('lingmiao.shell.connections.v1',JSON.stringify({items:saved?[saved]:[],last:saved?.id??null,theme:'light',autoCheck:true}));
      window.__calls=[];window.__gates={};window.__flags={installed:false,installing:false,downloading:false,acceptNavigation:false};
      const gate=name=>new Promise(resolve=>{window.__gates[name]=resolve;});
      const running={url:local.url,serviceId:'managed-fixture',health:{status:'ok',version:'1.37.9.1',installMode:'npm'}};
      window.__TAURI__={core:{invoke:async(cmd,args={})=>{
        window.__calls.push({cmd,args});
        switch(cmd){
          case 'plugin:app|version':return '1.0.0';
          case 'workspace_devtools':case 'connect':case 'panel':case 'switcher':return;
          case 'open_chatgpt_chromium_poc': {
            if(window.__flags.pocMissing)throw Error('未发现 Harness Chromium 运行时记录');
            const reused=!!window.__flags.pocOpened;
            if(!reused||args.loginMode) {window.__flags.pocMode=args.resourceMode;window.__flags.pocLogin=!!args.loginMode;}
            window.__flags.pocOpened=true;
            return {state:reused?'reused':'launched',message:args.loginMode?'已启动 Chromium 完整窗口（登录兼容模式）。':reused?'Chromium 实验窗口已运行，不会创建第二个窗口。':'已启动 Chromium 独立实验窗口。'};
          }
          case 'chatgpt_chromium_resources':return window.__flags.pocOpened?
            {state:'running',mode:window.__flags.pocMode,loginMode:window.__flags.pocLogin,rssMib:2304,cpuPercent:25.5,processCount:7}:{state:'idle'};
          case 'close_chatgpt_chromium':window.__flags.pocOpened=false;return true;
          case 'clear_chatgpt_chromium_cache':if(window.__flags.pocOpened)throw Error('浏览器仍在运行');return 2;
          case 'select_product':return true;
          case 'health':return running.health;
          case 'start_local':return running;
          case 'prepare_local_git':return 'git version 2.56.1.windows.2';
          case 'check_local_git':
            if(fixture.gitFail&&!window.__flags.gitReady)throw Error('无法连接 Git 官方下载源，请检查网络后重试');
            return 'git version 2.56.1.windows.2';
          case 'repair_local_git':
            if(fixture.gitRepairFail)throw Error('模拟 Git 下载失败');
            window.__flags.gitReady=true;return 'git version 2.56.1.windows.2';
          case 'repair_node_runtime':
            if(fixture.liveRepair){
              const entries=JSON.parse(localStorage.getItem('fixture.diagnostics')||'[]');
              entries.push({at:Date.now(),operationId:'node-live',component:'node',action:'repair',step:'begin',detail:'started'});
              localStorage.setItem('fixture.diagnostics',JSON.stringify(entries));
              await gate('node-repair');
            }
            window.__flags.runtimeReady=true;return {nodeVersion:'v22.24.0',npmVersion:'10.9.0',problem:null};
          case 'diagnostic_mark': {
            const entries=JSON.parse(localStorage.getItem('fixture.diagnostics')||'[]');
            entries.push({at:Date.now(),operationId:'fixture-'+entries.length,component:args.component,action:args.action,step:'environment-result',detail:args.status});
            localStorage.setItem('fixture.diagnostics',JSON.stringify(entries));return;
          }
          case 'diagnostic_read': {
            if(window.__flags.logReadFailure)throw Error('本机诊断日志不可用');
            const entries=JSON.parse(localStorage.getItem('fixture.diagnostics')||'[]').filter(e=>!args.component||e.component===args.component);
            return {total:entries.length,truncated:false,text:entries.map(e=>JSON.stringify(e)).join('\n')};
          }
          case 'diagnostic_export':
            if(window.__flags.logExportFailure)throw Error('诊断日志目录不可用');
            return '/fixture/Downloads/lingmiao-diagnostics-'+(args.component||'all')+'.zip';
          case 'open_downloads':return;
          case 'catalog_maintain':return window.__flags.nativeState||'ready';
          case 'catalog_keepalive':
            if(window.__flags.iamOffline)throw Error('网络不可用');
            return window.__flags.iamState||'ready';
          case 'workspace_theme':return null;
          case 'catalog_restore':
            if(fixture.offline&&!window.__flags.online)throw Error('网络不可用');
            return fixture.restored?{status:'signedIn',employee:{username:'lisa',displayName:'李莎'},remembered:true,console:'https://console.example.test'}:null;
          case 'catalog_start':
            window.__flags.username=args.username;
            return {userCode:'TEST-1234',retryAfterMs:260};
          case 'catalog_cancel':case 'catalog_logout':case 'catalog_expire':return;
          case 'catalog_diagnostics':return {state:'ready',remembered:true,lastRefreshAt:1700000000,profileVerified:true};
          case 'catalog_poll':
            if(window.__flags.wrong)throw Error('浏览器登录的账号与所填员工用户名不一致。');
            if(!window.__flags.catalogReady)return {status:'waiting',retryAfterMs:260};
            return {status:'signedIn',employee:{username:window.__flags.username,displayName:'王小明'},remembered:true,console:'https://console.example.test'};
          case 'catalog_instances':
            if(window.__flags.hold)await gate('listing');
            if(window.__flags.forbidden)throw Error('缺少应用权限，请管理员检查灵妙 APP 和 CloudCLI 两项授权。');
            return {remembered:true,workspaceClosed:!!window.__flags.workspaceClosed,instances:window.__flags.empty?[]:[{instanceId:'team-a',name:'授权团队 A',origin:'https://team-a.example.test'}]};
          case 'check_connection':return {enterpriseSso:true,ownerReady:true,needsSetup:false,health:running.health};
          case 'control_local':
            if(args.serviceId!==running.serviceId)throw Error('stale identity');
            if(!args.restart)return null;
            running.health.version=window.__flags.installed?'1.37.12.1':'1.37.9.1';return running;
          case 'local_agent':
            if(fixture.agentMissing&&args.agent==='claude'){
              if(args.action==='install')window.__flags.claudeReady=true;
              if(!window.__flags.claudeReady)return {executable:null,version:null};
            }
            if(args.action==='test')return window.__flags.stall?gate('probe'):{result:'模型返回 OK'};
            if(args.action==='save'&&args.agent==='codex')window.__flags.mode=args.edit.mode;
            const mode=window.__flags.mode||'official';
            return {mode,customEndpoint:'https://example.test/v1',customKey:true,version:'2.1.345',revision:'fixture',executable:'/fixture/bin/'+args.agent,managed:false,backup:true,model:args.edit?.model||'demo',endpoint:mode==='custom'?'https://example.test/v1':'',auth:mode==='official'?'官方 OpenAI · ChatGPT 已登录':'自定义供应商 lingmiao · API Key 已配置',path:'/fixture/config',result:'HTTP 401'};
          case 'workspace_settings':return window.__flags.acceptNavigation;
          case 'install_node_runtime':
            if(window.__flags.runtimeFailure)throw Error('模拟下载校验失败');
            window.__flags.runtimeReady=true;
            return {nodeVersion:'v22.24.0',npmVersion:'10.9.0',problem:null};
          case 'cloudcli_status':
            if(window.__flags.changedIdentity)running.serviceId='another-service';
            return fixture.mode==='local'
            ?{installedVersion:fixture.rollback?'1.37.12.6-rc.1':window.__flags.installed?'1.37.12.1':'1.37.9.1',externalDetected:false,externalVersion:null,running,runtime:{nodeVersion:'v22.12.0',npmVersion:'10.9.0',problem:null}}
            :{installedVersion:window.__flags.installed?'1.37.12.1':null,externalDetected:false,externalVersion:null,running:null,runtime:window.__flags.runtimeReady?{nodeVersion:'v22.24.0',npmVersion:'10.9.0',problem:null}:{nodeVersion:null,npmVersion:null,problem:'未检测到 Node.js。'}};
          case 'distribution_account':
            if(window.__flags.grantError)throw window.__flags.grantError;
            if(!['me','activate'].includes(args.action))throw Error('重复认证不应发生');
            if(args.action==='activate')window.__flags.deliveryActivated=true;
            if(window.__flags.deliveryDenied)return {licenses:[]};
            return {licenses:[{name:'试用团队',tenant:'demo',channels:['stable','preview'],status:'active',device:window.__flags.deliveryActivated?'我的电脑':null,expires:2100000000}]};
          case 'cloudcli_latest':return {version:args.channel==='preview'?'1.37.12.6-rc.2':'1.37.12.1',
            releaseId:'a'.repeat(64),publishedAt:'2026-12-11T05:00:00Z',releaseNotes:'修复工作台切换'};
          case 'desktop_update_check':
            if(fixture.mode==='remote'){await gate('check');throw Error('fixture release network unavailable');}
            if(fixture.rollback){
              const preview=args.channel==='preview';
              return {currentVersion:'1.2.4-rc.1',latestVersion:preview?'1.2.4-rc.10':'1.2.3',
                available:true,downgrade:!preview,supported:true,platform:'macOS ARM64',size:6291456,
                publishedAt:'2026-12-12T00:00:00Z',releaseNotes:'新增渠道选择 <b>仅文本</b>',sha256:'a'.repeat(64)};
            }
            if(args.channel==='preview')return {currentVersion:'1.0.0',latestVersion:null,available:false,supported:true,platform:'Windows x64'};
            return {currentVersion:'1.0.0',latestVersion:'1.1.0',available:true,supported:true,platform:'macOS ARM64',size:6291456,sha256:'a'.repeat(64)};
          case 'clear_cloudcli_dependency_cache':return null;
          case 'cloudcli_install_progress':return window.__flags.dependencyFixture || (window.__flags.installing
            ?{version:'1.37.12.1',phase:'downloading',running:true,startedAt:Date.now()-1000,updatedAt:Date.now(),receivedBytes:20,totalBytes:100,activity:[]}
            :window.__flags.installed?{version:'1.37.12.1',phase:'complete',running:false,startedAt:Date.now()-1000,updatedAt:Date.now(),activity:[]}:null);
          case 'cloudcli_install':
            if(window.__flags.installError)throw window.__flags.installError;
            window.__flags.installing=true;await gate('install');window.__flags.installing=false;window.__flags.installed=true;window.__flags.runtimeReady=true;return '1.37.12.1';
          case 'desktop_update_progress':return window.__flags.downloading
            ?{version:window.__flags.downloadVersion,phase:window.__flags.downloadPhase||'downloading',running:true,receivedBytes:window.__flags.downloadPhase?0:1048576,totalBytes:6291456}:null;
          case 'desktop_update_download':
            window.__flags.downloadVersion=args.selection.version;window.__flags.downloading=true;
            await gate('download');window.__flags.downloading=false;
            if(window.__flags.downloadError)throw Error('模拟连接下载服务器超时');
            return '/fixture/lingmiao_1.1.0.dmg';
          case 'desktop_update_open_browser':return;
          default:throw Error('Unexpected native invocation '+cmd);
        }
      }}};
    },{fixture});
    await page.goto(base);
    return {page,context,errors};
  }
  const visible=async(page,selector)=>{await page.locator(selector).waitFor({state:'visible',timeout:10000});};
  const nativePopup=async page=>{
    await page.waitForFunction(()=>document.getElementById('current').getAttribute('aria-expanded')==='true'
      &&window.__calls.some(c=>c.cmd==='switcher'&&c.args.open&&c.args.popup));
    return page.evaluate(()=>window.__calls.filter(c=>c.cmd==='switcher'&&c.args.open&&c.args.popup).at(-1).args.popup);
  };
  const chooseNative=async(page,name)=>{
    const popup=await nativePopup(page);
    const index=popup.rows.findIndex(row=>row.name===name);
    assert.ok(index>=0,'Requested instance must be in the native snapshot');
    await page.evaluate(index=>window.__lingmiaoSwitcherAction({action:'select',index}),index);
  };
  const hidden=async(page,selector)=>{await page.locator(selector).waitFor({state:'hidden',timeout:10000});};
  const includes=async(page,selector,content)=>{await page.waitForFunction(({selector,content})=>document.querySelector(selector)?.textContent.includes(content),{selector,content});};
  {
    const {page,context,errors}=await open({mode:'local',restored:true,platform:'mac'});
    await hidden(page,'#panel');
    await page.locator('#settings').click();
    await page.locator('#tab-initialize').click();
    const tabs=page.locator('.settings-tabs');
    for(const width of [2048,1200,880,780,650]){
      await page.setViewportSize({width,height:800});
      const layout=await tabs.evaluate(nav=>{
        // Exercise the widest state regardless of background update timing.
        nav.querySelectorAll('.tab-update-dot').forEach(dot=>{dot.hidden=false;});
        const buttons=[...nav.querySelectorAll('[data-tab]')];
        const card=document.querySelector('[data-pane="initialize"]:not([hidden])');
        return {
          count:buttons.length,rows:new Set(buttons.map(b=>b.offsetTop)).size,
          width:nav.clientWidth,overflow:nav.scrollWidth-nav.clientWidth,
          cardWidth:card.offsetWidth
        };
      });
      assert.equal(layout.count,9);
      assert.equal(layout.rows,1,'settings tabs wrap at '+width);
      assert.equal(layout.overflow,0,'settings tabs overflow at '+width);
      assert.equal(layout.cardWidth,layout.width);
      if(width>=1200)assert.ok(layout.width>1000);
    }
    await page.locator('#tab-diagnostics').click();
    await visible(page,'#runtime-view');
    assert.equal(await page.locator('#tab-diagnostics').getAttribute('aria-current'),'page');
    assert.deepEqual(errors,[]);
    report.push('single-row settings navigation from 650px to 2048px with both update indicators');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'local',restored:true,platform:'mac'});
    await hidden(page,'#panel');
    await page.locator('#product').click();
    await page.waitForFunction(()=>window.__calls.some(c=>c.cmd==='switcher'&&c.args.popup?.product));
    const productRows=await page.evaluate(()=>window.__calls.filter(c=>c.cmd==='switcher'&&c.args.popup?.product).at(-1).args.popup.rows);
    assert.deepEqual(productRows.map(row=>row.name),['CloudCLI','ChatGPT']);
    assert.match(productRows[1].address,/Chromium/);
    await page.evaluate(()=>window.__lingmiaoSwitcherAction({action:'select',index:1}));
    await page.waitForFunction(()=>window.__flags.pocOpened===true);
    assert.equal(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='select_product')),false);
    await page.locator('#settings').click();
    await page.locator('#tab-general').click();await visible(page,'#chromium-poc-open');
    await includes(page,'#chromium-memory','2.25 GiB');await includes(page,'#chromium-cpu','25.5%');
    await includes(page,'#chromium-process-count','7');await visible(page,'#chromium-resource-warning');
    await visible(page,'#chromium-toolbar-warning');
    assert.equal(await page.locator('#chromium-memory-limit').inputValue(),'2048');
    assert.equal(await page.locator('#chromium-auto-cache').isChecked(),false);
    await page.locator('#chromium-auto-cache').check();
    assert.equal(await page.evaluate(()=>JSON.parse(localStorage.getItem('lingmiao.shell.chromium-preferences.v1')).nextCacheAt>Date.now()),true);
    await page.locator('#chromium-auto-cache').uncheck();
    await page.locator('#chromium-hide-on-switch').uncheck();
    assert.equal(await page.locator('#chromium-cache-clear').isDisabled(),true);
    await hidden(page,'#chromium-webview-fallback');await hidden(page,'#chromium-poc-login');
    await page.locator('#chromium-memory-limit').selectOption('3072');await hidden(page,'#chromium-resource-warning');
    await page.locator('#chromium-resource-mode').selectOption('saving');
    await includes(page,'#chromium-mode-active','下次正常启动生效');
    await page.locator('#chromium-poc-open').click();await includes(page,'#chromium-poc-result','不会创建第二个窗口');
    assert.equal(await page.evaluate(()=>window.__flags.pocMode),'balanced');
    await page.locator('#chromium-close').click();await visible(page,'#update-confirm');
    await page.locator('#update-confirm button[value=accept]').click();
    await includes(page,'#chromium-resource-state','未运行');
    await page.locator('#chromium-cache-clear').click();await visible(page,'#update-confirm');
    await page.locator('#update-confirm button[value=accept]').click();
    await includes(page,'#chromium-poc-result','已清理 2');
    await page.locator('#chromium-advanced summary').click();await visible(page,'#chromium-poc-login');
    await page.locator('#chromium-poc-login').click();
    await includes(page,'#chromium-poc-result','登录兼容模式');
    assert.equal(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='open_chatgpt_chromium_poc'&&c.args.loginMode===true&&c.args.resourceMode==='saving')),true);
    await page.locator('#chromium-advanced summary').click();
    await page.evaluate(()=>{window.__flags.pocMissing=true;});
    await page.locator('#chromium-poc-open').click();
    await includes(page,'#chromium-poc-result','可继续使用原有 ChatGPT 系统 WebView');
    await visible(page,'#chromium-webview-fallback');
    assert.equal(await page.locator('#productName').textContent(),'CloudCLI');
    assert.equal(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='select_product'||c.cmd==='catalog_logout')),false);
    assert.equal(await page.evaluate(()=>JSON.parse(localStorage.getItem('lingmiao.shell.chromium-preferences.v1')).warningMib),3072);
    await page.screenshot({path:path.join(out,'chromium-poc-settings-fixture.png')});
    await page.locator('#chromium-webview-fallback').click();
    await includes(page,'#productName','WebView');
    assert.equal(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='select_product'&&c.args.product==='chatgpt'&&c.args.hideChromium===false)),true);
    assert.deepEqual(errors,[]);
    report.push('macOS Chromium default entry, monitored resources, next-start policy, explicit cache/quit and fallback (mocked IPC only)');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'local',restored:true,platform:'windows'},{width:780,height:720});
    await hidden(page,'#panel');await page.locator('#settings').click();await page.locator('#tab-diagnostics').click();
    await visible(page,'#workspace-devtools');await includes(page,'#devtools-shortcut','F12');
    await page.evaluate(()=>localStorage.setItem('fixture.diagnostics',JSON.stringify([
      {at:Date.now(),component:'network',operationId:'http-733',step:'response',action:'local',detail:'route=history status=503'},
      {at:Date.now(),component:'service',operationId:'http-733',step:'finish',action:'history',detail:'fault=access'}
    ])));
    await page.locator('[data-log-scope=network]').click();
    await page.waitForFunction(()=>document.querySelector('#diagnostics-content').value.includes('http-733'));
    assert.doesNotMatch(await page.locator('#diagnostics-content').inputValue(),/fault=access/);
    await page.locator('#logs-week').click();
    await page.locator('#diagnostics-export').click();
    await includes(page,'#diagnostics-feedback','lingmiao-diagnostics-network.zip');
    assert.ok(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='diagnostic_export'&&c.args.component==='network'&&c.args.range==='week')));
    await page.keyboard.press('Escape');await hidden(page,'#diagnostics-dialog');await visible(page,'#panel');
    await page.locator('#runtime-view').click();
    await page.waitForFunction(()=>document.querySelector('#diagnostics-content').value.includes('fault=access'));
    await page.locator('#diagnostics-close').click();
    await page.locator('#workspace-devtools').click();await hidden(page,'#panel');
    await page.keyboard.press('F12');
    await page.waitForFunction(()=>window.__calls.filter(c=>c.cmd==='workspace_devtools').length===2);
    assert.deepEqual(errors,[]);
    report.push('diagnostic center: scoped week ZIP, combined timeline, inspector button and F12 (mock IPC)');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'local',restored:true,platform:'windows'});
    await hidden(page,'#panel');await page.locator('#product').click();
    await page.waitForFunction(()=>window.__calls.some(c=>c.cmd==='switcher'&&c.args.popup?.product));
    const rows=await page.evaluate(()=>window.__calls.filter(c=>c.cmd==='switcher'&&c.args.popup?.product).at(-1).args.popup.rows);
    assert.deepEqual(rows.map(row=>row.name),['CloudCLI','ChatGPT']);
    assert.match(rows[1].address,/chatgpt.com/);
    await page.evaluate(()=>window.__lingmiaoSwitcherAction({action:'select',index:1}));
    await page.waitForFunction(()=>window.__calls.some(c=>c.cmd==='select_product'&&c.args.product==='chatgpt'));
    await page.locator('#settings').click();await page.locator('#tab-general').click();await hidden(page,'#chromium-settings');
    assert.equal(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='open_chatgpt_chromium_poc'||c.cmd==='chatgpt_chromium_resources')),false);
    assert.deepEqual(errors,[]);
    await page.locator('#tab-diagnostics').click();
    assert.equal(await page.locator('#workspace-devtools').isDisabled(),true);
    report.push('Windows keeps the original WebView path without Chromium configuration');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'local',rollback:true,restored:true},{width:880,height:790});
    await hidden(page,'#panel');await page.locator('#settings').click();
    await page.locator('#tab-maintenance').click();await visible(page,'#app-update-card');await hidden(page,'#workbench-update-card');
    const select=page.locator('#app-channel');
    await includes(page,'#app-release','低于当前预览版');
    assert.equal(await select.inputValue(),'stable');
    await page.locator('#app-download').click();await includes(page,'#update-warning','1.2.4-rc.1');
    await page.locator('#update-confirm button[value=cancel]').click();
    assert.equal(await page.evaluate(()=>window.__calls.some(x=>x.cmd==='desktop_update_download')),false);
    await select.selectOption('preview');await page.keyboard.press('Escape');await hidden(page,'#update-confirm');
    assert.equal(await select.inputValue(),'stable');
    await select.selectOption('preview');await page.locator('#update-accept').click();
    await includes(page,'#app-release','1.2.4-rc.10');
    await includes(page,'#app-published','2026');
    await page.locator('#app-metadata summary').click();
    await includes(page,'#app-notes','<b>仅文本</b>');
    assert.equal(await page.locator('#app-notes b').count(),0);
    await page.locator('#app-channel').scrollIntoViewIfNeeded();
    await page.screenshot({path:path.join(out,'preview-channel.png')});
    assert.equal(await page.evaluate(()=>JSON.parse(localStorage.getItem('lingmiao.shell.connections.v1')).appChannel),'preview');
    await page.reload();await hidden(page,'#panel');await page.locator('#settings').click();
    await page.locator('#tab-maintenance').click();
    await includes(page,'#app-release','1.2.4-rc.10');
    assert.equal(await select.inputValue(),'preview');
    await select.selectOption('stable');await page.locator('#update-accept').click();
    await includes(page,'#app-release','低于当前预览版');
    await page.locator('#app-download').click();await page.locator('#update-accept').click();
    await page.waitForFunction(()=>typeof window.__gates.download==='function');
    assert.deepEqual(await page.evaluate(()=>window.__calls.find(x=>x.cmd==='desktop_update_download').args.selection),
      {version:'1.2.3',channel:'stable',downgradeFrom:'1.2.4-rc.1',sha256:'a'.repeat(64)});
    assert.equal(await select.isDisabled(),true);
    await page.evaluate(()=>window.__gates.download());
    await page.locator('#tab-workbench').click();await visible(page,'#workbench-update-card');await hidden(page,'#app-update-card');
    await visible(page,'#delivery-form');await page.locator('#delivery-serial').fill('synthetic-serial');
    await page.locator('#delivery-activate').click();
    await includes(page,'#releaseInfo','低于当前安装版本');
    await page.locator('#delivery-channel').selectOption('preview');await page.locator('#update-accept').click();
    await includes(page,'#releaseInfo','1.37.12.6-rc.2');
    await includes(page,'#workbench-notes','修复工作台切换');
    await page.locator('#workbench-metadata summary').click();
    await page.locator('#delivery-channel').scrollIntoViewIfNeeded();
    await page.screenshot({path:path.join(out,'workbench-channel.png')});
    assert.equal(await select.inputValue(),'stable');
    await page.locator('#delivery-channel').selectOption('stable');await page.locator('#update-accept').click();
    await includes(page,'#releaseInfo','低于当前安装版本');
    await page.locator('#installRelease').click();await includes(page,'#update-warning','1.37.12.6-rc.1');
    await page.screenshot({path:path.join(out,'return-to-stable.png')});
    await page.locator('#update-confirm button[value=cancel]').click();
    assert.equal(await page.evaluate(()=>window.__calls.some(x=>x.cmd==='cloudcli_install')),false);
    await page.locator('#installRelease').click();await page.locator('#update-accept').click();
    await page.waitForFunction(()=>typeof window.__gates.install==='function');
    assert.deepEqual(await page.evaluate(()=>window.__calls.find(x=>x.cmd==='cloudcli_install').args.selection),
      {version:'1.37.12.1',channel:'stable',tenant:'demo',releaseId:'a'.repeat(64),downgradeFrom:'1.37.12.6-rc.1'});
    await page.evaluate(()=>window.__gates.install());
    assert.deepEqual(errors,[]);
    report.push('independent channel choices, plain release notes, persisted opt-in and two explicit return paths');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'fresh'});
    await includes(page,'#runtime-status','未检测到');
    await visible(page,'#tab-maintenance');
    assert.equal(await page.locator('[data-settings-tab="agents"]').isDisabled(),true);
    await page.locator('#tab-connections').click();await visible(page,'#new');
    await hidden(page,'#runtime-card');
    await page.locator('#tab-workbench').click();await visible(page,'#runtime-card');
    await visible(page,'#workbench-update-card');await visible(page,'#installRelease');await hidden(page,'#app-update-card');
    assert.equal(await page.locator('#installRelease').isDisabled(),true);
    assert.equal(await page.locator('#delivery-channel').isDisabled(),true);
    await page.locator('#checkRelease').click();await includes(page,'#releaseInfo','请先登录企业账号');
    assert.equal(await page.evaluate(()=>window.__calls.some(x=>x.cmd==='cloudcli_latest'||x.cmd==='cloudcli_install')),false);
    await page.screenshot({path:path.join(out,'first-launch.png'),fullPage:true});
    await page.locator('#tab-maintenance').click();await visible(page,'#app-update-card');await hidden(page,'#workbench-service-card');
    await page.locator('#app-channel').selectOption('preview');await page.locator('#update-accept').click();
    await includes(page,'#app-release','暂无预览版');await hidden(page,'#app-download');await hidden(page,'#app-metadata');
    assert.deepEqual(errors,[]);
    await page.locator('#tab-workbench').click();
    assert.equal(await page.evaluate(()=>window.__calls.some(x=>x.cmd==='install_node_runtime')),false);
    await page.evaluate(()=>{window.__flags.runtimeFailure=true;});
    await page.locator('#get-node').click();
    await includes(page,'#runtime-result','环境准备失败');
    await page.evaluate(()=>{window.__flags.runtimeFailure=false;});
    await page.locator('#get-node').click();
    await includes(page,'#runtime-result','环境已准备就绪');
    await includes(page,'#runtime-status','v22.24.0');
    await hidden(page,'#get-node');
    assert.deepEqual(errors,[]);
    report.push('fresh startup, explicit runtime preparation, failure/retry and connection tab');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'fresh',restored:true});
    await page.locator('#tab-workbench').click();
    await includes(page,'#runtime-status','未检测到');
    await visible(page,'#delivery-form');
    await page.locator('#delivery-serial').fill('synthetic-serial');
    await page.locator('#delivery-activate').click();
    await page.locator('#clear-cloudcli-cache').click({timeout:5000});
    await includes(page,'#update-warning','系统 npm 缓存');
    await page.locator('#update-accept').click();
    await includes(page,'#cloudcli-cache-result','依赖缓存已清理');
    await includes(page,'#installRelease','自动准备 Node.js');
    assert.equal(await page.locator('#installRelease').isDisabled(),false);
    await page.locator('#installRelease').click();
    await page.waitForFunction(()=>typeof window.__gates.install==='function');
    assert.equal(await page.evaluate(()=>window.__calls.some(x=>x.cmd==='install_node_runtime')),false);
    await page.evaluate(()=>window.__gates.install());
    await includes(page,'#installedVersion','1.37.12.1');
    await includes(page,'#runtime-status','v22.24.0');
    await hidden(page,'#update-confirm');
    assert.deepEqual(errors,[]);
    report.push('authorized first CloudCLI install does not require separate runtime setup');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'fresh',platform:'win',gitFail:true});
    await page.locator('#tab-initialize').click();
    await visible(page,'#environment-center');
    await includes(page,'#environment-summary','7/7');
    const gitRow=page.locator('.environment-row').filter({hasText:'Git / Git Bash'});
    assert.equal(await gitRow.locator('.environment-status').textContent(),'异常');
    await gitRow.getByRole('button',{name:'Git / Git Bash 查看日志'}).click();
    await visible(page,'#diagnostics-dialog');
    await includes(page,'#diagnostics-summary','共');
    assert.match(await page.locator('#diagnostics-content').inputValue(),/git.*error/);
    await page.locator('#diagnostics-export').click();
    await includes(page,'#diagnostics-feedback','lingmiao-diagnostics-git.zip');
    await page.locator('#diagnostics-open-downloads').click();
    await page.locator('#diagnostics-close').click();
    await gitRow.getByRole('button',{name:'Git / Git Bash 导出日志'}).click();
    await includes(page,'#environment-diagnostics-result','lingmiao-diagnostics-git.zip');
    await page.locator('#environment-export-logs').click();
    await includes(page,'#environment-diagnostics-result','lingmiao-diagnostics-all.zip');
    await page.evaluate(()=>{window.__flags.logExportFailure=true;});
    await page.locator('#environment-export-logs').click();
    await includes(page,'#environment-diagnostics-result','导出失败');
    await page.evaluate(()=>{window.__flags.logExportFailure=false;});
    await gitRow.getByRole('button',{name:'修复',exact:true}).click();
    await page.locator('#update-accept').click();
    await page.waitForFunction(()=>document.querySelectorAll('.environment-row')[2]?.querySelector('.environment-status')?.textContent==='通过');
    await page.locator('#environment-view-logs').click();
    await includes(page,'#diagnostics-summary','共');
    assert.match(await page.locator('#diagnostics-content').inputValue(),/git.*error/);
    assert.match(await page.locator('#diagnostics-content').inputValue(),/git.*ok/);
    await page.screenshot({path:path.join(out,'environment-diagnostics-fixture.png')});
    await page.locator('#diagnostics-close').click();
    await page.reload();
    await page.locator('#tab-initialize').click();
    await page.locator('#environment-view-logs').click();
    await includes(page,'#diagnostics-summary','共');
    assert.match(await page.locator('#diagnostics-content').inputValue(),/git.*error/);
    const calls=await page.evaluate(()=>window.__calls);
    assert.equal(calls.some(c=>c.cmd==='diagnostic_read'&&c.args.component===null),true);
    assert.deepEqual(errors,[]);
    report.push('P0 installation diagnostics: abnormal row, scoped export, all export, export failure, repair history and reload');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'fresh',platform:'win',liveRepair:true});
    await page.locator('#tab-initialize').click();
    await includes(page,'#environment-summary','7/7');
    await page.locator('#environment-check').click();
    await page.waitForFunction(()=>typeof window.__gates['node-repair']==='function');
    const nodeRow=page.locator('.environment-row').filter({hasText:'Node.js / npm'});
    await nodeRow.getByRole('button',{name:'Node.js / npm 查看日志'}).click();
    await includes(page,'#diagnostics-summary','自动刷新');
    await page.evaluate(()=>{
      const entries=JSON.parse(localStorage.getItem('fixture.diagnostics')||'[]');
      entries.push({at:Date.now(),operationId:'node-live',component:'node',action:'repair',step:'download-progress',detail:'bytes=1000; total=2000'});
      localStorage.setItem('fixture.diagnostics',JSON.stringify(entries));
    });
    await page.waitForFunction(()=>document.querySelector('#diagnostics-content').value.includes('bytes=1000; total=2000'));
    await includes(page,'.environment-live-log','bytes=1000; total=2000');
    await page.locator('#diagnostics-close').click();
    await page.evaluate(()=>window.__gates['node-repair']());
    await page.waitForFunction(()=>!document.querySelector('#environment-check').disabled);
    assert.deepEqual(errors,[]);
    report.push('in-flight component logs are accessible and automatically refreshed during download');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'fresh',platform:'win',gitFail:true,agentMissing:true});
    await page.locator('#tab-initialize').click();
    await includes(page,'#environment-summary','7/7');
    await page.locator('#environment-check').click();
    await page.waitForFunction(()=>!document.querySelector('#environment-check').disabled &&
      document.querySelectorAll('.environment-row')[2]?.querySelector('.environment-status')?.textContent==='通过');
    const calls=await page.evaluate(()=>window.__calls);
    assert.equal(calls.filter(x=>x.cmd==='repair_local_git').length,1);
    assert.equal(calls.filter(x=>x.cmd==='repair_node_runtime').length,1);
    assert.equal(calls.filter(x=>x.cmd==='local_agent'&&x.args.agent==='claude'&&x.args.action==='install').length,1);
    assert.equal(calls.some(x=>x.cmd==='cloudcli_install'),false,'no installation without authorization');
    assert.equal(calls.filter(x=>x.cmd==='local_agent'&&x.args.agent==='codex'&&x.args.action!=='inspect').length,0);
    await page.locator('#environment-check').click();
    await page.waitForFunction(()=>!document.querySelector('#environment-check').disabled);
    const repeated=await page.evaluate(()=>window.__calls);
    assert.equal(repeated.filter(x=>x.cmd==='repair_local_git').length,1,'healthy Git is not reinstalled');
    assert.equal(repeated.filter(x=>x.cmd==='repair_node_runtime').length,1,'healthy Node is not reinstalled');
    assert.deepEqual(errors,[]);
    report.push('explicit complete check installs missing Git, Node and agent, rechecks and skips healthy components');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'fresh',platform:'win',gitFail:true,gitRepairFail:true,agentMissing:true});
    await page.locator('#tab-initialize').click();
    await includes(page,'#environment-summary','7/7');
    await page.locator('#environment-check').click();
    await page.waitForFunction(()=>!document.querySelector('#environment-check').disabled);
    const calls=await page.evaluate(()=>window.__calls);
    assert.equal(calls.filter(x=>x.cmd==='repair_local_git').length,1);
    assert.ok(calls.some(x=>x.cmd==='local_agent'&&x.args.agent==='claude'&&x.args.action==='install'));
    await includes(page,'.environment-row:nth-child(3)','模拟 Git 下载失败');
    assert.deepEqual(errors,[]);
    report.push('failed Git installation remains visible and does not prevent other checks');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'fresh'});
    await visible(page,'#onboarding');
    await page.locator('#onboard-remote').click();
    await visible(page,'#employee-catalog');
    await hidden(page,'#runtime-card');
    await page.reload();
    await visible(page,'#employee-catalog');
    assert.equal(await page.evaluate(()=>JSON.parse(localStorage.getItem('lingmiao.shell.onboarding.v1')).mode),'remote');
    await page.locator('#tab-initialize').click();
    await visible(page,'#onboard-remote-steps');
    assert.equal(await page.evaluate(()=>window.__calls.some(x=>['cloudcli_install','install_node_runtime'].includes(x.cmd)||(x.cmd==='local_agent'&&x.args.action!=='inspect'))),false);
    await page.locator('#onboard-later').click();
    await hidden(page,'#onboarding');
    await page.reload();await hidden(page,'#onboarding');
    await page.locator('#tab-initialize').click();
    await page.locator('#onboard-reopen').click();await visible(page,'#onboarding');
    assert.deepEqual(errors,[]);
    report.push('first-run remote mode, persistence, defer and reopen without native downloads');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'fresh'});
    await page.locator('#onboard-local').click();
    await visible(page,'#onboard-local-steps');
    await includes(page,'#onboard-runtime','缺失');
    await page.locator('#onboard-codex').uncheck();
    await page.locator('#onboard-prepare').click();
    await includes(page,'#onboard-result','企业授权');
    assert.equal(await page.evaluate(()=>window.__calls.some(x=>x.cmd==='cloudcli_install')),false);
    await page.locator('#delivery-login').click();
    await page.locator('#catalog-username').fill('lisa');
    await page.locator('#catalog-discover').click();
    await includes(page,'#catalog-user-code','TEST-1234');
    await page.evaluate(()=>{window.__flags.catalogReady=true;});
    await includes(page,'#catalog-name','王小明');
    await page.locator('#tab-workbench').click();
    await visible(page,'#delivery-form');
    await page.locator('#delivery-serial').fill('synthetic-serial');
    await page.locator('#delivery-activate').click();
    await includes(page,'#onboard-auth','已获发行授权');
    await includes(page,'#installRelease','自动准备 Node.js');
    await page.locator('#tab-initialize').click();
    await page.locator('#onboard-prepare').click();
    await page.waitForFunction(()=>typeof window.__gates.install==='function');
    await page.evaluate(()=>window.__gates.install());
    await hidden(page,'#panel');
    await page.waitForFunction(()=>JSON.parse(localStorage.getItem('lingmiao.shell.onboarding.v1')).done===true);
    const calls=await page.evaluate(()=>window.__calls);
    assert.equal(calls.filter(x=>x.cmd==='cloudcli_install').length,1);
    assert.equal(calls.some(x=>x.cmd==='start_local'),true);
    assert.equal(calls.some(x=>x.cmd==='local_agent'&&x.args.agent==='codex'&&x.args.action!=='inspect'),false);
    assert.equal(calls.some(x=>x.cmd==='local_agent'&&x.args.agent==='claude'&&x.args.action==='inspect'),true);
    assert.deepEqual(errors,[]);
    report.push('first-run authorized local setup, selected tools and workspace handoff');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'remote'},{width:800,height:660});
    await hidden(page,'#panel');await includes(page,'#currentName','远程团队');
    await page.waitForFunction(()=>typeof window.__gates.check==='function');
    await page.evaluate(()=>window.__gates.check());
    await page.locator('#settings').click();await page.locator('#tab-maintenance').click();await visible(page,'#app-update-card');
    await includes(page,'#app-release','检查失败');
    await page.locator('#tab-instance-tools').click();await visible(page,'#instance-dependencies');await hidden(page,'#workbench-service-card');
    await includes(page,'#instance-scope','远程实例');
    await page.locator('[data-settings-tab="agents"]').click();
    await includes(page,'#navigation-feedback','不支持快捷导航');
    await visible(page,'#navigation-feedback');
    const call=await page.evaluate(()=>window.__calls.filter(c=>c.cmd==='workspace_settings').at(-1));
    assert.deepEqual(call.args,{url:'https://team.example.test/',tab:'agents'});
    await page.screenshot({path:path.join(out,'remote-scope.png'),fullPage:true});
    await page.evaluate(()=>{window.__flags.acceptNavigation=true;});
    for(const tab of ['harness','agents','browser']){
      if(tab!=='harness'){await page.locator('#settings').click();await page.locator('#tab-instance-tools').click();}
      await page.locator('[data-settings-tab="'+tab+'"]').click();await hidden(page,'#panel');
      assert.equal(await page.evaluate(()=>window.__calls.filter(c=>c.cmd==='workspace_settings').at(-1).args.tab),tab);
    }
    assert.equal(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='cloudcli_install')),false);
    assert.deepEqual(errors,[]);
    report.push('remembered remote opens before release check, offline feedback, scoped navigation and fallback');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'local',restored:true,platform:'mac'});
    await hidden(page,'#panel');await page.locator('#settings').click();
    await visible(page,'#delivery-form');await page.locator('#delivery-serial').fill('synthetic-serial');
    await page.locator('#delivery-activate').click();
    await includes(page,'#releaseInfo','1.37.12.1');
    await page.evaluate(()=>{window.__flags.grantError='[DELIVERY_NETWORK] 工作台发行服务连接超时';});
    await page.locator('#delivery-login').click();
    await includes(page,'#delivery-note','超时');
    assert.equal(await page.locator('#delivery-tenant').inputValue(),'demo');
    assert.equal(await page.locator('#delivery-channel').inputValue(),'stable');
    assert.equal(await page.locator('#installRelease').isDisabled(),false);
    await page.evaluate(()=>{window.__flags.installError='[DELIVERY_SERVICE] 工作台发行服务暂不可用';});
    await page.locator('#installRelease').click();
    await includes(page,'#releaseInfo','暂不可用');
    assert.equal(await page.locator('#installRelease').isDisabled(),false);
    assert.ok(!(await page.locator('#releaseInfo').textContent()).includes('[DELIVERY_'));
    await page.evaluate(()=>{window.__flags.installError='[DELIVERY_AUTH] 设备未获授权';});
    await page.locator('#installRelease').click();
    await includes(page,'#releaseInfo','未获授权');
    assert.equal(await page.locator('#installRelease').isDisabled(),true);
    const attempts=await page.evaluate(()=>window.__calls.filter(c=>c.cmd==='cloudcli_install'));
    assert.equal(attempts.length,2);assert.deepEqual(attempts[0].args,attempts[1].args);
    assert.deepEqual(errors,[]);
    report.push('temporary distribution failures retain the current selection, explicit denial disables installation');
    await context.close();
  }
  for(const changed of [false,true]){
    const {page,context,errors}=await open({mode:'local',restored:true});
    await hidden(page,'#panel');await page.locator('#settings').click();
    await visible(page,'#delivery-form');
    await page.locator('#delivery-serial').fill('synthetic-serial');
    await page.locator('#delivery-activate').click();
    await includes(page,'#releaseInfo','1.37.12.1');
    await page.locator('#installRelease').click();
    await page.waitForFunction(()=>typeof window.__gates.install==='function');
    if(!changed){await page.locator('#back').click();await hidden(page,'#panel');}
    await page.evaluate(()=>window.__gates.install());
    await includes(page,'#update-title','是否重启本地环境');
    await visible(page,'#update-confirm');
    await includes(page,'#update-warning','正在进行的任务可能中断');
    await includes(page,'#update-warning','1.37.9.1');
    assert.equal(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='control_local')),false);
    if(changed)await page.evaluate(()=>{window.__flags.changedIdentity=true;});
    await page.locator('#update-accept').click();
    if(changed){
      await includes(page,'#service-result','未执行重启');
      assert.equal(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='control_local')),false);
    }else{
      await includes(page,'#runningVersion','1.37.12.1');
      assert.deepEqual(await page.evaluate(()=>window.__calls.filter(c=>c.cmd==='control_local').map(c=>c.args)),
        [{restart:true,version:'1.37.9.1',serviceId:'managed-fixture'}]);
    }
    assert.deepEqual(errors,[]);
    report.push(changed?'changed service identity blocks restart':'background update asks before restarting the managed service');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'local',restored:true});
    await hidden(page,'#panel');await page.locator('#settings').click();
    await visible(page,'#workbench-update-card');await visible(page,'#installRelease');await hidden(page,'#app-update-card');
    assert.equal(await page.locator('#installRelease').isDisabled(),true);
    await visible(page,'#delivery-form');
    assert.equal(await page.locator('#delivery-login').textContent(),'刷新授权');
    assert.ok(await page.evaluate(()=>window.__calls.some(x=>x.cmd==='distribution_account'&&x.args.action==='me')));
    await page.locator('#delivery-serial').fill('synthetic-serial');
    await page.locator('#delivery-activate').click();
    await includes(page,'#releaseInfo','1.37.12.1');await includes(page,'#installedVersion','1.37.9.1');
    await visible(page,'#workbench-update-dot');assert.equal(await page.locator('#installRelease').isDisabled(),false);
    assert.equal(await page.locator('#delivery-serial').inputValue(),'');
    assert.equal(await page.evaluate(()=>JSON.stringify(localStorage).includes('synthetic-serial')),false);
    await visible(page,'#restart-service');
    await page.locator('#stop-service').click();await page.locator('#agent-cancel').click();
    assert.equal(await page.evaluate(()=>window.__calls.some(x=>x.cmd==='control_local')),false);
    await page.locator('#installRelease').click();
    await page.waitForFunction(()=>typeof window.__gates.install==='function');
    await visible(page,'#install-progress');
    await page.evaluate(()=>{const now=Date.now();window.__flags.dependencyFixture={
      phase:'dependencies',version:'1.37.12.22',running:true,startedAt:now-392000,dependencyStart:now-383000,
      updatedAt:now-242000,filesChangedAt:now-242000,npmOutputAt:now-242000,scannedAt:now,progressAt:now-242000,idleLimitSecs:600,totalLimitSecs:1800,
      manifestsFound:375,dependencyTotal:500,installMode:'lockedInstall',activity:[]};});
    await includes(page,'#dependency-count','375 / 500');
    await includes(page,'#dependency-warning','诊断日志');
    await includes(page,'#install-detail','整个阶段最多 30 分钟');
    assert.equal(await page.locator('#install-bar').evaluate(n=>n.value),75);
    await page.evaluate(()=>Object.assign(window.__flags.dependencyFixture,{manifestsFound:400,progressAt:Date.now(),updatedAt:Date.now(),filesChangedAt:Date.now()}));
    await includes(page,'#dependency-count','400 / 500');
    await hidden(page,'#dependency-warning');
    await page.evaluate(()=>Object.assign(window.__flags.dependencyFixture,{phase:'failed',running:false,npmExitCode:134,npmFailure:'NPM_EXIT_134'}));
    await includes(page,'#install-detail','npm 退出码 134');
    await includes(page,'#install-detail','具体原因未确认');
    await page.locator('#install-view-logs').click();
    await includes(page,'#diagnostics-title','CloudCLI');
    assert.equal(await page.locator('#logs-install').getAttribute('aria-pressed'),'true');
    await page.locator('#logs-hour').click();
    assert.equal(await page.locator('#logs-hour').getAttribute('aria-pressed'),'true');
    await page.locator('#diagnostics-close').click();
    await page.locator('#install-export-logs').click();
    await includes(page,'#install-log-result','已导出');
    assert.ok(await page.evaluate(()=>window.__calls.some(x=>x.cmd==='diagnostic_export'&&x.args.component==='cloudcli'&&x.args.range==='install')));
    await page.evaluate(()=>delete window.__flags.dependencyFixture);
    await hidden(page,'#dependency-coverage');
    await page.locator('#tab-general').click();await visible(page,'#preferences');
    await page.locator('#tab-workbench').click();await visible(page,'#install-progress');
    await page.locator('#back').click();await hidden(page,'#panel');
    await page.locator('#settings').click();await visible(page,'#install-progress');
    await page.evaluate(()=>window.__gates.install());
    await includes(page,'#installedVersion','1.37.12.1');
    await includes(page,'#activation-info','后台仍运行旧版');await visible(page,'#workbench-update-dot');
    await visible(page,'#update-confirm');
    await includes(page,'#update-accept','立即重启');
    await page.getByRole('button',{name:'稍后重启'}).click();
    await hidden(page,'#update-confirm');
    await includes(page,'#runningVersion','1.37.9.1');
    assert.equal(await page.evaluate(()=>window.__calls.some(x=>x.cmd==='control_local')),false);
    await page.locator('#tab-maintenance').click();await visible(page,'#app-update-dot');await hidden(page,'#install-progress');
    await visible(page,'#app-browser-download');await page.locator('#app-browser-download').click();
    await includes(page,'#app-download-result','已打开系统浏览器');
    assert.deepEqual(await page.evaluate(()=>window.__calls.find(x=>x.cmd==='desktop_update_open_browser').args.selection),
      {version:'1.1.0',channel:'stable',sha256:'a'.repeat(64),downgradeFrom:null});
    await page.evaluate(()=>{window.__flags.downloadPhase='connecting';window.__flags.downloadError=true;});
    await visible(page,'#app-download');await page.locator('#app-download').click();
    await page.waitForFunction(()=>window.__flags.downloading===true);
    await includes(page,'#app-download-phase','正在连接下载服务器');
    await page.evaluate(()=>{window.__flags.downloadPhase='retrying';});
    await includes(page,'#app-download-phase','自动重试一次');
    await page.evaluate(()=>window.__gates.download());
    await includes(page,'#app-download-result','下载未完成');
    assert.equal(await page.locator('#app-download').isDisabled(),false);
    assert.equal(await page.locator('#app-browser-download').isDisabled(),false);
    await page.evaluate(()=>{delete window.__flags.downloadPhase;delete window.__flags.downloadError;delete window.__gates.download;});
    await page.locator('#app-download').click();
    await page.waitForFunction(()=>typeof window.__gates.download==='function');
    await page.locator('#tab-connections').click();await visible(page,'#new');
    await page.locator('#tab-maintenance').click();await visible(page,'#app-download-progress');
    await page.evaluate(()=>window.__gates.download());
    await includes(page,'#app-download-result','安装包校验完成');
    await visible(page,'#app-downloads');
    await page.screenshot({path:path.join(out,'maintenance-ready.png'),fullPage:true});
    await page.locator('#tab-workbench').click();await visible(page,'#workbench-service-card');
    await page.screenshot({path:path.join(out,'workbench-ready.png'),fullPage:true});
    await page.locator('#restart-service').click();await page.locator('#agent-accept').click();
    await includes(page,'#runningVersion','1.37.12.1');await hidden(page,'#workbench-update-dot');
    assert.deepEqual(await page.evaluate(()=>window.__calls.find(x=>x.cmd==='control_local').args),{restart:true,version:'1.37.9.1',serviceId:'managed-fixture'});
    await page.locator('#settings').click();
    await page.locator('#stop-service').click();await page.locator('#agent-accept').click();
    await includes(page,'#start','启动本机');await hidden(page,'#stop-service');
    assert.deepEqual(await page.evaluate(()=>window.__calls.filter(x=>x.cmd==='control_local').at(-1).args),
      {restart:false,version:'1.37.12.1',serviceId:'managed-fixture'});
    assert.deepEqual(errors,[]);
    report.push('local install progress survives tabs/workspace, cancel, restart to installed version, stop and verified download UI');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'fresh'});
    for(const agent of ['claude','codex']){
      await page.locator('[data-tab="'+agent+'"]').click();
      await includes(page,'#agent-executable','/fixture/bin/'+agent);
      await hidden(page,'[data-agent="remove"]');
      if(agent==='codex'){
        await includes(page,'#agent-auth','ChatGPT 已登录');
        await includes(page,'#probe-note','gpt-6-luna');
        await hidden(page,'#agent-key');
        await page.locator('[data-codex-mode="custom"]').click();
        await visible(page,'#agent-key');
        await includes(page,'#agent-note','尚未切换');
        await includes(page,'#agent-auth','ChatGPT 已登录');
      }
      await page.locator('#agent-model').fill('custom');
      await page.locator('#agent-key').fill('synthetic-only');
      const test=page.locator('[data-agent="test"]');
      if(agent==='codex'){
        await page.evaluate(()=>{
          window.__flags.stall=true;
          const delay=window.setTimeout.bind(window);
          window.setTimeout=(fn,ms,...args)=>delay(fn,ms===32000?100:ms,...args);
        });
        await test.click();await includes(page,'#agent-result','超时');
        await page.evaluate(()=>{window.__flags.stall=false;});
      }
      await test.click();await includes(page,'#agent-result','返回 OK');
      assert.equal(await page.locator('#agent-key').inputValue(),'synthetic-only');
      await page.locator('[data-agent="save"]').click();
      await page.locator('#agent-accept').click();
      await includes(page,'#agent-result','操作完成');
      assert.equal(await page.locator('#agent-key').inputValue(),'');
      assert.equal(await page.locator('#agent-model').inputValue(),'custom');
      assert.equal(await page.evaluate(()=>JSON.stringify(localStorage).includes('synthetic-only')),false);
      if(agent==='codex'){
        await includes(page,'#agent-auth','API Key 已配置');
        await page.locator('[data-codex-mode="official"]').click();
        await hidden(page,'#agent-key');
        await page.locator('[data-agent="save"]').click();
        await page.locator('#agent-accept').click();
        await includes(page,'#agent-auth','ChatGPT 已登录');
        await page.locator('[data-codex-mode="custom"]').click();
        assert.equal(await page.locator('#agent-endpoint').inputValue(),'https://example.test/v1');
        assert.equal(await page.locator('#agent-key').inputValue(),'');
      }
    }
    report.push('Claude and Codex probes, timeout recovery and unsaved form preservation');
    await page.locator('#tab-connections').click();await visible(page,'#employee-catalog');
    await page.locator('#catalog-help').hover();await visible(page,'#catalog-tip');
    await page.keyboard.press('Escape');await hidden(page,'#catalog-tip');
    await page.locator('#catalog-help').focus();await visible(page,'#catalog-tip');
    await page.keyboard.press('Tab');await hidden(page,'#catalog-tip');
    await page.setViewportSize({width:520,height:720});
    assert.ok(await page.locator('#catalog-settings').evaluate(el=>el.scrollWidth<=el.clientWidth));
    await page.setViewportSize({width:1000,height:800});
    assert.equal(await page.locator('#catalog-issuer').inputValue(),'https://auth.agent-os.lingmiaoai.com/realms/agent-os');
    assert.equal(await page.locator('#catalog-console').inputValue(),'https://console.agent-os.lingmiaoai.com');
    await page.locator('#catalog-settings summary').click();
    await page.locator('#catalog-issuer').fill('https://iam.example.test/realms/agent-os');
    await page.locator('#catalog-console').fill('https://console.example.test');
    await hidden(page,'#catalog-directory');
    await page.locator('#catalog-discover').click();await includes(page,'#catalog-feedback','员工用户名');
    assert.equal(await page.evaluate(()=>window.__calls.some(x=>x.cmd==='catalog_start')),false);
    await page.locator('#catalog-username').fill('xiaoming');
    await page.locator('#catalog-discover').click();await includes(page,'#catalog-user-code','TEST-1234');
    await page.locator('#catalog-cancel').click();await visible(page,'#catalog-login');
    await page.evaluate(()=>{window.__flags.wrong=true;});
    await page.locator('#catalog-discover').click();await includes(page,'#catalog-feedback','不一致');
    assert.equal(await page.evaluate(()=>window.__calls.some(x=>x.cmd==='catalog_instances')),false);
    await page.evaluate(()=>{window.__flags.wrong=false;});
    await page.locator('#catalog-discover').click();await includes(page,'#catalog-user-code','TEST-1234');
    await page.locator('#tab-maintenance').click();await hidden(page,'#employee-catalog');
    await page.evaluate(()=>{window.__flags.catalogReady=true;});
    await page.locator('#tab-connections').click();await includes(page,'#catalog-instances','授权团队 A');
    await visible(page,'#new');
    await includes(page,'#catalog-name','王小明');await includes(page,'#catalog-account','xiaoming');
    await hidden(page,'#catalog-login');await hidden(page,'#catalog-challenge');
    assert.equal(await page.evaluate(()=>window.__calls.find(c=>c.cmd==='catalog_start').args.username),'xiaoming');
    await page.screenshot({path:path.join(out,'enterprise-catalog.png'),fullPage:true});
    await page.locator('#current').click();await visible(page,'#quick-switcher');
    await includes(page,'#quick-connections','企业授权实例 · xiaoming');
    await includes(page,'#quick-connections','授权团队 A');
    await page.screenshot({path:path.join(out,'enterprise-quick-switcher.png')});
    await page.locator('#quick-connections [data-quick-id="catalog:team-a"]').click();await hidden(page,'#panel');
    await hidden(page,'#quick-switcher');
    const call=await page.evaluate(()=>window.__calls.filter(c=>c.cmd==='connect').at(-1));
    assert.equal(call.args.url,'https://team-a.example.test/');
    assert.match(call.args.enterpriseVerifier,/^[0-9a-f]{64}$/);
    assert.equal(call.args.credentials,null);
    const saved=await page.evaluate(()=>localStorage.getItem('lingmiao.shell.connections.v1'));
    assert.ok(!saved.includes(call.args.enterpriseVerifier));
    assert.equal(call.args.catalogInstance,true);
    assert.equal(call.args.catalogInstanceId,'team-a');
    assert.equal(call.args.localAuth,null);
    assert.deepEqual(Object.keys(call.args).sort(),['catalogInstance','catalogInstanceId','credentials','enterpriseVerifier','localAuth','reload','url']);
    assert.equal(call.args.reload,false);
    await page.locator('#current').click();
    const selectedPopup=await nativePopup(page);
    assert.equal(selectedPopup.rows.find(row=>row.name==='授权团队 A').selected,true);
    assert.equal(selectedPopup.rows.find(row=>row.name==='授权团队 A').group,'企业授权实例 · xiaoming');
    await hidden(page,'#quick-switcher');
    await page.locator('#current').click();await hidden(page,'#quick-switcher');
    assert.equal(await page.evaluate(()=>/team-a|xiaoming|王小明|TEST-1234/.test(JSON.stringify(localStorage))),false);
    await page.locator('#settings').click();await page.locator('#tab-connections').click();
    await includes(page,'#catalog-ai','无需在本机填写 API Key');
    await page.evaluate(()=>{window.__flags.empty=true;window.__flags.workspaceClosed=true;});
    await page.locator('#catalog-refresh').click();await includes(page,'#catalog-feedback','已关闭该工作区');
    await hidden(page,'#back');await hidden(page,'#catalog-ai');await visible(page,'#catalog-identity');
    await page.locator('#catalog-logout').click();await visible(page,'#catalog-login');
    await hidden(page,'#catalog-directory');await hidden(page,'#back');
    await includes(page,'#connections','还没有保存的连接');
    assert.equal(await page.locator('#catalog-instances').textContent(),'');
    await page.locator('#current').click();await visible(page,'#quick-switcher');
    assert.equal(await page.locator('#quick-connections [data-quick-id^="catalog:"]').count(),0);
    await page.locator('#current').click();await hidden(page,'#quick-switcher');
    assert.equal(await page.locator('#catalog-name').textContent(),'');
    assert.deepEqual(errors,[]);
    report.push('employee catalog keeps connection tab, manual connection and enterprise handoff intact');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'local',restored:true,offline:true});
    await hidden(page,'#panel');await page.locator('#settings').click();await page.locator('#tab-connections').click();
    await visible(page,'#catalog-recovery');await hidden(page,'#catalog-directory');
    await page.evaluate(()=>{window.__flags.online=true;window.__flags.forbidden=true;});
    await page.locator('#catalog-retry').click();await includes(page,'#catalog-name','李莎');
    await includes(page,'#catalog-result','缺少应用权限');
    await page.evaluate(()=>{window.__flags.forbidden=false;window.__flags.empty=true;});
    await page.locator('#catalog-refresh').click();await includes(page,'#catalog-result','尚未分配');
    await page.evaluate(()=>{window.__flags.empty=false;});
    await page.locator('#catalog-refresh').click();await includes(page,'#catalog-instances','授权团队 A');
    await page.evaluate(()=>{window.__flags.hold=true;});
    await page.locator('#catalog-refresh').click();await page.waitForFunction(()=>!!window.__gates.listing);
    await page.locator('#catalog-switch').click();await visible(page,'#catalog-login');
    await page.evaluate(()=>window.__gates.listing());await hidden(page,'#catalog-directory');
    assert.equal(await page.locator('#catalog-instances').textContent(),'');
    assert.equal(await page.locator('#catalog-username').inputValue(),'');
    assert.equal(await page.locator('#catalog-account').textContent(),'');
    await includes(page,'#currentName','本地 CloudCLI');await visible(page,'#back');
    await page.setViewportSize({width:520,height:720});
    await page.screenshot({path:path.join(out,'employee-login-narrow.png'),fullPage:true});
    assert.ok(await page.locator('#employee-catalog').evaluate(el=>el.scrollWidth<=el.clientWidth));
    await page.setViewportSize({width:1000,height:760});
    await page.screenshot({path:path.join(out,'employee-login.png'),fullPage:true});
    await page.evaluate(()=>{window.__flags.hold=false;window.__flags.catalogReady=true;});
    await page.locator('#catalog-username').fill('xiaoming');await page.locator('#catalog-discover').click();
    await includes(page,'#catalog-account','xiaoming');await includes(page,'#catalog-instances','授权团队 A');
    await page.locator('#catalog-logout').click();await visible(page,'#catalog-login');
    await includes(page,'#currentName','本地 CloudCLI');await visible(page,'#back');
    assert.equal(await page.evaluate(()=>window.__calls.filter(c=>c.cmd==='connect').length),1);
    assert.deepEqual(errors,[]);
    report.push('employee restore, permission vs empty, stale responses, switch, logout and local isolation');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'local',restored:true});
    await hidden(page,'#panel');await page.locator('#settings').click();await page.locator('#tab-connections').click();
    await includes(page,'#catalog-instances','授权团队 A');
    await page.locator('#catalog-diagnostics summary').click();
    await includes(page,'#catalog-diag-state','会话正常');
    await includes(page,'#catalog-diag-storage','本机加密文件（enterprise/employee.v1）');
    await page.evaluate(()=>{window.__flags.iamOffline=true;window.dispatchEvent(new Event('online'));});
    await includes(page,'#catalog-feedback','待恢复');
    await visible(page,'#catalog-identity');
    assert.equal(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='catalog_logout'||c.cmd==='catalog_expire')),false);
    await page.evaluate(()=>{window.__flags.iamOffline=false;window.__flags.iamState='reauth';window.dispatchEvent(new Event('online'));});
    await visible(page,'#catalog-login');
    await includes(page,'#catalog-feedback','续期结果无法确认');
    await includes(page,'#currentName','本地 CloudCLI');
    assert.equal(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='catalog_expire')),true);
    assert.equal(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='catalog_logout')),false);
    assert.deepEqual(errors,[]);
    report.push('native session diagnostics, transient retry, uncertain rotation and local-only expiry');
    await context.close();
  }
  {
    const {page,context,errors}=await open({mode:'local',restored:true},{width:800,height:600});
    await hidden(page,'#panel');await includes(page,'#catalog-instances','授权团队 A');
    await page.evaluate(()=>{window.__flags.iamOffline=true;window.dispatchEvent(new Event('online'));});
    await page.waitForFunction(()=>window.__calls.some(c=>c.cmd==='catalog_keepalive'));
    assert.equal(await page.evaluate(()=>window.__calls.some(c=>c.cmd==='catalog_logout')),false);
    await page.evaluate(()=>{window.__flags.iamOffline=false;});
    const enterprise=page.locator('#quick-connections [data-quick-id="catalog:team-a"]');
    await page.locator('#current').click();
    const popup=await nativePopup(page);
    assert.equal(popup.rows.find(row=>row.name==='授权团队 A').group,'企业授权实例 · lisa');
    assert.equal(popup.rows.find(row=>row.name==='本地 CloudCLI').selected,true);
    assert.ok(popup.rows.every(row=>Object.keys(row).sort().join(',')==='address,group,name,selected'));
    await hidden(page,'#quick-switcher');
    const overlay=await context.newPage();
    await overlay.addInitScript(popup=>{
      window.__lingmiaoSwitcher={revision:7,popup};
      window.__calls=[];
      window.__TAURI__={core:{invoke:async(cmd,args)=>{window.__calls.push({cmd,args});}}};
    },popup);
    await overlay.goto(base+'/switcher.html');
    await visible(overlay,'.switcher-popover');
    assert.equal(await overlay.locator('html').evaluate(el=>getComputedStyle(el).backgroundColor),'rgba(0, 0, 0, 0)');
    await includes(overlay,'#rows','企业授权实例 · lisa');
    await overlay.screenshot({path:path.join(out,'floating-instance-switcher.png')});
    await overlay.keyboard.press('ArrowDown');
    await overlay.keyboard.press('Escape');
    assert.deepEqual(await overlay.evaluate(()=>window.__calls),[{cmd:'switcher_action',args:{revision:7,action:'dismiss',index:null}}]);
    await overlay.reload();await overlay.getByRole('button',{name:/授权团队 A/}).click();
    const selected=await overlay.evaluate(()=>window.__calls[0].args);
    assert.equal(selected.action,'select');
    assert.equal(popup.rows[selected.index].name,'授权团队 A');
    await overlay.reload();await overlay.mouse.click(5,500);
    assert.equal(await overlay.evaluate(()=>window.__calls[0].args.action),'dismiss');
    await overlay.close();
    await chooseNative(page,'授权团队 A');await includes(page,'#currentName','授权团队 A');
    await page.waitForFunction(()=>window.__calls.some(c=>c.cmd==='catalog_maintain'));
    await page.evaluate(()=>{window.__flags.nativeState='restored';window.dispatchEvent(new Event('online'));});
    await includes(page,'#status','正在恢复企业会话');
    await page.evaluate(()=>{window.__flags.nativeState='ready';window.dispatchEvent(new Event('online'));});
    await includes(page,'#status','服务可达');
    await page.locator('#current').click();await chooseNative(page,'本地 CloudCLI');
    await includes(page,'#currentName','本地 CloudCLI');
    await page.locator('#current').click();await chooseNative(page,'授权团队 A');await includes(page,'#currentName','授权团队 A');
    const calls=await page.evaluate(()=>window.__calls.filter(c=>c.cmd==='connect'&&c.args.catalogInstance));
    assert.equal(calls.length,2);assert.ok(calls.every(c=>c.args.reload===false&&c.args.enterpriseVerifier));
    await page.locator('#settings').click();await page.locator('#tab-connections').click();
    await page.evaluate(()=>{window.__flags.empty=true;});
    await page.locator('#catalog-refresh').click();await includes(page,'#catalog-result','尚未分配');
    await page.locator('#current').click();await visible(page,'#quick-switcher');
    assert.equal(await enterprise.count(),0);
    await includes(page,'#quick-connections','尚未分配');
    await page.locator('#current').click();await hidden(page,'#quick-switcher');
    await page.locator('#catalog-logout').click();await visible(page,'#catalog-login');
    assert.deepEqual(errors,[]);
    report.push('enterprise quick switch after account restore, local and remote round-trip, revocation refresh and logout');
    await context.close();
  }
  await writeFile(path.join(out,'report.json'),JSON.stringify({status:'pass',scope:'Actual Chromium, mocked native IPC; not macOS/Windows native validation',scenarios:report},null,2));
  console.log(JSON.stringify(report));
}finally{if(browser)await browser.close();await new Promise(resolve=>server.close(resolve));}

