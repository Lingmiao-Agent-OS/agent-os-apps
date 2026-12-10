const config = require('../../config');
const {resolveConnections} = require('../../lib/connections');
Page({
  data:{connections:[],last:''},
  onShow(){
    let last='';
    try{last=dd.getStorageSync({key:'lingmiao.last'}).data||'';}catch(e){}
    this.setData({connections:resolveConnections(config),last});
  },
  open(e){
    const id=e.currentTarget.dataset.id;
    if(!resolveConnections(config).some(x=>x.id===id))return;
    dd.navigateTo({url:'/pages/workspace/index?id='+encodeURIComponent(id)});
  }
});
