const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const read = file => fs.readFileSync(path.join(__dirname, '..', file), 'utf8');
const rust = read('apps/desktop/src-tauri/src/chromium_poc.rs');
const host = read('apps/desktop/src-tauri/src/main.rs');
const ui = read('apps/desktop/ui/main.js');

test('experimental browser action is shell-only and separate from WebView selection', () => {
  assert.match(host, /async fn open_chatgpt_chromium_poc\([\s\S]*?trusted\(&webview\)\?/);
  assert.match(host, /chatgpt-profile/);
  assert.match(ui, /if\(next==='chatgpt-chromium'\)\{await openChromiumPoc\(\);return;\}/);
  assert.match(ui, /可继续使用原有 ChatGPT 系统 WebView/);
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
  assert.match(rust, /--app=\{URL\}/);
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
  assert.match(rust, /if login_mode \{ URL\.to_owned\(\) \} else \{ format!\("--app=\{URL\}"\) \}/);
  assert.match(rust, /current\.login_mode != login_mode/);
  assert.match(rust, /fn application_ended/);
  assert.match(rust, /fn settle_launch/);
  assert.match(host, /browser\.open_login\(&home, &data\)/);
  assert.match(ui, /chromium-poc-login.*openChromiumPoc\(true\)/);
  assert.match(read('apps/desktop/ui/index.html'), /id="chromium-poc-login"/);
});
