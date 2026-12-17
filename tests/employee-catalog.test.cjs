const test=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const read=p=>fs.readFileSync(path.resolve(__dirname,'..',p),'utf8');
test('catalog keeps credentials in native code and validates chosen enterprise instance',()=>{
  const rust=read('apps/desktop/src-tauri/src/catalog.rs')+read('apps/desktop/src-tauri/src/catalog/account.rs');
  const main=read('apps/desktop/src-tauri/src/main.rs');
  const ui=read('apps/desktop/ui/main.js');
  const html=read('apps/desktop/ui/index.html');
  assert.match(rust,/agent-os-lingmiao-catalog/);
  assert.match(rust,/Policy::none/);
  assert.match(rust,/bearer_auth\(value\)/);
  assert.match(rust,/verification_uri/);
  assert.match(main,/async fn catalog_start/);
  assert.match(main,/async fn catalog_poll/);
  assert.match(main,/async fn catalog_cancel/);
  for(const method of ['catalog_restore','catalog_instances','catalog_logout']){
    assert.ok(ui.includes(method)&&main.includes('async fn '+method));
  }
  assert.match(rust,/X-Lingmiao-View/);
  const store=read('apps/desktop/src-tauri/src/catalog/account/store.rs');
  assert.doesNotMatch(rust,/keyring::Entry|set_secret\(/);
  assert.match(store,/keyring::Entry::new\(SERVICE, ACCOUNT\)/);
  assert.doesNotMatch(store,/set_secret\(|set_password\(/);
  assert.match(main,/catalog::Session::new\(&app.path\(\).app_local_data_dir\(\)\?\)/);
  assert.doesNotMatch(ui,/com\.lingmiaoai\.cloudcli\.shell\.employee|catalog-v1/);
  assert.match(main,/builder.incognito\(true\)/);
  assert.match(html,/id="catalog-username"/);
  assert.doesNotMatch(html,/登录并发现实例/);
  assert.match(ui,/catalog_start/);
  assert.match(ui,/catalog_poll/);
  assert.match(ui,/catalog_cancel/);
  assert.match(ui,/result\.enterpriseSso/);
  assert.doesNotMatch(ui,/device_code|access_token|refresh_token/);
  assert.match(html,/id="catalog-instances"/);
  assert.match(html,/id="catalog-code"/);
  assert.match(read('apps/desktop/src-tauri/tauri.conf.json'),/connect-src ipc: http:\/\/ipc\.localhost/);
});

test('quick switch reuses the employee directory without persisting enterprise rows or bypassing native authorization',()=>{
  const ui=read('apps/desktop/ui/main.js'),main=read('apps/desktop/src-tauri/src/main.rs');
  assert.match(ui,/for\(const item of catalogRows\)/);
  assert.match(ui,/catalogRows=\[\];lastListing=0/);
  assert.match(ui,/connectCatalog\(item,epoch\)/);
  assert.match(ui,/if\(!active\.catalog\)\{state\.last=active\.id;save\(\);\}/);
  const authorize=main.indexOf('state.catalog.lock().await.instances().await?');
  const reuse=main.indexOf('workspace.label.starts_with("workspace-catalog-") == from_catalog');
  assert.ok(authorize>=0&&reuse>authorize);
  assert.match(main,/builder.incognito\(true\)/);
});


test('native renewal sends only a scoped instance ticket and honors explicit instance logout',()=>{
  const rust=read('apps/desktop/src-tauri/src/catalog/account.rs');
  const conn=read('apps/desktop/src-tauri/src/connection.rs');
  const main=read('apps/desktop/src-tauri/src/main.rs');
  const ui=read('apps/desktop/ui/main.js');
  assert.match(rust,/instance-session/);
  assert.match(rust,/scoped_ticket\(&t\.access_token/);
  assert.match(conn,/desktop\/native/);
  assert.match(conn,/__Host-agent_os_cloudcli_native/);
  assert.match(main,/let Some\(marker\)=marker else \{return Ok\("signedOut"\)\}/);
  assert.match(main,/native_handoff\(&target,verifier,&ticket,resume_marker\.as_deref\(\)\)/);
  assert.match(main,/native_logout\(&view,&workspace\.url\)/);
  assert.match(ui,/invoke\('catalog_maintain',\{url:current\.url\}\)/);
  assert.match(rust,/async fn keepalive/);
  assert.match(main,/account\.keepalive\(\)\.await/);
  assert.match(ui,/setInterval\(keepCatalogAlive,60000\)/);
  assert.match(ui,/if\(result==='expired'\)await leaveCatalog\(false,true\)/);
});

test('startup retries a failed restore once online, never after an explicit sign-out',async()=>{
  const vm=require('node:vm');
  const ui=read('apps/desktop/ui/main.js');
  const code=ui.slice(ui.indexOf('let retryRestore='),ui.indexOf("$('catalog-refresh').onclick"));
  const calls=[];
  let offline=true;
  const ctx=vm.createContext({
    catalogEpoch:0,catalogPhase:'idle',employee:null,catalogKeepaliveBusy:false,
    busy:false,listing:false,active:null,deliveryStatus:'idle',
    catalogControls(){},catalogFeedback(){},clearRows(){},clearDelivery(){},render(){},$:()=>({}),
    showAccount(data){ctx.employee=data.employee;ctx.catalogPhase='idle';},
    async invoke(cmd){
      calls.push(cmd);
      if(cmd==='catalog_restore'){
        if(offline)throw Error('offline');
        return {employee:{username:'fixture'}};
      }
      return 'ready';
    },
  });
  vm.runInContext(code,ctx);
  await ctx.restoreCatalog();
  assert.equal(ctx.catalogPhase,'recovery');
  offline=false;
  await Promise.all([ctx.keepCatalogAlive(),ctx.keepCatalogAlive()]);
  assert.equal(ctx.employee.username,'fixture');
  await ctx.leaveCatalog(false);
  await ctx.keepCatalogAlive();
  assert.equal(ctx.employee,null);
  assert.deepEqual(calls,['catalog_restore','catalog_restore','catalog_logout']);
  offline=true;
  await ctx.restoreCatalog();
  await ctx.leaveCatalog(false);
  offline=false;
  await ctx.keepCatalogAlive();
  assert.equal(ctx.employee,null);
  assert.equal(calls.at(-1),'catalog_logout');
});

test('unverified desktop login and confirmed lack of download permission have distinct messages',()=>{
  const ui=read('apps/desktop/ui/main.js');
  const gate=require('node:vm').runInNewContext('('+ui.slice(ui.indexOf('function workbenchGateMessage'),ui.indexOf('function resetCandidate'))+')',
    {employee:null,catalogPhase:'recovery'});
  assert.match(gate(null,''),/尚未核验/);
  const checked=require('node:vm').runInNewContext('('+ui.slice(ui.indexOf('function workbenchGateMessage'),ui.indexOf('function resetCandidate'))+')',
    {employee:{},catalogPhase:'idle',deliveryStatus:'ready'});
  assert.match(checked(null,''),/没有工作台下载权限/);
});


test('uncertain rotation is distinct from explicit logout and startup terminal state is not retried',async()=>{
  const vm=require('node:vm');
  const ui=read('apps/desktop/ui/main.js');
  const code=ui.slice(ui.indexOf('let retryRestore='),ui.indexOf("$('catalog-refresh').onclick"));
  const calls=[],feedback=[];
  const ctx=vm.createContext({
    catalogEpoch:0,catalogPhase:'idle',employee:{username:'fixture'},catalogKeepaliveBusy:false,
    busy:false,listing:false,active:null,deliveryStatus:'ready',
    catalogControls(){},catalogFeedback(s){feedback.push(s);},clearRows(){},clearDelivery(){},render(){},$:()=>({}),
    async invoke(cmd){
      calls.push(cmd);
      if(cmd==='catalog_keepalive')return 'reauth';
      if(cmd==='catalog_restore')throw Error('企业续期结果无法确认，为保护账号安全，请重新验证企业账号。');
    }
  });
  vm.runInContext(code,ctx);
  await ctx.keepCatalogAlive();
  assert.equal(ctx.employee,null);
  assert.ok(feedback.at(-1).includes('续期结果无法确认'));
  assert.deepEqual(calls,['catalog_keepalive','catalog_expire']);
  await ctx.restoreCatalog();
  assert.equal(ctx.catalogPhase,'idle');
  await ctx.keepCatalogAlive();
  assert.deepEqual(calls,['catalog_keepalive','catalog_expire','catalog_restore']);
});

test('process lease precedes native auth and rotating credentials are journaled before dispatch',()=>{
  const main=read('apps/desktop/src-tauri/src/main.rs');
  const rust=read('apps/desktop/src-tauri/src/catalog/account.rs');
  const lock=read('apps/desktop/src-tauri/src/single_instance.rs');
  const setup=main.slice(main.indexOf('fn main() {'));
  assert.ok(setup.indexOf('InstanceGuard::acquire')<setup.indexOf('account.keepalive().await'));
  assert.match(lock,/try_lock\(\)/);
  assert.match(lock,/TryLockError::WouldBlock/);
  const renew=rust.slice(rust.indexOf('async fn renew('),rust.indexOf('async fn revoke('));
  const journal=renew.indexOf('self.persist(true)?');
  const commit=renew.lastIndexOf('self.persist(false)?');
  assert.ok(journal>=0&&journal<renew.indexOf('.send().await'));
  assert.ok(renew.indexOf('self.refresh = rotated')>=0&&renew.indexOf('self.refresh = rotated')<commit);
  assert.ok(commit<renew.lastIndexOf('self.verify().await?'));
  assert.match(renew,/Err\(_\) => return Err\(RECOVERY_REQUIRED.into\(\)\)/);
  const expire=main.slice(main.indexOf('async fn catalog_expire'),main.indexOf('async fn catalog_logout'));
  assert.match(expire,/discard_terminal/);
  assert.doesNotMatch(expire,/session\.logout/);
});

for(const storageError of ['无法迁移旧版企业登录凭据。','无法读取或保存本机企业凭据文件。']){
test('manual retry without repeated prompts or automatic logout — '+storageError,async()=>{
  const vm=require('node:vm');
  const ui=read('apps/desktop/ui/main.js');
  const code=ui.slice(ui.indexOf('let retryRestore='),ui.indexOf("$('catalog-refresh').onclick"));
  let calls=0;
  const ctx=vm.createContext({
    employee:null,catalogPhase:'idle',catalogEpoch:0,busy:false,listing:false,
    catalogControls(){},catalogFeedback(){},
    async invoke(){
      if(++calls===1)throw Error(storageError);
      return null;
    },
  });
  vm.runInContext(code,ctx);
  await ctx.restoreCatalog();
  for(let i=0;i<4;i++)await ctx.keepCatalogAlive();
  assert.equal(calls,1);
  assert.equal(ctx.catalogPhase,'recovery');
  await ctx.restoreCatalog();
  assert.equal(calls,2);
  assert.equal(ctx.catalogPhase,'idle');
});
}

test('employee diagnostics distinguish unreadable, interrupted and migrated records',async()=>{
  const ui=read('apps/desktop/ui/main.js');
  const code=ui.slice(ui.indexOf('async function refreshCatalogDiagnostics()'),ui.indexOf("$('catalog-diagnostics').addEventListener"));
  const fields={};let response;
  const context=require('node:vm').createContext({$:id=>fields[id]??={},invoke:async()=>response});
  require('node:vm').runInContext(code,context);
  for(const [state,remembered,expected] of [
    ['migration',false,'等待迁移'],['locked',false,'无法读写'],['missing',false,'没有可用记录'],
    ['reauth',true,'旧凭据已停用'],['ready',true,'本机加密文件'],
  ]){
    response={state,remembered,legacyCleanup:state==='ready'};
    await context.refreshCatalogDiagnostics();
    const label=fields['catalog-diag-storage'].textContent;
    assert.ok(label.includes(expected),label);
    assert.equal(label.includes('旧版系统凭据可能仍在'),state==='ready');
    assert.doesNotMatch(label,/未保存/);
  }
});
