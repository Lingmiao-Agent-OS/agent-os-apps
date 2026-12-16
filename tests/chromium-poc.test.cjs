const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const read = file => fs.readFileSync(path.join(__dirname, '..', file), 'utf8');
const rust = read('apps/desktop/src-tauri/src/chromium_poc.rs');
const host = read('apps/desktop/src-tauri/src/main.rs');
const ui = read('apps/desktop/ui/main.js');

test('Chromium main entry is shell-only and explicitly falls back to WebView', () => {
  assert.match(host, /async fn open_chatgpt_chromium_poc\([\s\S]*?trusted\(&webview\)\?/);
  assert.match(host, /chatgpt-profile/);
  assert.match(ui, /if\(next==='chatgpt-chromium'\)\{await openChromiumPoc\(\);return;\}/);
  assert.match(ui, /可继续使用原有 ChatGPT 系统 WebView/);
  assert.match(ui, /isMac\?\{id:'chatgpt-chromium',name:'ChatGPT'/);
  assert.match(ui, /:\{id:'chatgpt',name:'ChatGPT'/);
  assert.match(ui, /chromium-webview-fallback.*selectProduct\('chatgpt'\)/);
  assert.match(read('apps/desktop/ui/index.html'), /<details id="chromium-advanced"/);
  assert.match(ui, /data-macos-only/);
  assert.match(read('apps/desktop/ui/index.html'), /id="chromium-poc-open"/);
});
test('launcher uses dedicated Profile, native LaunchServices, and does not expose CDP', () => {
  assert.match(rust, /chatgpt-chromium-poc-profile/);
  assert.match(rust, /openApplicationAtURL_configuration_completionHandler/);
  assert.match(rust, /setCreatesNewApplicationInstance\(true\)/);
  assert.match(rust, /setAllowsRunningApplicationSubstitution\(false\)/);
  assert.doesNotMatch(rust.split('#[cfg(test)]')[0], /Command::new\(&executable\)/);
  assert.match(rust, /LOCK_EX \| libc::LOCK_NB/);
  assert.match(rust, /SingletonLock/);
  assert.match(rust, /exact_application\(&application, &self.executable\)/);
  assert.match(rust, /application\.terminate\(\)/);
  assert.doesNotMatch(rust.split('fn arguments(')[1].split('fn hostname(')[0], /--app=/);
  assert.match(rust, /--user-data-dir=/);
  const args = rust.split('fn arguments(')[1].split('#[derive(Default)]')[0];
  assert.doesNotMatch(args, /--remote-debugging|--no-sandbox|--disable-web-security/);
  assert.match(host, /RunEvent::Exit/);
});
test('Harness discovery record is versioned; no hard-coded Playwright cache or versions', () => {
  assert.match(rust, /browser-runtime-v1\.json/);
  assert.match(rust, /value\.schema_version != 1/);
  assert.match(rust, /value\.arch != std::env::consts::ARCH/);
  assert.match(rust, /full-chromium/);
  assert.match(rust, /contains\("headless"\)/);
  assert.doesNotMatch(rust.split('#[cfg(test)]')[0], /ms-playwright|chromium-\d+/);
});

test('login compatibility mode reuses the same isolated profile without App Mode', () => {
  assert.match(rust, /let entry = URL\.to_owned\(\)/);
  assert.match(rust, /current\.login_mode != login_mode/);
  assert.match(rust, /fn application_ended/);
  assert.match(rust, /fn settle_launch/);
  assert.match(host, /browser\.open_login\(&home, &data\)/);
  assert.match(ui, /chromium-poc-login.*openChromiumPoc\(true\)/);
  assert.match(read('apps/desktop/ui/index.html'), /id="chromium-poc-login"/);
});

test('resource scope is read-only and policy is a soft next-launch preference', () => {
  assert.match(rust,/fn sample_tree\(/);
  assert.match(rust,/Command::new\("\/bin\/ps"\)/);
  assert.match(rust,/owner != uid/);
  assert.match(rust,/exact_application\(app, &running.executable\)/);
  assert.match(rust,/Self::Balanced => Some\(8\)/);
  assert.match(rust,/Self::Saving => Some\(4\)/);
  assert.match(rust,/Self::Performance => None/);
  assert.match(rust,/if !login_mode \{[\s\S]*?renderer-process-limit/);
  assert.match(host,/async fn chatgpt_chromium_resources\([\s\S]*?trusted\(&webview\)\?/);
  assert.match(ui,/warningMib:2048/);
  assert.match(ui,/不会自动终止/);
  assert.match(ui,/chromiumPrefs.mode/);
  assert.match(ui,/setInterval\(\(\)=>void refreshChromiumResources\(\),10000\)/);
});
test('cache cleanup is explicit, rejects active profiles and allowlists paths', () => {
  assert.match(host,/async fn clear_chatgpt_chromium_cache\([\s\S]*?trusted\(&webview\)\?/);
  assert.match(rust,/fn clear_cache\([\s\S]*?profile_lock_blocks_launch\(&profile\)/);
  assert.match(rust,/\["Cache", "Code Cache", "GPUCache"\]/);
  assert.match(rust,/symlink_metadata/);
  assert.match(ui,/confirmUpdate\('清理 Chromium 缓存'/);
  assert.match(ui,/confirmUpdate\('退出 ChatGPT Chromium'/);
});
