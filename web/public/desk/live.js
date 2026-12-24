"use strict";

// This feed drives pixels only. The strategy and all historical tools use
// the separately validated closed-bar endpoints.
const QuantLive=(()=>{
  const seconds={"10s":10,"1m":60,"5m":300,"15m":900,"30m":1800,"1h":3600,"4h":14400,"1d":86400};
  function valid(bar,step){
    return bar&&Number.isSafeInteger(bar.ts)&&bar.ts>0&&bar.ts%step===0&&
      [bar.open,bar.high,bar.low,bar.close,bar.volume].every(Number.isFinite)&&
      bar.low>0&&bar.low<=Math.min(bar.open,bar.close)&&bar.high>=Math.max(bar.open,bar.close)&&bar.volume>=0;
  }
  function watch({exchange,symbol,interval},tick,notice=()=>{}){
    if(QuantDesk.network()==="archive"||!seconds[interval])return ()=>{};
    const source=QuantDesk.selected(),url="/api/terminal/live?"+new URLSearchParams({exchange,symbol,interval});
    let closed=false,wait=1000,task,retry,deadline,asof=0,mode;
    function status(next){
      if(mode!==next){mode=next;notice(next);}
    }
    function cancel(){
      clearTimeout(retry);clearTimeout(deadline);
      const old=task;task=null;old?.abort();
    }
    async function open(){
      if(task||closed||document.hidden||source!==QuantDesk.selected())return;
      const controller=task=new AbortController();
      const timeout=()=>{
        clearTimeout(deadline);
        deadline=setTimeout(()=>{if(task===controller){status("stale");controller.abort();}},12500);
      };
      timeout();
      try{
        const response=await QuantDesk.request(url,{signal:controller.signal});
        if(response.status===429)wait=15000;
        if(!response.ok||!response.body)throw Error("行情订阅失败");
        const reader=response.body.getReader(),decoder=new TextDecoder();
        let buffer="";
        while(task===controller){
          const chunk=await reader.read();
          if(task!==controller||closed||chunk.done)break;
          buffer+=decoder.decode(chunk.value,{stream:true});
          if(buffer.length>65536)throw Error("行情帧超限");
          const lines=buffer.split("\n");buffer=lines.pop();
          for(const line of lines){
            if(!line.startsWith("data:"))continue;
            const msg=JSON.parse(line.slice(5));
            if(msg.symbol!==symbol||msg.exchange!==exchange||msg.source!==source||source!==QuantDesk.selected()||
               msg.interval!==interval||seconds[interval]!==msg.step||!msg.forming||!valid(msg.bar,msg.step)||!Number.isSafeInteger(msg.as_of)||
               msg.as_of<asof||msg.as_of<msg.bar.ts||msg.as_of>=msg.bar.ts+msg.step)continue;
            asof=msg.as_of;wait=1000;timeout();status(msg.mode);tick(msg);
          }
        }
      }catch{
        if(controller===task)status("stale");
      }finally{
        if(task===controller){
          cancel();
          retry=setTimeout(open,wait);wait=Math.min(15000,wait*2);
        }
      }
    }
    function visibility(){if(document.hidden)cancel();else open();}
    function stop(){
      closed=true;cancel();
      document.removeEventListener("visibilitychange",visibility);
      window.removeEventListener("pagehide",stop);
      window.removeEventListener("qx:leaving-session",stop);
    }
    document.addEventListener("visibilitychange",visibility);
    window.addEventListener("pagehide",stop);
    window.addEventListener("qx:leaving-session",stop);
    open();
    return stop;
  }
  function label(mode){
    return ({ws:"实时",rest:"实时 · 补读",sample:"示例",stale:"重连中"})[mode]||"连接中";
  }
  return {watch,label,valid,seconds};
})();
