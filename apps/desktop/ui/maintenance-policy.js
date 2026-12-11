/* Pure policy shared by the local maintenance UI and regression tests. */
(function(root){
  'use strict';
  function parts(v){
    if(typeof v!=='string'||!/^[0-9]+(?:\.[0-9]+){2,3}$/.test(v))return null;
    const n=v.split('.').map(BigInt);while(n.length<4)n.push(0n);return n;
  }
  function newer(v,current){
    const a=parts(v),b=parts(current);if(!a||!b)return false;
    for(let i=0;i<4;i++){if(a[i]!==b[i])return a[i]>b[i];}return false;
  }
  function localCandidate(status,latest){
    if(!status||!parts(latest))return null;
    if(status.installedVersion)return newer(latest,status.installedVersion)?latest:null;
    if(status.externalDetected&&status.externalVersion&&parts(status.externalVersion))
      return newer(latest,status.externalVersion)?latest:null;
    if(status.running?.health?.version&&parts(status.running.health.version))
      return newer(latest,status.running.health.version)?latest:null;
    return latest;
  }
  function workspaceScope(active){
    if(!active?.url)return 'none';
    try{const u=new URL(active.url);return ['localhost','127.0.0.1','[::1]'].includes(u.hostname)?'local':'remote';}
    catch{return 'none';}
  }
  function pendingActivation(status){
    const installed=status?.installedVersion,running=status?.running?.health?.version;
    return Boolean(installed&&running&&newer(installed,running));
  }
  const api={newer,localCandidate,workspaceScope,pendingActivation};
  if(typeof module!=='undefined'&&module.exports)module.exports=api;
  else root.LingmiaoMaintenance=api;
})(globalThis);
