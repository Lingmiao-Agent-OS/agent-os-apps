const test=require('node:test');
const assert=require('node:assert/strict');
const {parseEndpoint,resolveConnections}=require('../apps/dingtalk/lib/connections');
const origins=['https://cloudcli.example.com'];
test('HTTPS prefix preserved',()=>assert.equal(parseEndpoint(origins[0]+'/cli',origins),origins[0]+'/cli/'));
test('invalid URLs rejected',()=>{for(const raw of ['http://cloudcli.example.com','https://evil.example.com','https://cloudcli.example.com.evil.test','https://u:p@cloudcli.example.com','https://cloudcli.example.com?token=secret','https://cloudcli.example.com/#x','https://cloudcli.example.com/%2e%2e/','https://cloudcli.example.com/../','javascript:alert(1)','https://cloudcli.example.com\\@evil.test'])assert.equal(parseEndpoint(raw,origins),null,raw);});
test('allowlist and stable IDs only',()=>{const ok={id:'dev',name:'Dev',url:origins[0]};assert.deepEqual(resolveConnections({allowedOrigins:origins,connections:[ok,ok,{...ok,id:'../dev'},{id:'bad',name:'Bad',url:'https://evil.example.com'}]}),[{...ok,url:origins[0]+'/'}]);assert.deepEqual(resolveConnections({}),[]);});
