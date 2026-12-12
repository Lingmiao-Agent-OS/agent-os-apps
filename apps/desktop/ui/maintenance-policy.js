/* Pure policy shared by the local maintenance UI and regression tests. */
(function(root){
  'use strict';
  function parts(v){
    if(typeof v!=='string')return null;
    const m=/^([0-9]+(?:\.[0-9]+){2,3})(?:-(beta|rc)\.([1-9][0-9]{0,8}))?$/.exec(v);
    if(!m)return null;
    const n=m[1].split('.').map(BigInt);
    if(m[2]&&n.length!==4)return null;
    while(n.length<4)n.push(0n);
    return [...n,m[2]==='beta'?0n:m[2]==='rc'?1n:2n,BigInt(m[3]||0)];
  }
  function newer(v,current){
    const a=parts(v),b=parts(current);if(!a||!b)return false;
    for(let i=0;i<a.length;i++){if(a[i]!==b[i])return a[i]>b[i];}return false;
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
  // A lower stable release is actionable only for an installed, managed preview.
  function workbenchAction(status,latest,channel){
    if(!parts(latest)||!['stable','preview'].includes(channel))return null;
    const current=status?.installedVersion;
    if(channel==='stable'&&latest.includes('-'))return null;
    if(channel==='stable'&&current?.includes('-')&&newer(current,latest))
      return {version:latest,downgradeFrom:current};
    return localCandidate(status,latest)?{version:latest,downgradeFrom:null}:null;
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
  const api={newer,localCandidate,workbenchAction,workspaceScope,pendingActivation};
  if(typeof module!=='undefined'&&module.exports)module.exports=api;
  else root.LingmiaoMaintenance=api;
})(globalThis);
