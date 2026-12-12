const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const source = fs.readFileSync(path.join(__dirname, '../apps/desktop/src-tauri/src/session_handoff.js'), 'utf8');
const parameters = {
  origin: 'https://cloudcli.example.com',
  path: '/cloud/',
  token: 'header.payload.signature',
  marker: 'lingmiao-session:fixture',
};
function storage() {
  const data = new Map();
  return {
    setItem: (key, value) => data.set(key, value),
    getItem: key => data.get(key),
    removeItem: key => data.delete(key),
  };
}

test('hands off the session only once on the target origin and path', () => {
  const localStorage = storage();
  const sessionStorage = storage();
  const location = {origin: 'https://wrong.example.com', pathname: '/cloud/'};
  const window = {top: {}};
  const run = () => vm.runInNewContext(
    '(' + source + ')(' + JSON.stringify(parameters) + ');',
    {window, location, localStorage, sessionStorage},
  );

  run();
  window.top = window;
  run();
  location.origin = parameters.origin;
  location.pathname = '/another-app/';
  run();
  assert.equal(localStorage.getItem('auth-token'), undefined);

  location.pathname = '/cloud/';
  run();
  assert.equal(localStorage.getItem('auth-token'), parameters.token);

  localStorage.removeItem('auth-token');
  run();
  assert.equal(localStorage.getItem('auth-token'), undefined);
});

test('managed sessions respect explicit logout even after a new webview, and resume on request',()=>{
  const localStorage=storage();
  const window={};window.top=window;
  const location={origin:'http://127.0.0.1:3001',pathname:'/'};
  const run=resume=>vm.runInNewContext('('+source+')('+JSON.stringify({...parameters,origin:location.origin,path:'/',managed:true,resume})+')',{window,location,localStorage,sessionStorage:storage()});
  run(false);
  assert.equal(localStorage.getItem('auth-token'),parameters.token);
  localStorage.removeItem('auth-token');
  localStorage.setItem('lingmiao-managed','paused');
  run(false);
  assert.equal(localStorage.getItem('auth-token'),undefined);
  run(true);
  assert.equal(localStorage.getItem('auth-token'),parameters.token);
  assert.equal(localStorage.getItem('lingmiao-managed'),'1');
});
