'use strict';
// Data is injected only into this bundled local document by the trusted shell.
const data=window.__lingmiaoSwitcher;
const rows=document.getElementById('rows');
const panel=document.querySelector('.switcher-popover');
let closing=false;
async function choose(action,index=null){
  if(closing||!data)return;
  closing=true;
  try{await window.__TAURI__.core.invoke('switcher_action',{revision:data.revision,action,index});}
  catch{closing=false;document.getElementById('feedback').textContent='切换未完成，请关闭后重试。';}
}
if(data&&Array.isArray(data.popup?.rows)){
  document.documentElement.dataset.theme=data.popup.dark?'dark':'light';
  if(data.popup.product){
    document.body.dataset.product='true';
    const anchor=Number(data.popup.anchorX);
    if(Number.isFinite(anchor)&&anchor>=0)document.body.style.setProperty('--product-anchor',`${anchor}px`);
    document.querySelector('.switcher-heading strong').textContent='工作空间';document.getElementById('manage').hidden=true;
  }
  let group=null;
  data.popup.rows.forEach((row,index)=>{
    if(row.group&&row.group!==group){
      group=row.group;
      const heading=document.createElement('p');heading.className='quick-group';heading.textContent=group;rows.append(heading);
    }
    const button=document.createElement('button');
    button.type='button';button.className='quick-row';
    if(row.selected)button.setAttribute('aria-current','true');
    const name=document.createElement('strong'),address=document.createElement('small');
    name.textContent=row.name;address.textContent=row.address;
    button.append(name,address);button.onclick=()=>void choose('select',index);
    rows.append(button);
  });
  if(data.popup.notice){
    const notice=document.createElement('p');notice.className='quick-empty';notice.textContent=data.popup.notice;rows.append(notice);
  }
  (rows.querySelector('[aria-current=true]')||rows.querySelector('button'))?.focus();
}
document.getElementById('dismiss').onclick=()=>void choose('dismiss');
document.getElementById('manage').onclick=()=>void choose('manage');
document.addEventListener('pointerdown',event=>{if(!panel.contains(event.target))void choose('dismiss');});
document.addEventListener('keydown',event=>{
  if(event.key==='Escape'){event.preventDefault();void choose('dismiss');return;}
  if(event.key==='ArrowDown'||event.key==='ArrowUp'){
    const buttons=[...rows.querySelectorAll('button')];
    if(!buttons.length)return;
    const current=buttons.indexOf(document.activeElement);
    const delta=event.key==='ArrowDown'?1:-1;
    const next=current<0?(delta>0?0:buttons.length-1):(current+delta+buttons.length)%buttons.length;
    event.preventDefault();buttons[next].focus();
  }
});
