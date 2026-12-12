function openWorkspaceSettings({origin,path,tab}) {
  if (location.origin !== origin || !location.pathname.startsWith(path)) return false;
  if (!['agents','harness','browser','zentao'].includes(tab)) return false;
  // The CloudCLI UI acknowledges only this navigation intent. No credentials,
  // privileged operations, or installation commands cross this boundary.
  const intent = new CustomEvent(tab==='zentao'?'lingmiao:open-zentao':'lingmiao:open-settings',{detail:{tab},cancelable:true});
  return !window.dispatchEvent(intent);
}
