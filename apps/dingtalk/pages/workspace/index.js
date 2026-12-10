const config = require('../../config');
const {resolveConnections} = require('../../lib/connections');
Page({
  data:{url:'',error:''},
  onLoad(options){
    // Only a known connection ID is accepted. Never navigate to an arbitrary URL
    // received from query parameters or untrusted H5 postMessage.
    const item=resolveConnections(config).find(x=>x.id===options.id);
    if(!item){this.setData({error:'连接未配置或不在允许的域名列表中。'});return;}
    try{dd.setStorageSync({key:'lingmiao.last',data:item.id});}catch(e){}
    if(typeof dd.setNavigationBar==='function')dd.setNavigationBar({title:item.name});
    this.setData({url:item.url});
  },
  back(){dd.navigateBack({delta:1});}
});
