const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const source = fs.readFileSync(path.join(__dirname, '../apps/desktop/src-tauri/src/workspace_theme.js'), 'utf8');
const origin = 'https://cloudcli.example.com';

test('changes the target appearance through its own toggle and reads changes back', () => {
  let mode = 'light';
  let calls = 0;
  const toggle = {
    getAttribute: () => String(mode === 'dark'),
    click: () => { calls++; mode = mode === 'dark' ? 'light' : 'dark'; },
  };
  const context = {
    location: {origin, pathname: '/cloud/'},
    localStorage: {getItem: () => JSON.stringify({theme: mode})},
    matchMedia: () => ({matches: false}),
    document: {
      querySelectorAll: () => [],
      querySelector: () => toggle,
      documentElement: {classList: {contains: () => mode === 'dark'}},
    },
  };
  const sync = desired => vm.runInNewContext(
    '(' + source + ')(' + JSON.stringify({origin, path: '/cloud/', desired}) + ')',
    context,
  );

  context.location.pathname = '/another-app/';
  assert.equal(sync('dark'), null);
  assert.equal(calls, 0);

  context.location.pathname = '/cloud/';
  assert.equal(sync('dark'), null);
  assert.equal(calls, 1);
  assert.equal(sync('dark').mode, 'dark');
  assert.equal(calls, 1);
  toggle.click();
  assert.equal(sync(null).mode, 'light');
  assert.equal(calls, 2);

  toggle.click();
  assert.equal(sync('system'), null);
  assert.equal(sync('system').dark, false);
});
