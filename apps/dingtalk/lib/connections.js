'use strict';
function parseEndpoint(raw,origins){
  if(typeof raw!=="string"||raw.length>2048||/[\s\\?#@]/.test(raw))return null;
  const m=/^(https:\/\/[a-z0-9.-]+(?::[0-9]{1,5})?)(\/[a-zA-Z0-9._~!$&'()*+,;=:%/-]*)?$/i.exec(raw);
  if(!m)return null;
  const origin=m[1].toLowerCase();
  if(!Array.isArray(origins)||!origins.includes(origin))return null;
  if(m[2]&&(/(?:^|\/)\.{1,2}(?:\/|$)|%2e|%2f|%5c|%00/i.test(m[2])))return null;
  return origin+(m[2]||"/").replace(/\/+$/,"")+"/";
}
function resolveConnections(config){
  const seen=new Set();
  return (Array.isArray(config.connections)?config.connections:[]).flatMap(x=>{
    if(!x||typeof x.id!=="string"||!/^[a-zA-Z0-9_-]{1,48}$/.test(x.id)||seen.has(x.id)||typeof x.name!=="string"||!x.name.trim()||x.name.length>60)return [];
    const url=parseEndpoint(x.url,config.allowedOrigins);if(!url)return [];
    seen.add(x.id);return [{id:x.id,name:x.name.trim(),url}];
  });
}
module.exports = {parseEndpoint,resolveConnections};
