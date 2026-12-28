"use strict";

// The strategy execution is a separate marker. Never assign it a market trade id.
window.ResearchPrints=(()=>{
  const height=25;
  function locate(rows,ms){
    let lo=0,hi=rows.length;
    while(lo<hi){
      const mid=(lo+hi)>>1;
      if(rows[mid][0]<ms)lo=mid+1;else hi=mid;
    }
    return lo;
  }

  function create($,node,money){
    const parent=$("report-orders"),panel=$("print-view"),list=$("print-list"),strip=$("print-strip");
    const prev=$("print-prev"),play=$("print-play"),next=$("print-next"),home=$("print-anchor");
    const caption=$("print-caption"),message=$("print-message"),back=$("print-back");
    let context=null,request=null,rows=[],anchor=0,cursor=0,timer=null,first=-1,last=-1;
    const stamp=ms=>new Date(Math.round(ms)+context.offset*1000).toISOString().replace("T"," ").slice(0,23);
    function orderTitle(){
      const {symbol,fill,label,quantity,offset,platform}=context;
      $("print-order").textContent=[platform,symbol,"模拟"+label,money(fill.price)+" × "+quantity,
        stamp(fill.ts*1000)+(offset?" UTC+8":" UTC")].join(" · ");
    }
    function setOffset(offset){
      if(!context||context.offset===offset)return;
      // A timezone change only relabels the visible rows. The trade window,
      // playback cursor and pending request still refer to the same instant.
      context.offset=offset;
      orderTitle();draw(true);
    }
    function controls(){
      prev.disabled=cursor===0;
      play.disabled=next.disabled=cursor===rows.length;
      play.textContent=timer?"Ⅱ":"▶";
      play.title=timer?"暂停":"逐笔播放 · 每秒 5 笔";
      play.setAttribute("aria-label",play.title);
      const span=context?.radius===120?"2 分钟":(context?.radius||120)+" 秒";
      caption.textContent="前后各 "+span+" · "+rows.length.toLocaleString("zh-CN")+(context?.aggregated?" 组成交":" 笔");
    }
    function pause(){
      if(timer!==null)clearInterval(timer);
      timer=null;
      controls();
    }
    function line(i){
      const order=i===anchor;
      const [ms,price,size,id]=order?[context.fill.ts*1000,context.fill.price]:rows[i-(i>anchor?1:0)];
      const when=stamp(ms);
      const el=node("div",undefined,"print-row"+(order?" print-marker":"")+(i===cursor?" print-active":""));
      const values=[when.slice(11),order?"模拟":size>0?"买入":"卖出",money(price),
        order?context.quantity:money(Math.abs(size))];
      el.title=[when,...values.slice(1),order?context.label:context.platform+" #"+id].join(" · ");
      el.style.top=(i*height)+"px";
      el.dataset.pos=String(i);
      for(let j=0;j<values.length;j++){
        el.append(node("span",values[j],!order&&(j===1||j===2)?(size>0?"ir-gain":"ir-loss"):""));
      }
      return el;
    }
    // A busy four-minute window can have thousands of trades. Render only
    // the visible rows with a small margin above and below the viewport.
    function draw(force=false){
      if(!context)return;
      const begin=Math.max(0,Math.floor(list.scrollTop/height)-6);
      const end=Math.min(rows.length+1,Math.ceil((list.scrollTop+list.clientHeight)/height)+6);
      if(!force&&first===begin&&last===end)return;
      first=begin;last=end;
      const visible=[];
      for(let i=begin;i<end;i++)visible.push(line(i));
      strip.replaceChildren(...visible);
    }
    function select(index){
      cursor=Math.min(rows.length,Math.max(0,index));
      list.scrollTop=Math.max(0,(cursor+.5)*height-list.clientHeight/2);
      draw(true);
      if(cursor===rows.length)pause();else controls();
    }
    function reset(data){
      rows=data;
      anchor=locate(rows,context.fill.ts*1000);
      strip.style.height=((rows.length+1)*height)+"px";
      select(anchor);
    }
    function close(){
      if(!context)return;
      request?.abort();
      request=null;
      pause();
      context=null;
      rows=[];
      strip.replaceChildren();
      panel.hidden=true;
      parent.classList.remove("viewing-prints");
    }
    // A Gate archive can take several minutes. Only the last frame
    // contains verified prints. Stop the read when the order changes.
    async function read(response,controller,renew){
      if(!response.headers.get("content-type")?.startsWith("application/x-ndjson"))return response.json();
      const reader=response.body.getReader(),decoder=new TextDecoder();
      let buffer="";
      while(request===controller){
        const part=await reader.read();
        if(request!==controller)return;
        if(part.done)break;
        renew();
        buffer+=decoder.decode(part.value,{stream:true});
        if(buffer.length>2*1024*1024)throw Error("逐笔数据超限");
        const lines=buffer.split("\n");buffer=lines.pop();
        for(const line of lines){
          if(!line.trim())continue;
          const data=JSON.parse(line);
          if(!data.pending)return data;
          const mib=n=>(n/1048576).toFixed(1);
          message.textContent=!data.total?"等待 Gate 官方成交月档…":
            (data.received===data.total?"校验":"下载")+" Gate "+data.month+" 月档 · "+
            mib(data.received)+" / "+mib(data.total)+" MiB";
        }
      }
      throw Error("逐笔归档未完整返回");
    }
    async function open(order){
      close();
      const {symbol,fill,exchange}=order,ts=Math.floor(fill.ts);
      const platform=QuantDesk.platform(exchange);
      context={...order,offset:order.offset??28800,platform,radius:120};
      const controller=request=new AbortController();
      let timeout;
      const renew=()=>{
        clearTimeout(timeout);
        timeout=setTimeout(()=>controller.abort(),22000);
      };
      renew();
      panel.hidden=false;
      parent.classList.add("viewing-prints");
      orderTitle();
      message.textContent="正在读取 "+platform+" 市场成交…";
      $("print-title").textContent=exchange==="binance"?"聚合成交":"逐笔成交";
      $("print-note").textContent="";
      reset([]);
      caption.textContent="前后各 2 分钟";
      list.focus({preventScroll:true});
      try{
        const query=new URLSearchParams({exchange,symbol,ts:String(ts)});
        const response=await QuantDesk.request("/api/terminal/prints?"+query,{
          signal:controller.signal,cache:"no-store",credentials:"omit",
          headers:{Accept:"application/x-ndjson, application/json"}
        });
        const data=await read(response,controller,renew);
        if(request!==controller)return;
        if(!response.ok||data.exchange!==exchange||data.symbol!==symbol||data.ts!==ts||!Array.isArray(data.rows)){
          throw new Error("Invalid print window");
        }
        const radius=data.radius??120;
        if(!Number.isInteger(radius)||radius<1||radius>120)throw new Error("Invalid print radius");
        context.radius=radius;
        context.aggregated=data.aggregated??(exchange==="binance");
        $("print-title").textContent=data.archived?"逐笔成交 · 官方月档":context.aggregated?"聚合成交":"逐笔成交";
        const unit=data.unit||(exchange==="gate"||exchange==="okx"?"张":symbol.split("_")[0]);
        $("print-note").textContent=[platform+(context.aggregated?" 聚合成交":" 市场逐笔"),"数量单位 "+unit,"方向为主动买卖，模拟成交仅作时间对照。"].join(" · ");
        message.textContent=data.message||(!data.rows.length?"该时段没有可用的公开成交。":
          !data.complete?"当前窗口的公开成交不完整。":radius<120?"该时段成交密集，已缩小到订单附近。":"");
        reset(data.rows);
      }catch{
        if(request===controller)message.textContent="逐笔行情暂不可用，请返回订单后重试。";
        controller.abort();
      }finally{
        clearTimeout(timeout);
        if(request===controller)request=null;
      }
    }
    function step(n){pause();select(cursor+n);}
    back.onclick=()=>{
      close();
      $("order-list").querySelector('[aria-pressed="true"]')?.focus({preventScroll:true});
    };
    home.onclick=()=>{pause();select(anchor);};
    prev.onclick=()=>step(-1);
    next.onclick=()=>step(1);
    play.onclick=()=>{
      if(timer!==null){pause();return;}
      if(cursor>=rows.length)return;
      timer=setInterval(()=>{
        if(document.hidden||!list.clientHeight){pause();return;}
        select(cursor+1);
      },200);
      controls();
    };
    list.onwheel=list.ontouchstart=()=>{if(timer!==null)pause();};
    list.onscroll=()=>draw();
    list.onclick=event=>{
      const item=event.target.closest("[data-pos]");
      if(item){pause();select(Number(item.dataset.pos));}
    };
    list.onkeydown=event=>{
      if(event.key==="ArrowUp")step(-1);
      else if(event.key==="ArrowDown")step(1);
      else if(event.key===" ")play.onclick();
      else if(event.key==="Escape")back.onclick();
      else return;
      event.preventDefault();
    };
    if(typeof ResizeObserver!=="undefined")new ResizeObserver(()=>draw()).observe(list);
    return {open,close,setOffset};
  }
  return {create,locate};
})();
