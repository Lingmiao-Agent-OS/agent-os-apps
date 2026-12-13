const test=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');
const source=fs.readFileSync(path.join(__dirname,'../apps/desktop/src-tauri/src/enterprise_handoff.js'),'utf8');
const origin='https://cloudcli.example.test';
const verifier='a'.repeat(64);
const fingerprint='ABCDEF012345';
function fixture(pathname,actualOrigin=origin,extras={},onRedeem=()=>{}){
  let callback,requests=[],writes=[],navigations=[];
  const code={},status={};
  const window={};window.top=window;
  const location={origin:actualOrigin,pathname,...extras,replace:p=>navigations.push(p)};
  const context={window,location,AbortController,Date,JSON,Promise,setTimeout,clearTimeout,
    document:{readyState:'loading',addEventListener:(type,fn)=>{assert.equal(type,'DOMContentLoaded');callback=fn;},
      getElementById:id=>id==='desktop-code'?code:status},
    localStorage:{removeItem:key=>writes.push(['remove',key]),setItem:(...args)=>writes.push(['set',...args])},
    fetch:async(url,options)=>{requests.push({url,options});onRedeem(location);return {status:200,json:async()=>({ready:true})};}};
  vm.runInNewContext('('+source+')('+JSON.stringify({origin,verifier,fingerprint})+');',context);
  return {start:()=>callback?.(),hasStart:()=>!!callback,requests,writes,navigations,code,status};
}
test('enterprise verifier never runs on another origin or a different path',()=>{
  for(const [p,o] of [['/','https://cloudcli.example.test'],['/api/auth/oidc/desktop/wait','https://evil.example.test'],['/api/auth/oidc/desktop/wait/','https://cloudcli.example.test']]){
    const f=fixture(p,o);
    assert.equal(f.hasStart(),false);
    assert.equal(f.requests.length,0);
  }
});
test('desktop claims via same-origin POST and uses cookie only, never stores the verifier',async()=>{
  const f=fixture('/api/auth/oidc/desktop/wait');
  assert.ok(f.hasStart());
  f.start();
  for(let i=0;i<10&&f.navigations.length===0;i++)await new Promise(resolve=>setImmediate(resolve));
  assert.equal(f.code.textContent,fingerprint);
  assert.equal(f.requests.length,1);
  const {url,options}=f.requests[0];
  assert.equal(url,'/api/auth/oidc/desktop/redeem');
  assert.equal(options.method,'POST');
  assert.equal(options.credentials,'same-origin');
  assert.equal(options.redirect,'error');
  assert.equal(options.headers['X-Agent-OS-CSRF'],'1');
  assert.deepEqual(JSON.parse(options.body),{verifier});
  assert.deepEqual(f.writes,[['remove','auth-token']]);
  assert.deepEqual(f.navigations,['/']);
});

test('enterprise verifier is never sent from a decorated wait page',()=>{
  for(const extras of [{search:'?project=a'},{hash:'#redirect'}]){
    const f=fixture('/api/auth/oidc/desktop/wait',origin,extras);
    assert.equal(f.hasStart(),false);
    assert.equal(f.requests.length,0);
  }
});
test('a route change in flight prevents storage changes and workspace navigation',async()=>{
  const f=fixture('/api/auth/oidc/desktop/wait',origin,{},location=>{location.hash='#another';});
  f.start();
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(f.requests.length,1);
  assert.deepEqual(f.writes,[]);
  assert.deepEqual(f.navigations,[]);
});
