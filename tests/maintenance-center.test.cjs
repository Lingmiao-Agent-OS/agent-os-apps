const test=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');
const policy=require('../apps/desktop/ui/maintenance-policy.js');
const read=p=>fs.readFileSync(path.resolve(__dirname,'..',p),'utf8');
test('numeric versions and external installs never trigger a downgrade',()=>{
  assert.equal(policy.newer('1.37.12.10','1.37.12.2'),true);
  assert.equal(policy.newer('bad','1.2.3'),false);
  assert.equal(policy.localCandidate({installedVersion:'1.37.12.2'},'1.37.12.10'),'1.37.12.10');
  assert.equal(policy.localCandidate({externalDetected:true,externalVersion:'2.0.0'},'1.9.9'),null);
  assert.equal(policy.localCandidate({running:{health:{version:'2.0.0'}}},'1.9.9'),null);
  assert.equal(policy.localCandidate({},'1.2.3'),'1.2.3');
  assert.equal(policy.pendingActivation({installedVersion:'2.0.0',running:{health:{version:'1.0.0'}}}),true);
});
test('scope and native settings intent are restricted to the selected instance',()=>{
  assert.equal(policy.workspaceScope({url:'http://127.0.0.1:3001/'}),'local');
  assert.equal(policy.workspaceScope({url:'https://cloud.example.com/'}),'remote');
  assert.equal(policy.workspaceScope(null),'none');
  const src=read('apps/desktop/src-tauri/src/workspace_settings.js');
  let events=[];
  class CustomEvent {constructor(name,opts){this.type=name;Object.assign(this,opts);}}
  const context={location:{origin:'https://cloud.example.com',pathname:'/cloud/'},CustomEvent,
    window:{dispatchEvent:event=>{events.push(event);return false;}}};
  const open=(tab,origin='https://cloud.example.com',p='/cloud/')=>vm.runInNewContext('('+src+')('+JSON.stringify({origin,path:p,tab})+')',context);
  assert.equal(open('harness'),true);assert.equal(events.length,1);assert.equal(events[0].detail.tab,'harness');
  assert.equal(open('agents','https://other.example.com'),false);
  assert.equal(open('browser',undefined,'/other/'),false);
  assert.equal(open('exec'),false);assert.equal(events.length,1);
  assert.equal(open('zentao'),true);
  assert.equal(events.at(-1).type,'lingmiao:open-zentao');
  assert.deepEqual(Object.keys(events.at(-1).detail),['tab']);
  assert.equal(open('zentao','https://other.example.com'),false);
  context.window.dispatchEvent=()=>true;assert.equal(open('agents'),false,'older server does not acknowledge navigation');
});
test('maintenance UI exposes persistent tabs and manual update paths without expanding remote IPC',()=>{
  const html=read('apps/desktop/ui/index.html'),js=read('apps/desktop/ui/main.js'),rust=read('apps/desktop/src-tauri/src/main.rs');
  for(const id of ['tab-general','tab-maintenance','tab-workbench','tab-instance-tools','tab-connections','app-check','app-download','app-browser-download','check-all','auto-check','runtime-card','instance-dependencies','workbench-service-card','workbench-update-card','workbench-authorization-card','workbench-update-dot','app-update-dot'])
    assert.match(html,new RegExp('id="'+id+'"'));
  for(const [id,pane] of [['app-update-card','maintenance'],['workbench-service-card','workbench'],['workbench-update-card','workbench'],['workbench-authorization-card','workbench'],['runtime-card','workbench']])
    assert.match(html,new RegExp('id="'+id+'" data-pane="'+pane+'"'));
  assert.match(html,/data-pane="instance-tools" id="instance-dependencies"/);
  assert.match(html,/id="installRelease" class="primary" disabled/);
  assert.doesNotMatch(js,/\$\('installRelease'\)\.hidden/);
  assert.match(js,/if\(!row\?\.device \|\| row\.status!=='active' \|\| !channel\)/);
  assert.match(js,/void checkAllUpdates\(/);
  assert.match(js,/workspace_settings/);
  assert.match(rust,/async fn desktop_update_download/);
  assert.match(rust,/async fn desktop_update_open_browser/);
  assert.match(js,/desktop_update_open_browser/);
  assert.match(rust,/trusted\(&webview\)\?/);
  const cap=JSON.parse(read('apps/desktop/src-tauri/capabilities/shell.json'));
  assert.deepEqual(cap.webviews,['shell']);
});

test('four-part preview sorting is stable across channel changes',()=>{
  const order=['1.37.12.5','1.37.12.6-beta.1','1.37.12.6-rc.1','1.37.12.6-rc.10','1.37.12.6'];
  for(let i=1;i<order.length;i++){
    assert.ok(policy.newer(order[i],order[i-1]));
    assert.equal(policy.localCandidate({installedVersion:order[i]},order[i-1]),null);
  }
  for(const v of ['1.2.3-rc.1','1.2.3.4-alpha.1','1.2.3.4-rc.0'])assert.equal(policy.localCandidate({},v),null);
});

test('workbench return requires a managed preview and a lower stable target',()=>{
  const installedVersion='1.37.12.6-rc.2', stable='1.37.12.5';
  assert.deepEqual(policy.workbenchAction({installedVersion},stable,'stable'),{version:stable,downgradeFrom:installedVersion});
  assert.equal(policy.workbenchAction({installedVersion},stable,'preview'),null);
  assert.equal(policy.workbenchAction({installedVersion:'1.37.12.6'},stable,'stable'),null);
  assert.equal(policy.workbenchAction({externalDetected:true,externalVersion:installedVersion},stable,'stable'),null);
  assert.equal(policy.workbenchAction({installedVersion},'1.37.12.7-rc.1','stable'),null);
  assert.deepEqual(policy.workbenchAction({installedVersion},'1.37.12.6','stable'),{version:'1.37.12.6',downgradeFrom:null});
});

test('workbench delivery uses the employee session, never a second interactive login',()=>{
  const shell=read('apps/desktop/ui/main.js');
  assert.ok(shell.includes("invoke('distribution_account',{action:'me'})"));
  assert.ok(!shell.includes("invoke('distribution_account',{action:'start'})"));
  assert.ok(!shell.includes("invoke('distribution_account',{action:'poll'})"));
});

test('explicit check repairs failed or missing dependencies and verifies again without repeating healthy installs',async()=>{
  const src=read('apps/desktop/ui/main.js');
  const block=src.slice(src.indexOf('async function checkEnvironment(ids='),src.indexOf('async function repairEnvironment(ids,'));
  const ids=['auth','node','git','cloudcli','claude','codex','harness'];
  const state=new Map(), actual=new Map(ids.map(id=>[id,'ok']));
  actual.set('auth','manual');actual.set('node','missing');actual.set('git','error');
  actual.set('cloudcli','missing');actual.set('claude','missing');actual.set('harness','manual');
  const calls=[];
  let failGit=false;
  const ctx={
    environmentItems:ids.map(id=>[id,id]),environmentState:state,environmentBusy:false,environmentStarted:false,
    busy:false,preparing:false,installRequested:false,installSnapshot:null,renderEnvironment(){},renderOnboarding(){},
    async probeEnvironment(id){calls.push('probe:'+id);state.set(id,{status:actual.get(id)});},
    setEnvironment(id,status,detail){state.set(id,{status,detail});},
    async recordEnvironment(id,action,status){calls.push(action+':'+id+':'+status);},
    deliveryRow:()=>null,
    async invoke(cmd,args){
      calls.push(cmd);
      if(cmd==='repair_local_git'){if(failGit)throw Error('network unavailable');actual.set('git','ok');}
      if(cmd==='repair_node_runtime')actual.set('node','ok');
      if(cmd==='local_agent')actual.set(args.agent,'ok');
    }
  };
  const run=vm.runInNewContext(block+';checkEnvironment',ctx);
  await run(undefined,false);
  assert.equal(state.get('git').status,'error');
  assert.equal(calls.includes('repair_local_git'),false);
  await run(undefined,true);
  assert.equal(state.get('git').status,'ok');assert.equal(state.get('node').status,'ok');
  assert.equal(state.get('claude').status,'ok');assert.equal(state.get('cloudcli').status,'missing');
  assert.equal(calls.filter(x=>x==='repair_local_git').length,1);
  await run(undefined,true);
  assert.equal(calls.filter(x=>x==='repair_local_git').length,1);
  actual.set('git','error');actual.set('claude','missing');failGit=true;
  const begin=calls.length;
  await run(undefined,true);
  assert.equal(state.get('git').status,'error');assert.match(state.get('git').detail,/network unavailable/);
  assert.equal(state.get('claude').status,'ok');
  assert.ok(calls.slice(begin).includes('probe:harness'));
  assert.equal(ctx.environmentBusy,false);
});
