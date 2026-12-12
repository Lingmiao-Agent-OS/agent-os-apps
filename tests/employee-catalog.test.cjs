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
  assert.match(rust,/keyring::Entry/);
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
