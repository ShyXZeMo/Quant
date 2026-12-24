"use strict";

// Only the closed endpoint can extend the immutable history. A stream update
// owns one separate, replaceable candle and never seals the previous one.
function liveWindow(market,listener){
  const step=QuantLive.seconds[market.interval],source=QuantDesk.selected();
  const inflight=new Set();
  let disposed=false,timer,retryAt=0,reading=false,paging=false,more=true,firstTs,closedUntil,latest;
  function current(){return !disposed&&source===QuantDesk.selected();}
  async function page(range){
    const params=new URLSearchParams({...market,...range});
    const controller=new AbortController();
    inflight.add(controller);
    const timeout=setTimeout(()=>controller.abort(),30000);
    try{
      const response=await QuantDesk.request("/api/terminal/candles?"+params,{signal:controller.signal});
      const data=await response.json();
      if(!response.ok)throw Object.assign(Error(data.error||"暂时无法读取历史行情"),{status:response.status});
      if(data.source!==source||data.exchange!==market.exchange||data.symbol!==market.symbol||
         data.interval!==market.interval||data.step!==step||data.forming||
         !Number.isSafeInteger(data.end)||data.end>data.as_of||!Array.isArray(data.bars)||
         !data.bars.every((b,i,rows)=>QuantLive.valid(b,step)&&b.ts>=data.start&&b.ts+step<=data.end&&
           (!i||b.ts>rows[i-1].ts)))throw Error("收到的行情与所选合约或周期不一致");
      return data;
    }finally{
      clearTimeout(timeout);inflight.delete(controller);
    }
  }
  function schedule(delay){
    clearTimeout(timer);
    if(current()&&!document.hidden)timer=setTimeout(refresh,Math.max(delay,retryAt-Date.now()));
  }
  async function refresh(){
    if(!current()||document.hidden||reading)return;
    reading=true;
    try{
      const data=await page(closedUntil?{after:closedUntil}:{});
      if(!current())return;
      const rows=data.bars;
      if(!closedUntil&&!rows.length)throw Error("当前周期暂无已收盘行情");
      if(rows.length){
        if(!closedUntil){
          firstTs=rows[0].ts;
          more=data.has_more;
        }
        const end=rows.at(-1).ts+step;
        if(!closedUntil||end>closedUntil){
          closedUntil=end;
          listener.history(rows,"tail");
        }
      }
      listener.recovered();
      if(latest?.bar.ts>=closedUntil)listener.frame(latest);
      const now=Math.max(data.as_of,latest?.as_of||0);
      schedule(Math.min(step*1000,Math.max(2000,(closedUntil+step-now+3)*1000)));
    }catch(e){
      if(current()){
        listener.error(e.message,!!closedUntil);
        if(e.status===429)retryAt=Date.now()+15000;
        schedule(5000);
      }
    }finally{reading=false;}
  }
  async function older(){
    if(!current()||!firstTs||paging||!more)return;
    paging=true;
    try{
      const data=await page({before:firstTs});
      if(!current())return;
      const rows=data.bars.filter(b=>b.ts<firstTs);
      more=data.has_more&&!!rows.length;
      if(rows.length){
        firstTs=rows[0].ts;
        listener.history(rows,"head");
      }
      if(!more)listener.first();
    }catch(e){if(current())listener.error(e.message,true);}
    finally{paging=false;}
  }
  const unwatch=QuantLive.watch(market,msg=>{
    if(!current()||msg.bar.ts<latest?.bar.ts)return;
    const rolled=latest&&latest.bar.ts<msg.bar.ts;
    latest=msg;
    if(closedUntil&&msg.bar.ts<closedUntil)return;
    listener.frame(msg);
    if(rolled&&!reading&&closedUntil&&closedUntil<msg.bar.ts)schedule(2600);
  },mode=>{if(current())listener.status(mode);});
  function visible(){
    clearTimeout(timer);
    if(!document.hidden)refresh();
  }
  document.addEventListener("visibilitychange",visible);
  refresh();
  return {older,refresh,stop(){
    disposed=true;unwatch();clearTimeout(timer);
    document.removeEventListener("visibilitychange",visible);
    for(const r of inflight)r.abort();
  }};
}
