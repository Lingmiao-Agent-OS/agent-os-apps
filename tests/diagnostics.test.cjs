const test=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const read=p=>fs.readFileSync(path.resolve(__dirname,'..',p),'utf8');
test('first-run diagnostics expose scoped and all exports without a remote IPC surface',()=>{
  const html=read('apps/desktop/ui/index.html'), js=read('apps/desktop/ui/main.js'), rust=read('apps/desktop/src-tauri/src/main.rs');
  for(const id of ['environment-view-logs','environment-export-logs','onboard-view-logs','onboard-export-logs','diagnostics-dialog','diagnostics-content','diagnostics-copy','diagnostics-export']){
    assert.ok(html.includes('id="'+id+'"'));
  }
  assert.match(js,/item\.status!=='pending'/);
  assert.match(js,/\['checking','repairing'\]\.includes\(item.status\)/);
  assert.match(js,/setInterval\(\(\)=>void readDiagnostic\(\),2000\)/);
  assert.match(js,/clearInterval\(diagnosticTimer\)/);
  assert.match(js,/data-live-component/);
  for(const cmd of ['diagnostic_mark','diagnostic_read','diagnostic_export']){
    assert.ok(js.includes("invoke('"+cmd+"'"));
    assert.match(rust,new RegExp('async fn '+cmd+'[^\n]*\n\\s*trusted\\(&webview\\)\\?;'));
  }
  assert.doesNotMatch(js,/innerHTML\s*=\s*formatDiagnostic/);
  assert.match(js,/finally\{await recordEnvironment\(id,'check'/);
  assert.match(js,/finally\{await recordEnvironment\(id,'repair'/);
});
test('native network root cause and process exit are observed before generic error mapping',()=>{
  const release=read('apps/desktop/src-tauri/src/release.rs'), agents=read('apps/desktop/src-tauri/src/agents.rs'), distribution=read('apps/desktop/src-tauri/src/distribution.rs');
  for(const host of ['github.com','nodejs.org','cloud-cli.oss-cn-beijing.aliyuncs.com'])assert.ok(release.includes(host));
  assert.match(release,/http_error\(source, &e\)/);
  assert.match(release,/download-fallback/);
  assert.match(release,/actual == expected/);
  assert.match(release,/fs::remove_file\(archive\)/);
  assert.match(release,/process_result\(step, &result\)/);
  assert.match(release,/download_progress\(component, size, total, started\)/);
  assert.match(release,/fetch_pinned_dependency\("node"/);
  assert.match(release,/fetch_pinned_dependency\("git"/);
  assert.match(release,/command-running/);
  assert.match(release,/read_timeout\(Duration::from_secs\(90\)\)/);
  assert.match(release,/trace\.output\("stderr", &buffer/);
  assert.match(agents,/process_result\(step, &output\)/);
  assert.match(distribution,/http_error\("enterprise-package", &e\)/);
  assert.match(distribution,/http_response\("enterprise-package", &reply\)/);
});
