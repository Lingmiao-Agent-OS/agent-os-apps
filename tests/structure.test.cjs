const test=require('node:test');const assert=require('node:assert/strict');const fs=require('node:fs');const path=require('node:path');const root=path.resolve(__dirname,'..');
const read=p=>fs.readFileSync(path.join(root,p),'utf8');const json=p=>JSON.parse(read(p));
test('only local shell gets capability',()=>{const cap=json('apps/desktop/src-tauri/capabilities/shell.json');assert.deepEqual(cap.webviews,['shell']);assert.equal(cap.windows,undefined);assert.equal(cap.remote,undefined);assert.deepEqual(cap.permissions,["core:app:allow-version","core:window:allow-start-dragging","core:window:allow-internal-toggle-maximize"]);assert.deepEqual(json('apps/desktop/src-tauri/tauri.conf.json').app.security.capabilities,['shell']);});
test('workspace uses full CloudCLI, not old embedded presentation',()=>{const rust=read('apps/desktop/src-tauri/src/main.rs');assert.match(rust,/WebviewUrl::External\(initial_url\)/);assert.match(rust,/view.label\(\) != SHELL/);assert.match(rust,/connection::session_script/);assert.doesNotMatch(rust,/embeddedWorkspace|workspaceEmbed/);assert.match(rust,/NewWindowResponse::Deny/);});
test('only approved mini-app routes are present',()=>{const app=json('apps/dingtalk/app.json');assert.deepEqual(app.pages,['pages/connections/index','pages/workspace/index']);for(const p of app.pages){for(const ext of ['js','json','axml','acss'])assert.ok(fs.existsSync(path.join(root,'apps/dingtalk',p+'.'+ext)));}assert.deepEqual(require('../apps/dingtalk/config').connections,[]);});

test('enterprise login stays within the selected workspace origin',()=>{const rust=read('apps/desktop/src-tauri/src/main.rs');assert.match(rust,/connection::enterprise_handoff/);assert.match(rust,/on_navigation\(move \|url\| url\.origin\(\) == origin\)/);assert.match(rust,/open_https_browser\(start\)/);assert.match(rust,/trusted\(&webview\)\?/);});

test('native instance switcher uses a transparent local child without changing the workspace layout',()=>{
  const rust=read('apps/desktop/src-tauri/src/main.rs');
  assert.doesNotMatch(rust,/SWITCHER_HEIGHT/);
  assert.match(rust,/let shell_height = shell_height\(size.height, expanded\)/);
  assert.match(rust,/WebviewUrl::App\("switcher.html".into\(\)\)/);
  assert.match(rust,/\.transparent\(true\)/);
  assert.match(rust,/webview.label\(\) != SWITCHER/);
  assert.match(rust,/revision != current.switcher_revision/);
  assert.match(rust,/i < current.switcher_count/);
  const shell=read('apps/desktop/ui/main.js');
  assert.match(shell,/rows:nativeSwitcherRows.map\(\(\{name,address,selected,group\}\)=>\(\{name,address,selected,group\}\)\)/);
  assert.match(shell,/b.dataset.quickId===selected.id/);
  assert.match(read('apps/desktop/ui/switcher.js'),/name.textContent=row.name;address.textContent=row.address/);
});
