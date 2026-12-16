const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const read = file => fs.readFileSync(path.join(__dirname,'../apps/desktop/src-tauri/',file),'utf8');
const script = read('src/workspace_diagnostics.js');

function context(fetch) {
  const callbacks = {};
  const timers = new Set();
  const ctx = { fetch, URL, console:{error(){}}, location:{href:'http://localhost:3001/session/SECRET',origin:'http://localhost:3001'},
    performance, addEventListener:(type,fn)=>callbacks[type]=fn,
    setTimeout: fn=>{timers.add(fn);return fn;},clearTimeout:fn=>timers.delete(fn) };
  ctx.top=ctx.window=ctx;
  vm.runInNewContext(script,ctx);
  return {ctx, callbacks, timers, drain:()=>JSON.parse(JSON.stringify(ctx.__lmTakeDiagnostics()))};
}

test('history diagnostics preserve responses and expose only approved numeric metrics', async()=>{
  const response=new Response('SECRET body',{headers:{
    'X-CloudCLI-History':'734,20,1,3,none',
    'Server-Timing':'lm-history;dur=123.2, lm-stream;dur=54.8, lm-parse;dur=5',
    'Authorization':'SECRET',
  }});
  const {ctx,drain,timers,callbacks}=context(async()=>response);
  const request=ctx.fetch('/api/providers/sessions/SECRET/messages?token=SECRET');
  for (const timer of timers) timer();
  assert.equal(await request,response);
  assert.equal(response.bodyUsed,false);
  assert.equal(timers.size,0);
  callbacks['cloudcli:history']({detail:{stage:'decoded',ms:5,count:20,content:'SECRET'}});
  callbacks['cloudcli:history']({detail:{stage:'committed'}});
  const rows=drain();
  assert.deepEqual(rows.map(r=>r.step),['request','pending','response','decoded','committed']);
  assert.equal(rows[2].trace,734);
  assert.equal(rows[2].request,rows[0].request);
  assert.equal(rows[2].count,20);
  assert.equal(rows[2].stream,55);
  assert.equal(rows[2].parse,5);
  assert.equal(rows[2].malformed,3);
  assert.ok(!JSON.stringify(rows).includes('SECRET'));
  assert.deepEqual(drain(),[]);
});

test('failed and noisy pages cannot persist text, cross-origin traffic, cookies or URLs',async()=>{
  const failure=new DOMException('SECRET','TimeoutError');
  const {ctx,callbacks,drain}=context(async url=>{
    if (String(url).includes('timeout'))throw failure;
    return new Response('SECRET',{status:503,headers:{'X-CloudCLI-History':'SECRET'}});
  });
  await ctx.fetch('https://elsewhere.invalid/api/auth/login?token=SECRET');
  await ctx.fetch('/api/providers/sessions/SECRET/messages');
  await assert.rejects(ctx.fetch('/api/projects/timeout'),e=>e===failure);
  callbacks.error({target:vm.runInContext('window',ctx),error:new TypeError('SECRET'),message:'SECRET',lineno:82});
  callbacks.unhandledrejection({reason:{name:'SECRET'}});
  ctx.console.error('SECRET');
  const rows=drain();
  assert.equal(rows.length,6);
  assert.equal(rows[1].status,503);
  assert.equal(rows[2].code,'TimeoutError');
  assert.equal(rows[3].code,'TypeError');
  assert.equal(rows[4].code,'Error');
  assert.ok(!JSON.stringify(rows).includes('SECRET'));
  for(let i=0;i<2000;i++)ctx.console.error('SECRET');
  const batch=drain();
  assert.equal(batch.length,49);
  assert.equal(batch.at(-1).count,1952);
});

test('shell opens only the active CloudCLI inspector and leaves hosted views unprivileged',()=>{
  const main=read('src/main.rs');
  assert.match(read('Cargo.toml'),/tauri = .*"devtools"/);
  assert.match(main,/async fn workspace_devtools[\s\S]*?trusted\(&webview\)\?[\s\S]*?layout\.workspaces\.iter\(\)\.find[\s\S]*?layout\.active[\s\S]*?view\.open_devtools\(\)/);
  assert.equal(main.match(/\.devtools\(false\)/g).length,3);
  assert.equal(main.match(/\.devtools\(true\)/g).length,1);
  assert.match(main,/WebviewUrl::External\(initial_url\)\)\s*\.devtools\(true\)\s*\.initialization_script\(include_str!\("workspace_diagnostics.js"\)\)/);
  assert.doesNotMatch(script,/__TAURI|\.invoke\(|localStorage|\.clone\(|\.text\(|\.json\(|\.stack|\.message\b/);
  assert.deepEqual(JSON.parse(read('capabilities/shell.json')).webviews,['shell']);
});
