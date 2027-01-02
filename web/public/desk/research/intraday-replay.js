"use strict";

// Browsing exposes both sides of a location. Replay exposes only the closed prefix.
const intradayStudy=(()=>{
  const frames={"10s":10,"1m":60,"5m":300,"15m":900,"30m":1800,"1h":3600};
  // Bound only the working set of native candles. The zoom extent is the
  // entire report, independent of its duration and the selected interval.
  const detailBuffer=12*360;
  function viewWindow(spec,view,pixels){
    const native=spec.step,limit=Math.max(480,Math.min(1080,Math.floor(pixels*.9)));
    const levels=[60,300,900,1800,3600,7200,14400,28800,43200,86400,172800,345600,604800,1209600];
    const need=view.width/limit;
    const step=spec.expected<=1500||need<=native?native:
      levels.find(n=>n>=need&&n%native===0)??levels.at(-1);
    // Round to UTC buckets for stable candles while panning. Pad both
    // sides so the pointer can move without triggering another request.
    const pad=Math.max(view.width*.36,step*32);
    // Align wide overviews to archive blocks, so an odd starting minute
    // doesn't force a minute-by-minute read of several years of history.
    // readWindow clips the first and last block to the actual report.
    const unit=step>=3600?3600:step>=300?300:step;
    const first=step>native?Math.floor(spec.start/unit)*unit:spec.start;
    const start=Math.max(first,Math.floor((view.start-pad)/step)*step);
    const end=Math.min(spec.end,Math.ceil((view.start+view.width+pad)/step)*step);
    return {...spec,start,end,step,expected:Math.ceil((end-start)/step)};
  }
  // An archive read can still be running when the service returns a busy
  // response. Give that cached read time to finish before retrying.
  async function readArchive(url,signal,archive){
    let response;
    for(const delay of [0,250,650]){
      if(delay)await new Promise(resolve=>setTimeout(resolve,delay));
      checkAbort(signal);
      try{
        response=await QuantDesk.request(url,{signal,archive,cache:"no-store"});
        if(response.status!==503)break;
      }catch(error){
        if(signal?.aborted||!(error instanceof TypeError))throw error;
      }
    }
    return response;
  }
  function createOverviewReader(){
    const cache=new Map();
    return async function(part,signal){
      const {symbol,exchange,interval,start,end,step}=part;
      const url=new URLSearchParams({exchange,symbol,interval,start,end,step}).toString();
      const query=(part.archive||QuantDesk.selected())+"/"+url;
      checkAbort(signal);
      if(cache.has(query)){
        const rows=cache.get(query);
        cache.delete(query);cache.set(query,rows);
        return rows;
      }
      const response=await readArchive("/api/terminal/overview?"+url,signal,part.archive);
      if(!response?.ok)throw new Error("无法加载区间概览，请稍后重试");
      const data=await response.json();
      checkAbort(signal);
      if(data?.exchange!==exchange||data.symbol!==symbol||data.interval!==interval||
        !QuantDesk.matches(data,part.archive)||data.stale!==false||data.forming!==false||
        data.start!==start||data.end!==end||data.step!==step||!Array.isArray(data.bars)||
        data.bars.length>part.expected)throw new Error("区间行情与请求不匹配");
      let prior=start-step;
      for(const b of data.bars){
        if(!b||!Number.isSafeInteger(b.ts)||b.ts<start||b.ts>=end||b.ts<=prior||(b.ts-start)%step||
          ![b.open,b.high,b.low,b.close,b.volume].every(Number.isFinite)||b.volume<0||b.low<=0||
          b.high<Math.max(b.open,b.close)||b.low>Math.min(b.open,b.close))
          throw new Error("区间行情的时间或价格异常");
        prior=b.ts;
      }
      if(!data.bars.length&&!part.partial)throw new Error("该区间缺少可用的已收盘行情");
      if(data.bars.length===part.expected){
        cache.set(query,data.bars);
        if(cache.size>8)cache.delete(cache.keys().next().value);
      }
      return data.bars;
    };
  }
  const day=(ts,offset)=>new Date((ts+offset)*1000).toISOString().slice(0,10);
  const time=(ts,offset,seconds=false)=>new Date((ts+offset)*1000).toISOString().slice(11,seconds?19:16);
  function session(date,interval,offset,now){
    const step=frames[interval],midnight=Date.parse(date+"T00:00:00Z")/1000-offset;
    const archive=QuantDesk.archive();
    const first=archive?archive.from-archive.interval_secs:earliestDate();
    if(!Object.hasOwn(frames,interval)||!Number.isSafeInteger(midnight)||day(midnight,offset)!==date||midnight+86400<=first||midnight>now)
      throw new Error("请选择行情范围内的日期。");
    const start=Math.ceil(Math.max(midnight,first)/step)*step;
    const end=Math.min(midnight+86400,Math.floor(now/step)*step);
    if(end<=start)throw new Error("当日尚无已收盘 K 线，请选择更小周期或前一天。");
    return {date,interval,offset,step,start,end,expected:(end-start)/step};
  }
  function timeline(period,interval,offset,now){
    // Keep the UTC candle grid for paging, indicators and the replay slider.
    // Only the intersection with the report contributes prices or executions.
    const step=frames[interval],base=Math.min(step,60);
    const startAt=Math.ceil(Math.max(period.start,0)/base)*base;
    const endAt=Math.floor(Math.min(period.end,now)/base)*base;
    if(!(endAt>startAt))throw new Error("这个区间没有完整的 K 线，请切换到更小周期。");
    const start=Math.floor(startAt/step)*step,end=Math.ceil(endAt/step)*step;
    return {interval,offset,start,end,startAt,endAt,step,archive:period.archive,sample:period.sample,continuous:true,expected:(end-start)/step};
  }
  // A jump is independent of the length of the trade or the report.
  function windowAt(spec,until,append=false){
    const {step}=spec;
    const start=append?until:Math.max(spec.start,Math.min(until-150*step,spec.end-360*step));
    const end=Math.min(spec.end,start+360*step);
    return {...spec,start,end,expected:(end-start)/step};
  }
  function candles(query,signal,archive){
    const url="/api/terminal/candles?"+query;
    return query.get("interval")==="10s"?readArchive(url,signal,archive):QuantDesk.request(url,{signal,archive,cache:"no-store"});
  }
  function checkAbort(signal){
    if(signal?.aborted)throw signal.reason??Object.assign(new Error("已取消加载"),{name:"AbortError"});
  }
  async function readDay(request,signal,progress,read=candles){
    const {exchange,symbol,interval,start,end,step,expected}=request;
    if(interval==="10s"&&exchange!=="gate"&&!request.archive&&QuantDesk.network()==="mainnet")throw new Error("所选平台的公开历史没有 10 秒 K 线，请选择 1 分钟或打开含 10 秒数据的归档。");
    const rows=new Map();
    let before=end;
    for(let page=0;before>start;page++){
      checkAbort(signal);
      if(page>=Math.max(20,Math.ceil(expected/180)))throw new Error("历史分页未完成，请重试或选择更大周期。");
      const query=new URLSearchParams({exchange,symbol,interval,before});
      if(interval==="10s")query.set("after",Math.max(earliestDate(),start));
      const response=await read(query,signal,request.archive);
      checkAbort(signal);
      if(!response?.ok)throw new Error(!response||response.status===503?
        "历史行情暂不可用。可稍后重新加载，或改选 5 分钟周期。":"读取历史 K 线失败，请核对合约和日期。");
      const data=await response.json();
      checkAbort(signal);
      if(!data||!exchange||data.exchange!==exchange||data.symbol!==symbol||data.interval!==interval||!QuantDesk.matches(data,request.archive)||
         data.forming!==false||data.stale!==false||!Array.isArray(data.bars)||typeof data.has_more!=="boolean")
        throw new Error("历史行情标识或状态不符，请重新加载。");
      // A whole 5-hour page may be missing. Use its advertised boundary
      // even when its first available candle is later or there are no bars.
      const paged=interval==="10s"&&data.start!=null;
      if(paged&&(!Number.isSafeInteger(data.start)||data.start%step||data.start<start||
        data.start>=before||data.end!==before||data.step!==step))
        throw new Error("10 秒行情分页范围异常，请重新加载。");
      let earliest=paged?data.start:before;
      for(const b of data.bars){
        if(!b||!Number.isSafeInteger(b.ts)||b.ts%step||b.ts>=before||(paged&&b.ts<data.start)||
           ![b.open,b.high,b.low,b.close,b.volume].every(Number.isFinite)||
           b.low<=0||b.volume<0||b.high<Math.max(b.open,b.close)||b.low>Math.min(b.open,b.close))
          throw new Error("K 线时间或价格异常，已停止加载。");
        earliest=Math.min(earliest,b.ts);
        if(b.ts<start)continue;
        const previous=rows.get(b.ts);
        if(previous&&["open","high","low","close","volume"].some(k=>previous[k]!==b[k]))
          throw new Error("同一时刻的行情不一致，请重新加载。");
        rows.set(b.ts,b);
      }
      progress(rows.size,expected);
      if(!data.has_more)break;
      if(earliest>=before)throw new Error("历史分页没有返回更早的 K 线。");
      before=earliest;
    }
    if(!rows.size&&!request.continuous)throw new Error("所选日期没有可用的已收盘行情，请更换日期或周期。");
    return Array.from(rows.values()).sort((a,b)=>a.ts-b.ts);
  }
  // Cache only complete closed windows. Each in-flight read owns its signal.
  function createCandleCache(read=candles){
    const windows=new Set(),maxBars=12000,maxWindows=32;
    let count=0;
    function remove(item){
      windows.delete(item);
      count-=item.bars.length;
    }
    return async function(request,signal,progress=()=>{}){
      checkAbort(signal);
      const {exchange,symbol,interval,step,start,end,expected}=request;
      const cacheable=step===frames[interval]&&Number.isSafeInteger(step)&&
        Number.isSafeInteger(start)&&Number.isSafeInteger(end)&&start%step===0&&end%step===0&&
        end<=Date.now()/1000&&expected===(end-start)/step&&expected>0&&expected<=maxBars;
      const matches=item=>item.archive===request.archive&&item.exchange===exchange&&item.symbol===symbol&&
        item.interval===interval&&item.step===step;
      if(cacheable){
        for(const item of windows){
          if(!matches(item)||item.start>start||item.end<end)continue;
          windows.delete(item);
          windows.add(item);
          progress(expected,expected);
          checkAbort(signal);
          const offset=(start-item.start)/step;
          return item.bars.slice(offset,offset+expected).map(b=>({...b}));
        }
      }
      const bars=await readDay(request,signal,progress,read);
      checkAbort(signal);
      if(cacheable&&bars.length===expected&&bars.every((b,i)=>b.ts===start+i*step)){
        for(const item of windows){
          if(matches(item)&&item.start>=start&&item.end<=end)remove(item);
        }
        windows.add({exchange,symbol,interval,step,start,end,archive:request.archive,bars:bars.map(b=>({...b}))});
        count+=bars.length;
        while(count>maxBars||windows.size>maxWindows)remove(windows.values().next().value);
      }
      return bars;
    };
  }
  // Start at the first known close. In low mode the low is measured against
  // a PREVIOUS close, so no intrabar ordering of the high and low is assumed.
  function study(bars,step,from=0,to=bars.length-1,low=false,live=null){
    // Only the last 5m candle can still change. Revisit it from the same
    // closed prefix on every sample so a provisional high cannot persist.
    const prior=live?.low===low?live:null;
    const episodes=prior?.closed.slice()??[],depths=prior?.depths??[],ma=prior?.ma??[];
    let {peak,active=null,sum=0,run=0,gaps=0}=prior||{};
    if(active){active={...active};episodes.push(active);}
    for(let i=prior?.index??0;i<bars.length;i++){
      if(live&&i===bars.length-1){
        Object.assign(live,{low,index:i,depths,ma,peak,active:active&&{...active},sum,run,gaps,
          closed:active?episodes.slice(0,-1):episodes.slice()});
      }
      const b=bars[i],gap=i>0&&b.ts-bars[i-1].ts!==step;
      if(gap){sum=0;run=0;}
      sum+=b.close;
      if(++run>20)sum-=bars[i-20].close;
      if(run>=20)ma[i]=sum/20;
      if(i<from||i>to)continue;
      if(i===from||gap){
        if(active){active.interrupted=true;active.last=i-1;}
        if(i!==from)gaps++;
        peak=i;active=null;depths[i]=0;
        continue;
      }
      const level=bars[peak].close,price=low?b.low:b.close;
      const depth=depths[i]=Math.max(0,(level-price)/level*100);
      if(depth>0){
        if(!active){
          active={peak,trough:i,depth,price,recovery:null,interrupted:false};
          episodes.push(active);
        }else if(depth>active.depth)Object.assign(active,{trough:i,depth,price});
      }
      if(b.close>=level){
        if(active)active.recovery=i;
        active=null;peak=i;
      }
    }
    const current=peak===undefined?null:100*(bars[peak].close-bars[to].close)/bars[peak].close;
    episodes.sort((a,b)=>b.depth-a.depth||a.peak-b.peak);
    return {episodes,depths,current,ma,gaps,from,to};
  }
  function fibonacci(a,b){
    return [0,23.6,38.2,50,61.8,78.6,100].map((percent,i)=>({
      percent,price:b.price+(a.price-b.price)*percent/100,
      color:["#b5c2be","#f29490","#edbd79","#c6da83","#65d6ae","#86baf5","#b5c2be"][i]
    }));
  }
  function prefix(bars,step,until){
    if(!Number.isFinite(until))return 0;
    let lo=0,hi=bars.length;
    while(lo<hi){
      const mid=(lo+hi)>>1;
      if(bars[mid].ts+step<=until)lo=mid+1;else hi=mid;
    }
    return lo;
  }
  // Keep the report's original indices. A closing observation stamped at
  // 10:05 belongs to the 10:00 five-minute bar; a new fill at 10:05 does not.
  function indexFills(fills){
    const actions={open:"开",add:"加",reduce:"减",close:"平"},indexed=[];
    fills.forEach((fill,index)=>{
      if(!fill||!Number.isFinite(fill.ts)||!Number.isFinite(fill.price)||fill.price<=0||
        !Object.hasOwn(actions,fill.action)||!["long","short"].includes(fill.side))return;
      const long=fill.side==="long",entry=fill.action==="open"||fill.action==="add";
      const ts=fill.at_close===true?fill.ts-.001:fill.ts;
      indexed.push({index,ts,fill,buy:long===entry,label:actions[fill.action]+(long?"多":"空")});
    });
    return indexed.sort((a,b)=>a.ts-b.ts||a.index-b.index);
  }
  // Keep the candle order from indexFills, including close observations just
  // before a same-second re-entry. An ID may be reused after a position ends.
  function groupFills(indexed){
    const groups=[],active={long:new Map(),short:new Map()};
    for(const row of indexed){
      const {trade_id:id,side,action}=row.fill,positions=active[side];
      const valid=typeof id==="string"?!!id.trim():Number.isSafeInteger(id)&&id>0;
      let group=action==="open"?null:positions.get(id);
      if(!group){
        group=[];groups.push(group);
        // An add can start an independent factor sub-lot. An orphaned
        // reduction/exit or a missing ID must remain a standalone fill.
        if(valid&&(action==="open"||action==="add"))positions.set(id,group);
      }
      group.push(row);
      if(action==="close")positions.delete(id);
    }
    return groups;
  }
  function positionFills(indexed,index){
    return groupFills(indexed).find(group=>group.some(row=>row.index===index))||[];
  }
  // Map only to actual bars in the played prefix. Never snap an order in a
  // data gap to a neighbouring candle. Binary search avoids scanning years
  // of prior fills on every replay tick.
  function playedFills(indexed,bars,step,until=Infinity,from=-Infinity){
    if(!indexed.length||!bars.length)return [];
    const start=Math.max(from,bars[0].ts),end=Math.min(until,bars.at(-1).ts+step),rows=[];
    let lo=0,hi=indexed.length;
    while(lo<hi){
      const mid=(lo+hi)>>1;
      if(indexed[mid].ts<start)lo=mid+1;else hi=mid;
    }
    let bar=0;
    for(let i=lo;i<indexed.length&&indexed[i].ts<end;i++){
      const order=indexed[i];
      while(bars[bar].ts+step<=order.ts)bar++;
      if(bars[bar].ts<=order.ts&&order.fill.ts<=bars[bar].ts+step)rows.push({...order,bar});
    }
    return rows;
  }
  function orderGroups(rows,dx,selected){
    const groups=[],last={};
    for(const row of rows){
      const {buy,bar}=row;
      let group=last[buy];
      if(!group||(bar-group.first)*dx>=16){
        group=last[buy]={first:bar,main:row,rows:[]};
        groups.push(group);
      }
      group.rows.push(row);
      if(row.index===selected)group.main=row;
    }
    return groups;
  }
  return {frames,day,time,session,timeline,detailBuffer,viewWindow,createOverviewReader,windowAt,readDay,createCandleCache,study,fibonacci,prefix,indexFills,groupFills,positionFills,playedFills,orderGroups};
})();

// One workspace per research page. Mount lazily so visiting a report does not
// start any market requests. A normal tab change preserves the chart and clock.
window.GateIntraday=(()=>{
  const empty=[];
  let workspace,period=null,orders={fills:empty,indexed:empty,visible:false};
  const api={
    open(entry){
      workspace??=createIntradayReplay();
      workspace.open(entry);
    },
    latest(market){
      workspace??=createIntradayReplay();
      workspace.latest(market);
    },
    beginPreview(){workspace?.beginPreview();},
    preview(data,follow=true){
      workspace??=createIntradayReplay();
      return workspace.preview(data,follow);
    },
    followPreview(){workspace?.followPreview();},
    endPreview(restore=false){return workspace?.endPreview(restore)??false;},
    close(){workspace?.close();},
    pause(){workspace?.pause();},
    setPeriod(value){
      period=value;
      workspace?.syncPeriod();
    },
    setOrders(data){
      const fills=Array.isArray(data?.fills)?data.fills:empty;
      const symbol=data?.symbol,exchange=data?.exchange,visible=!!data&&data.visible!==false;
      const changed=orders.fills!==fills||orders.symbol!==symbol||orders.exchange!==exchange;
      if(!changed&&orders.visible===visible)return;
      const indexed=changed?intradayStudy.indexFills(fills):orders.indexed;
      orders={fills,indexed,symbol,exchange,visible};
      workspace?.updateOrders(changed);
    },
    focusOrder(index,position,options){return workspace?.focusOrder(index,false,position,options)??false;},
    onChange:null,
    onRange:null,
    onMarket:null
  };
  return api;

  function createIntradayReplay(){
    const {frames,day,time,session,timeline,detailBuffer,viewWindow,createOverviewReader,windowAt,readDay,study,fibonacci,prefix,playedFills,orderGroups}=intradayStudy;
    const readCached=intradayStudy.createCandleCache(),readOverview=createOverviewReader();
    // Read at most two partial boundary candles at minute resolution. The
    // middle keeps the regular interval and its closed-window cache. Never
    // use the full high, low or close from outside the selected report.
    async function readWindow(part,signal,progress=()=>{},cached=browse){
      const {start,end,startAt,endAt,step,interval}=part;
      const aggregate=step>frames[interval];
      const read=aggregate?readOverview:cached?readCached:readDay;
      if(!part.continuous||start>=startAt&&end<=endAt)
        return read(part,signal,progress);
      const rows=[];
      const edge=async(left,right)=>{
        let begin=Math.max(left,startAt);
        const stop=Math.min(right,endAt),pieces=[];
        if(begin>=stop)return;
        // Overview requests must begin on a minute. Fetch at most five
        // native candles if the first timestamp is partway into that minute.
        if(begin%60){
          const end=Math.min(stop,Math.ceil(begin/60)*60),expected=(end-begin)/10;
          const bars=await readCached({...part,interval:"10s",step:10,start:begin,end,expected},signal);
          if(bars.length!==expected)return;
          pieces.push(...bars);begin=end;
        }
        if(begin<stop){
          const interval=Object.keys(frames).find(k=>frames[k]===(part.sample||0))||(stop%60?"10s":"1m");
          const tail=await readOverview({...part,interval,start:begin,end:stop,step:stop-begin,expected:1,partial:true},signal);
          if(!tail.length)return;
          pieces.push(...tail);
        }
        rows.push({ts:left,open:pieces[0].open,high:Math.max(...pieces.map(b=>b.high)),
          low:Math.min(...pieces.map(b=>b.low)),close:pieces.at(-1).close,
          volume:pieces.reduce((sum,b)=>sum+b.volume,0)});
        progress(rows.length,part.expected);
      };
      const first=start<startAt?Math.min(start+step,end):start;
      const last=end>endAt?Math.max(first,start+Math.floor((endAt-start)/step)*step):end;
      if(first>start)await edge(start,first);
      if(first<last){
        const body={...part,start:first,end:last,expected:Math.ceil((last-first)/step)};
        rows.push(...await read(body,signal,n=>progress(rows.length+n,part.expected)));
      }
      if(last<end)await edge(last,end);
      return rows;
    }
    const root=document.getElementById("view-replay"),ui={};
    for(const node of root.querySelectorAll("[id^=ir-]"))ui[node.id.slice(3)]=node;
    const beijing=8*3600;
    if(!["0","8"].includes(ui.zone.value))ui.zone.value="8";
    const now=()=>QuantDesk.archive()?.to??Math.floor(Date.now()/1000),offset=()=>Number(ui.zone.value)*3600;
    const clamp=(v,min,max)=>Math.max(min,Math.min(max,v));
    const duration=seconds=>{
      const h=Math.floor(seconds/3600),m=Math.floor(seconds/60)%60,s=seconds%60;
      return (h?h+"时":"")+(m?m+"分":"")+(s?s+"秒":"")||"0分";
    };
    const el=(tag,text,css)=>{
      const node=document.createElement(tag);
      if(text!==undefined)node.textContent=text;
      if(css)node.className=css;
      return node;
    };
    const formats=new Map();
    function price(value){
      const n=Math.abs(value);
      if(n>0&&n<1e-11)return value.toExponential(4);
      const digits=n===0||n>=100?2:n>=1?4:Math.min(14,3-Math.floor(Math.log10(n)));
      if(!formats.has(digits))formats.set(digits,new Intl.NumberFormat("en-US",{
        minimumFractionDigits:digits,maximumFractionDigits:digits
      }));
      return formats.get(digits).format(value);
    }
    const change=n=>(n>0?"+":"")+n.toFixed(2)+"%";
    const percent=n=>n==null?"—":(n>0?"−":"")+n.toFixed(2)+"%";
    const actualStart=spec=>spec.startAt??spec.start;
    const actualEnd=spec=>spec.endAt??spec.end;
    const barOpen=i=>Math.max(actualStart(feed),bars[i].ts);
    const stamp=i=>(feed.continuous||feed.multiDay?day(barOpen(i),feed.offset).slice(overview()?0:5)+" ":"")+
      time(barOpen(i),feed.offset,barStep()<60||barOpen(i)%60!==0);
    const pressed=(node,set)=>node.setAttribute("aria-pressed",String(set));
    const replayFrames={...frames,"4h":14400,"1d":86400};
    const frameButtons=Array.from(ui.frames.children);
    let active=false,feed=null,flight=null,interval="5m",allBars=[],bars=[],dayKey="";
    let continuous=false,browse=false,buffer=null,ahead=null,waiting=false,scrub=null,studyPending=false;
    let catalogRequest=null,catalogExchange="",loadedMarket=null;
    let playing=false,timer=null,origin=1,originTime=null,clock=null,mode="",range=null,anchors=[],first=null;
    let analysis=null,filtered=[],selected=null,focus=null,showMA=true;
    let plot=null,left=0,span=100,hover=null,drag=null,paintRequest=0;
    let requested=null,status="closed",played=[],orderHits=[],selectedOrder=null;
    let historyRequest=null,fitAll=false,listReview=false,indices=empty,orderWindow=null;
    let savedMarket=null,previousChart=null,liveStudy=null,previewFit=false;
    const ctx=ui.chart.getContext("2d");
    let pendingView=null,readingView=null,zoomTimer=null;
    const barStep=()=>buffer?.step??feed?.step;
    const overview=()=>!!feed&&barStep()>feed.step;
    const scaleName=step=>step<60?step+"秒":step%86400===0?step/86400+"天":step%3600===0?step/3600+"小时":step/60+"分";
    function syncFrames(){
      const archive=QuantDesk.archive(),sample=continuous&&period?.archive?period.sample:archive?.interval_secs;
      const seconds=ui.venue.value==="gate"||QuantDesk.network()!=="mainnet"||!!(continuous&&period?.archive);
      ui.venue.disabled=!!archive;ui.symbol.readOnly=!!archive;
      if(sample&&frames[interval]%sample!==0){
        interval=Object.keys(frames).find(key=>frames[key]%sample===0)||interval;
      }
      if(!seconds&&interval==="10s")interval="1m";
      for(const btn of frameButtons){
        btn.hidden=!frames[btn.value];
        btn.disabled=btn.hidden||(!seconds&&btn.value==="10s")||!!sample&&frames[btn.value]%sample!==0;
        pressed(btn,btn.value===interval);
      }
    }
    const instruments=["pick","range","fib","clear","out","in","fit","progress","back","play","next","reset","time","end"];
    const replayControls=["venue","symbol","reload","date","zone","yesterday","tomorrow","speed","pick","progress",
      "back","play","next","reset","time","end","begin","browse","single","whole"];
    function notify(focusedByChart=false){
      const source=feed??requested;
      if(!source||!api.onChange)return;
      const ready=status==="ready";
      const start=actualStart(source),end=actualEnd(source);
      api.onChange({...source,start,end,status,browse:browse||!!source.live,displayStep:barStep(),until:ready?clamp(clock,start,end):null,
        windowStart:buffer?Math.max(buffer.start,start):undefined,playing,
        message:status==="error"?ui.empty.textContent:"",
        indices:ready?indices:empty,selected:ready?selectedOrder:null,
        visible:orders.visible,focusedByChart});
    }
    function firstOrderAt(rows,bar){
      let lo=0,hi=rows.length;
      while(lo<hi){
        const mid=(lo+hi)>>1;
        if(rows[mid].bar<bar)lo=mid+1;else hi=mid;
      }
      return lo;
    }
    function updateOrders(changed){
      if(changed&&feed?.preview&&selectedOrder!=null){
        // A new snapshot may append an exit. Never transfer the user's
        // selection to an unrelated fill merely because its index matches.
        const old=played.find(row=>row.index===selectedOrder)?.fill,next=orders.fills[selectedOrder];
        if(!old||!next||["trade_id","ts","side","action","price","qty"].some(k=>old[k]!==next[k]))selectedOrder=null;
      }else if(changed)selectedOrder=null;
      if(!orders.visible)selectedOrder=null;
      orderHits=[];
      if(changed){orderWindow=null;markerCache=null;}
      if(!active){
        orderCard(null);
        ctx.clearRect(0,0,ui.chart.width,ui.chart.height);
        return;
      }
      // Map executions once per immutable buffer. Only the prefix that
      // has reached the current candle is published to the chart and list.
      if(orderWindow?.bars!==allBars){
        const rows=feed&&feed.symbol===orders.symbol&&feed.exchange===orders.exchange?
          playedFills(orders.indexed,allBars,barStep(),Math.min(buffer.end,actualEnd(feed)),actualStart(feed)):empty;
        orderWindow={bars:allBars,rows,count:-1};
      }
      const rows=orderWindow.rows;
      const count=browse?rows.length:firstOrderAt(rows,bars.length);
      if(orderWindow.count!==count){
        orderWindow.count=count;
        played=count===rows.length?rows:rows.slice(0,count);
        if(indices.length!==count||played.some((row,i)=>row.index!==indices[i]))
          indices=played.map(row=>row.index);
        if(selectedOrder!=null&&!indices.includes(selectedOrder))selectedOrder=null;
      }
      notify();paint();
    }
    function focusOrder(index,byChart=false,position=null,{silent=false}={}){
      if(!active||status!=="ready")return false;
      const target=played.find(row=>row.index===index);
      if(!target||position&&!position.includes(index))return false;
      pinHead();
      if(feed.preview){feed.following=false;previewFit=false;updateStatus();}
      pause();tool();hover=null;
      orders.visible=true;selectedOrder=index;
      listReview=silent;
      if(!byChart){
        left=panLeft(target.bar+.5-span/2);
        if(overview()||feed.preview){
          // At the report boundary, keep the marker in view without
          // displacing half the overview with empty space.
          if(buffer.start<=feed.start)left=Math.max(-span*.04,left);
          if(buffer.end===feed.end)left=Math.min(bars.length-span*.96,left);
          if(buffer.start<=feed.start&&buffer.end===feed.end&&span>=bars.length)
            left=(bars.length-span)/2;
        }
        if(browse){
          cancelHistory();
          setClock((Math.floor(target.ts/feed.step)+1)*feed.step);
          updateClock();
          ensureViewport();
        }
      }
      notify(byChart);paint();
      return true;
    }
    function pause(){
      const wasPlaying=playing;
      playing=false;
      if(waiting){ahead?.request.abort();ahead=null;waiting=false;}
      clearTimeout(scrub);scrub=null;
      clearTimeout(timer);
      pressed(ui.play,false);
      ui.play.setAttribute("aria-label","播放");
      if(studyPending&&!browse)render();
      updateStatus();
      if(active&&wasPlaying)notify();
    }
    const atEnd=()=>feed?.live||(feed?.continuous?clock>=feed.end:bars.length===allBars.length);
    function updateStatus(){
      if(feed?.live){
        liveButton();
        ui.state.textContent=(feed.following?"跟随最新":"自由浏览")+(feed.asOf?" · "+time(feed.asOf,feed.offset,true):"");
        return;
      }
      if(feed?.preview){
        liveButton();
        const stamp=day(feed.end,feed.offset).slice(5)+" "+time(feed.end,feed.offset,true);
        ui.state.textContent=(feed.following?"跟随回测":"自由浏览")+" · 已模拟至 "+stamp+" 北京时间";
        return;
      }
      ui.state.textContent=!feed?"":browse?"全区间 · 拖动浏览":waiting?"正在读取下一段行情…":playing?"正在回放":atEnd()?"已到末尾":
        "已暂停 · 空格播放 · ← → 逐根";
    }
    function tool(next=""){
      if(next)pause();
      mode=next;first=null;drag=null;
      if(ui.chart.style)ui.chart.style.cursor="";
      for(const name of ["pick","range","fib"])pressed(ui[name],name===mode);
      ui.chart.dataset.mode=mode;
      hint();paint();
    }
    function hint(){
      const msg={pick:"点选回放起点",range:first?"点选另一根 K 线":api.onRange?"拖选或点选两根 K 线回测":"点选区间起点",
        fib:first?"点选第二个高低点":"点选第一个高低点"}[mode];
      ui.hint.hidden=!msg;
      ui.hint.textContent=msg?msg+" · Esc 取消":"";
    }
    function resetStudy(){
      selected=null;anchors=[];range=null;hover=null;tool();
    }
    function currentDay(){return day(now(),offset());}
    function syncPeriod(){
      if(feed?.preview){
        ui.session.hidden=true;
        ui.fit.setAttribute("aria-description","适配连续回测区间");
        return;
      }
      if(!period&&continuous){
        continuous=browse=false;
        if(active)load(clock);
        else{abort();feed=null;allBars=[];bars=[];}
      }
      ui.session.hidden=!period;
      if(!continuous)browse=false;
      pressed(ui.browse,browse);pressed(ui.whole,continuous&&!browse);pressed(ui.single,!continuous&&!feed?.multiDay);
      ui.begin.hidden=!continuous;
      ui.fit.setAttribute("aria-description",browse?"适配全部回测区间，放大自动加载细节":"适配已播放区间");
      ui.progress.setAttribute("aria-label",browse?"浏览位置":"回放进度");
      ui.end.setAttribute("aria-label",feed?.live?"回到最新":continuous?"到区间末尾":"看全天");
      ui.end.title=feed?.live?"跟随盘中行情 (End)":continuous?"跳到回测区间末尾 (End)":"显示当日全部已收盘 K 线 (End)";
      if(period){
        const fmt=ts=>day(ts,offset())+" "+time(ts,offset(),interval==="10s"||ts%60!==0);
        const compact=ts=>fmt(ts).slice(5);
        ui.dates.textContent=day(period.start,offset()).slice(0,4)===day(period.end,offset()).slice(0,4)?
          compact(period.start)+" → "+compact(period.end):fmt(period.start)+" → "+fmt(period.end);
        ui.dates.title=fmt(period.start)+" → "+fmt(period.end)+" · "+(period.archive?"回测归档 · "+period.sample+" 秒采样 · ":"")+"报告实际区间 · 结束时刻不含在内 · "+(offset()?"UTC+8":"UTC");
      }else ui.dates.textContent="";
    }
    function calendar(){
      const archive=QuantDesk.archive();
      ui.date.min=continuous?day(period.start,offset()):archive?day(archive.from-archive.interval_secs,offset()):day(earliestDate(),offset());
      ui.date.max=continuous?day(Math.min(period.end,now())-1,offset()):archive?day(archive.to-1,offset()):currentDay();
      ui.yesterday.disabled=ui.date.value<=ui.date.min;
      ui.tomorrow.disabled=ui.date.value>=ui.date.max;
    }
    function abort(){
      stopHead();
      flight?.abort();flight=null;
      cancelHistory();
      ahead?.request.abort();ahead=null;waiting=false;
      clearTimeout(scrub);scrub=null;
      pause();drag=null;
    }
    // The symbol list is a suggestion only. A catalog failure must not block
    // direct entry of a valid symbol or a report's deep link.
    async function catalog(){
      const exchange=ui.venue.value;
      if(exchange===catalogExchange)return;
      catalogRequest?.abort();
      const request=catalogRequest=new AbortController();
      catalogExchange=exchange;
      const list=ui["symbol-catalog"];
      list.replaceChildren();
      try{
        const response=await QuantDesk.request("/api/symbols?"+new URLSearchParams({exchange}),
          {signal:request.signal,cache:"no-store",credentials:"omit"});
        const data=response.ok?await response.json():null;
        if(catalogRequest!==request||ui.venue.value!==exchange)return;
        if(data?.exchange!==exchange||!Array.isArray(data.symbols))return;
        const symbols=data.symbols.filter(s=>typeof s==="string"&&s.endsWith("_USDT"));
        list.replaceChildren(...symbols.map(value=>Object.assign(el("option"),{value})));
        if(data.fallback)catalogExchange="";
      }catch{
        // The user can still type the contract and retry on the next focus.
      }finally{
        if(catalogRequest===request){
          catalogRequest=null;
          if(!list.children.length)catalogExchange="";
        }
      }
    }
    function coverage(){
      if(feed.live){
        const pending=bars[allBars.length];
        const gap=pending&&pending.ts>feed.end;
        ui.coverage.classList.toggle("ir-warning",!!gap||!!feed.historyError);
        ui.coverage.classList.remove("ir-aggregate");
        if(feed.historyError){
          ui.coverage.textContent=allBars.length+" 根已收盘 · 历史暂未更新";
          ui.coverage.title=feed.historyError;
          return;
        }
        ui.coverage.title=oldest?"已到可用历史起点":"向左拖动读取更早行情。回撤仅使用已收盘的 K 线。";
        ui.coverage.textContent=allBars.length+" 根已收盘"+(pending?(gap?" · 补读中":" · 形成中"):"");
        return;
      }
      const missing=buffer.expected-allBars.length;
      const compact=columnStride>1?scaleName(columnStride*feed.step)+"聚合":"";
      ui.coverage.classList.toggle("ir-aggregate",overview()||!!compact);
      ui.coverage.classList.toggle("ir-warning",missing>0);
      ui.coverage.title=compact?"缩小时合并显示 K 线和成交量。读数、均线与回撤按原始 "+scaleName(feed.step)+"数据计算。":
        buffer.start<actualStart(feed)||buffer.end>actualEnd(feed)?"首尾 K 线仅统计报告区间内的行情。":"";
      if(feed.preview){
        ui.coverage.textContent="回测至 "+day(feed.end,feed.offset).slice(5)+" "+time(feed.end,feed.offset,true)+
          " · "+(compact||scaleName(feed.step))+(feed.end%feed.step?" · 形成中":"");
        return;
      }
      ui.coverage.textContent=overview()?
        (buffer.start<=feed.start&&buffer.end===feed.end?"全区间 · ":"")+scaleName(barStep())+"聚合"+(missing?" · 缺 "+missing+" 根":""):
        missing?"缺 "+missing+" 根 · 缺口处分段计算":
        fitAll?"加载中 · "+allBars.length+" / "+feed.expected+" 根":
        (browse&&buffer.expected===feed.expected?"全区间 · ":feed.continuous?"窗口 · ":"已收盘 · ")+allBars.length+" 根"+
        (compact?" · "+compact:"");
    }
    let channel=null,streamMode="",oldest=false;
    function liveButton(){
      if(feed?.preview){
        ui.live.hidden=false;
        pressed(ui.live,feed.following);
        ui.live.dataset.mode="replay";
        ui.live.textContent=feed.following?"暂停跟随":"跟随回测";
        ui.live.title=feed.following?"固定视角，后台继续回测":"回到最新已计算的 K 线";
        return;
      }
      ui.live.hidden=QuantDesk.network()==="archive";
      const on=!!channel&&(!feed||feed.following);
      pressed(ui.live,on);
      ui.live.dataset.mode=on?streamMode:"";
      ui.live.textContent=on?QuantLive.label(streamMode):"回到最新";
      ui.live.title=on?"跟随盘中价格，点击重新对齐最新一根 K 线":"返回当前合约的最新行情";
    }
    function stopHead(){
      channel?.stop();channel=null;streamMode="";
      liveButton();
    }
    function pinHead(){
      if(channel&&feed?.live&&feed.following){
        feed.following=false;updateStatus();notify();
      }
    }
    function moreCandles(){
      if(channel&&left<Math.max(24,span*.25)&&!oldest)channel.older();
    }
    // Keep playback, export and order matching strictly on confirmed candles.
    function freezeHead(){
      if(!feed?.live)return;
      stopHead();feed.live=feed.following=false;
      bars=allBars.slice();hover=null;
      left=panLeft(left);
      coverage();updateStatus();syncPeriod();
    }
    function displayFrame(msg){
      if(!feed?.live||!active||msg.bar.ts<feed.end)return;
      if(!allBars.length){
        // Display a valid push even when the first history request is paused.
        // No synthetic close or study is created from the tick.
        feed.asOf=msg.as_of;updateStatus();
        ui.quote.replaceChildren(el("b",time(feed.asOf,feed.offset,true)),
          el("span","现 "+price(msg.bar.close),msg.bar.close>=msg.bar.open?"ir-gain":"ir-loss"));
        return;
      }
      const last=bars.length-1;
      if(last>=allBars.length&&msg.bar.ts<bars[last].ts)return;
      bars[allBars.length]=msg.bar;
      columns=null;
      const stamp=day(msg.as_of,feed.offset);
      if(feed.date!==stamp&&document.activeElement!==ui.date){
        ui.date.value=feed.date=stamp;calendar();
      }
      if(feed.asOf!==msg.as_of){
        feed.asOf=msg.as_of;coverage();updateStatus();
      }
      if(feed.following&&!drag&&!mode)follow();
      if(left+span>=allBars.length)paint();
    }
    function liveRows(data,side){
      const initial=!allBars.length,prepend=side==="head";
      const head=bars[allBars.length];
      if(prepend)allBars=data.concat(allBars);
      else{
        allBars=allBars.concat(data);
        // A passive, unattended view stays bounded. Explicitly loaded history,
        // measured ranges and annotations are kept in place while inspecting.
        if(feed.following&&!drag&&!anchors.length&&!range&&!mode&&!hover&&allBars.length>12000){
          allBars=allBars.slice(-10000);oldest=false;
        }
      }
      bars=allBars.slice();
      feed.start=allBars[0].ts;
      feed.end=allBars.at(-1).ts+feed.step;
      if(head&&head.ts>=feed.end)bars.push(head);
      ui.progress.max=feed.expected=allBars.length;
      if(prepend)shiftReferences(data.length);
      else if(feed.following&&!drag&&!mode)follow();
      clock=feed.end;status="ready";
      coverage();render();updateOrders();
      if(initial)loadedMarket=feed;
    }
    function latest({symbol,exchange,interval:frame}={},edit=false){
      if(QuantDesk.network()==="archive"||feed?.preview)return;
      const before=loadedMarket;
      active=true;
      symbol=(symbol||ui.symbol.value||"ETH_USDT").trim().toUpperCase();
      exchange=exchange||ui.venue.value||QuantDesk.venue();
      if(channel&&feed?.exchange===exchange&&feed.symbol===symbol&&feed.interval===(frame||interval)&&
         feed.offset===offset()&&!edit)return;
      abort();continuous=browse=listReview=fitAll=false;
      if(Object.hasOwn(frames,frame))interval=frame;
      setExchange(exchange);ui.symbol.value=symbol;syncFrames();calendar();
      const market={symbol,exchange,interval};
      ui.date.value=currentDay();calendar();
      feed=buffer={...market,date:ui.date.value,step:frames[interval],offset:offset(),live:true,
        multiDay:true,following:true,expected:0,start:null,end:null};
      allBars=[];bars=[];played=[];indices=empty;orderHits=[];
      selectedOrder=orderWindow=markerCache=plot=analysis=clock=originTime=liveStudy=columns=null;
      oldest=false;origin=1;columnStride=1;left=0;
      span=clamp(Math.round(ui.chart.clientWidth/8),45,140);
      resetStudy();syncPeriod();
      for(const k of instruments)ui[k].disabled=true;
      for(const k of ["stats","list","detail","quote","count","coverage","period","note","levels"])ui[k].replaceChildren();
      ui.export.disabled=true;ui.clock.textContent="—";ui.time.value="";
      ui.empty.hidden=false;ui.empty.textContent="正在加载最近的 K 线…";
      orderCard(null);status="loading";notify();
      let published=false;
      channel=liveWindow(market,{
        history(data,side){
          feed.historyError=null;
          liveRows(data,side);
          if(!published&&edit&&(before?.symbol!==symbol||before?.exchange!==exchange))api.onMarket?.({symbol,exchange});
          published=true;
        },
        frame:displayFrame,
        status(mode){streamMode=mode;liveButton();updateStatus();},
        first(){oldest=true;coverage();},
        recovered(){if(feed.historyError){feed.historyError=null;coverage();}},
        error(message,loaded){
          if(loaded){feed.historyError=message;coverage();}
          else{status="error";ui.empty.textContent=message;notify();}
        }
      });
      liveButton();updateStatus();catalog();
    }
    ui.live.onclick=()=>{
      if(feed?.preview){
        if(!feed.following)return followPreview();
        feed.following=false;updateStatus();notify();paint();return;
      }
      if(!channel||!allBars.length)return latest({},true);
      tool();hover=selectedOrder=selected=null;listReview=false;
      feed.following=true;follow();updateStatus();notify();paint();
      if(streamMode==="stale"||feed.historyError)channel.refresh();
    };
    async function load(until,bookmark=false,resume=false,keepScale=browse){
      if(feed?.preview)return;
      abort();
      if(feed?.live)feed=null;
      const exchange=ui.venue.value,symbol=ui.symbol.value.trim().toUpperCase();
      if(continuous&&(exchange!==(period?.exchange||"gate")||symbol!==period?.symbol))continuous=false;
      syncFrames();syncPeriod();calendar();
      requested={exchange,symbol,interval,date:ui.date.value,offset:offset(),start:null,end:null};
      selectedOrder=null;played=[];orderHits=[];orderWindow=markerCache=null;
      ui.symbol.value=symbol;
      allBars=[];bars=[];plot=null;feed=buffer=null;analysis=null;filtered=[];
      columnStride=1;columns=null;ui.coverage.title="";
      resetStudy();
      for(const k of instruments)ui[k].disabled=true;
      ui.export.disabled=true;
      for(const k of ["stats","list","detail","quote","count","state","coverage","period","note","levels"])ui[k].replaceChildren();
      orderCard(null);
      ui.clock.textContent="—";ui.time.value="";
      ui.progress.max=1;ui.progress.value=1;
      ui["fib-panel"].hidden=true;
      ui.empty.hidden=false;ui.empty.textContent="正在读取已收盘 K 线…";
      ctx.clearRect(0,0,ui.chart.width,ui.chart.height);
      if(!ui.market.reportValidity()){
        ui.empty.textContent="请填写合约和有效的回放日期。";
        status="error";notify();
        return;
      }
      // Keep the same instant when comparing exchanges or switching intervals.
      const key=JSON.stringify([symbol,ui.date.value,offset()]);
      if(until===undefined)until=continuous||key===dayKey?clock:null;
      if(!continuous){
        if(bookmark)originTime=until??null;
        else if(key!==dayKey)originTime=null;
      }
      dayKey=key;clock=until;
      const request=flight=new AbortController();
      const timeout=setTimeout(()=>request.abort(),60000);
      try{
        const spec={...(continuous?timeline(period,interval,offset(),now()):session(ui.date.value,interval,offset(),now())),
          date:ui.date.value,exchange,symbol};
        const start=continuous?boundary(spec,until??spec.start+spec.step):
          until??Math.min(spec.start+8*3600,spec.end);
        const part=continuous?windowAt(spec,start):spec;
        requested=spec;status="loading";notify();
        const data=await readWindow(part,request.signal,(n,count)=>{
          if(flight===request)ui.empty.textContent="正在读取行情 · "+n+" / "+count;
        });
        if(flight!==request||!active||ui.venue.value!==exchange)return;
        feed=spec;buffer=part;allBars=data;status="ready";syncPeriod();
        ui.progress.max=continuous?spec.expected:data.length;
        coverage();
        const count=prefix(data,spec.step,start);
        origin=originTime==null?1:prefix(data,spec.step,originTime);
        if(!keepScale)span=clamp(Math.round(ui.chart.clientWidth/8),45,140);
        seek(count,start);
        if(resume&&active&&!document.hidden&&!atEnd())toggle();
        if(flight===request&&active&&feed===spec&&data.length){
          loadedMarket=spec;
          return spec;
        }
      }catch(error){
        if(flight!==request)return;
        ui.empty.textContent=request.signal.aborted?"行情请求超时，请重新加载。":error.message;
        status="error";notify();
      }finally{
        clearTimeout(timeout);
        if(flight===request)flight=null;
      }
    }
    // Only a successful user edit changes the backtest market. Report jumps,
    // chart reloads and timeframe changes share load() but never publish edits.
    async function changeMarket(){
      if(channel)return latest({},true);
      const before=loadedMarket??requested;
      const next=await load();
      if(!next||!active||feed!==next||status!=="ready")return;
      const {symbol,exchange}=next;
      if(symbol!==before?.symbol||exchange!==before?.exchange)api.onMarket?.({symbol,exchange});
    }
    // Capture the old chart before the order list attaches the new run.
    // Keep just its loaded window, never a pending request or running timer.
    function beginPreview(){
      previousChart=active&&status==="ready"&&feed&&!feed.preview&&!flight?{
        feed:{...feed},buffer,allBars,bars,period,orders,dayKey,continuous,browse,clock,origin,originTime,
        selectedOrder,selected,listReview,left,span,anchors,range,showMA,basis:ui.basis.value,min:ui.min.value
      }:null;
    }
    // Only the worker's committed candles belong to this chart. A forming
    // display candle never enters the normal chart cache or replay controls.
    const fitSpan=n=>Math.max(12,Math.ceil(n*1.04));
    const previewSpan=n=>Math.min(clamp(Math.round(ui.chart.clientWidth/8),45,140),fitSpan(n));
    function preview({symbol,exchange=ui.venue.value,start,end,bars:data,step=300,base=step,stream},auto){
      const grid=Math.floor(start/step)*step;
      const sameJob=feed?.preview&&feed.stream===stream&&feed.exchange===exchange&&feed.symbol===symbol&&actualStart(feed)===start;
      const same=sameJob&&feed.step===step;
      const priorSelection=sameJob?selectedOrder:null;
      if(sameJob)auto=feed.following;
      const anchor=sameJob&&!same&&!auto?feed.start+(left+span/2)*feed.step:null;
      if(same&&end<feed.end)return false;
      if(!symbol||!Number.isSafeInteger(step)||step<base||step%base||!Number.isSafeInteger(start)||!Number.isSafeInteger(end)||
         start>=end||!Array.isArray(data)||data.length!==Math.ceil((end-grid)/step))
        throw new Error("连续回测行情缺失或时间不连续");
      // The transport keeps closed candles immutable across delta responses.
      // A replacement snapshot must validate and rebuild its own indicators.
      let i=0;
      if(same)while(i<bars.length-1&&bars[i]===data[i])i++;
      const continuing=same&&i===bars.length-1;
      for(;i<data.length;i++){
        const b=data[i];
        if(!b||b.ts!==grid+i*step||![b.open,b.high,b.low,b.close,b.volume].every(Number.isFinite)||
          b.low<=0||b.volume<0||b.high<Math.max(b.open,b.close)||b.low>Math.min(b.open,b.close))
          throw new Error("连续回测行情缺失或时间不连续");
      }
      if(!continuing)liveStudy=null;
      active=true;
      if(!same){
        abort();
        savedMarket??={symbol:ui.symbol.value,venue:ui.venue.value,zone:ui.zone.value,date:ui.date.value,interval};
        resetStudy();orderCard(null);
        ui.symbol.value=symbol;ui.venue.value=exchange;ui.zone.value="8";
        interval=Object.keys(replayFrames).find(k=>replayFrames[k]===step);
        root.classList.toggle("ir-preview",true);
        for(const btn of frameButtons){
          const seconds=replayFrames[btn.value];
          btn.hidden=seconds>3600&&base<900;
          pressed(btn,seconds===step);
          btn.disabled=seconds<base||seconds%base!==0;
        }
        selectedOrder=null;listReview=previewFit=false;columnStride=1;
        // Start short runs at a useful scale without enabling sticky "fit
        // all". Later ticks keep the user's zoom and scroll to new closes.
        span=previewSpan(data.length);
        feed={exchange,symbol,offset:beijing,interval,step,start:grid,startAt:start,continuous:true,preview:true,following:auto,stream};
      }
      const added=data.length-bars.length;
      Object.assign(feed,{end,expected:data.length});
      buffer=feed;requested=null;status="ready";continuous=browse=true;
      bars=allBars=data;
      if(same&&orderWindow?.rows.length===orders.indexed.length)orderWindow.bars=data;
      else orderWindow=null;
      if(anchor!=null)left=previewLeft((anchor-grid)/step-span/2,span);
      else if(previewFit&&added&&!drag)fitLoaded();
      else if(!same||feed.following&&!drag&&added){
        if(feed.following&&span<45&&span>=previewSpan(bars.length-added))span=previewSpan(bars.length);
        follow();
      }
      ui.progress.max=data.length;
      ui.date.min=day(start,feed.offset);ui.date.max=day(end-1,feed.offset);
      setClock(!sameJob||feed.following?end:clock);
      syncPeriod();coverage();render();updateOrders();
      if(!same&&priorSelection!=null)focusOrder(priorSelection,false,[priorSelection],{silent:true});
      return true;
    }
    function followPreview(){
      if(!feed?.preview)return;
      tool();
      feed.following=true;
      selectedOrder=hover=null;listReview=previewFit=false;
      if(span>=bars.length)span=previewSpan(bars.length);
      follow();setClock(feed.end);updateClock();updateStatus();notify();paint();
    }
    function endPreview(restore=false){
      const prior=restore?previousChart:null;
      previousChart=null;
      if(!savedMarket)return false;
      abort();resetStudy();orderCard(null);
      for(const name of ["symbol","venue","zone","date"])ui[name].value=savedMarket[name];
      interval=savedMarket.interval;savedMarket=null;
      syncFrames();
      for(const name of replayControls)ui[name].disabled=false;
      root.classList.toggle("ir-preview",false);
      continuous=browse=listReview=false;status="closed";
      liveStudy=columns=null;previewFit=false;columnStride=1;
      ui.coverage.title="";
      feed=buffer=requested=plot=analysis=originTime=clock=selectedOrder=orderWindow=markerCache=null;
      bars=allBars=played=indices=empty;orderHits=[];dayKey="";
      liveButton();
      if(prior){
        ({feed,buffer,allBars,bars,period,orders,dayKey,continuous,browse,clock,origin,originTime,
          selectedOrder,selected,listReview,left,span,anchors,range,showMA}=prior);
        ui.basis.value=prior.basis;ui.min.value=prior.min;pressed(ui.ma,showMA);
        ui.progress.max=continuous?feed.expected:allBars.length;
        status="ready";syncPeriod();calendar();coverage();render();
        // Let the caller restore its matching order list before publishing
        // selection indices. A different report may have opened meanwhile.
        Promise.resolve().then(()=>{if(active&&feed===prior.feed)updateOrders();});
        return true;
      }
      syncPeriod();calendar();updateStatus();paint();
      return false;
    }
    function samePeriod(){
      return feed?.continuous&&period&&feed.exchange===(period.exchange||"gate")&&
        feed.symbol===period.symbol&&feed.archive===period.archive&&
        actualStart(feed)===period.start&&actualEnd(feed)===period.end;
    }
    function open(entry){
      endPreview();
      liveButton();
      if(entry?.archiveOmitted||!entry&&location.hash.startsWith("#job=")){
        abort();active=true;continuous=browse=false;
        feed=buffer=analysis=plot=null;allBars=[];bars=[];
        if(entry?.archiveOmitted){
          setExchange(entry.exchange);ui.symbol.value=entry.symbol;
        }
        requested={symbol:ui.symbol.value,exchange:ui.venue.value,interval,offset:offset()};
        ui.quote.replaceChildren();ui.coverage.textContent="";
        ui.empty.hidden=false;ui.empty.textContent=entry?.summaryOnly?
          "这里只保留历史回测汇总。按原配置重新回测后可查看图表和成交明细。":entry?.archiveOmitted?
          "精简备份未保存原始 K 线。重新导入对应行情归档后即可回放。":"正在读取报告行情…";
        status=entry?.archiveOmitted?"error":"loading";notify();paint();return;
      }
      if(!entry&&QuantDesk.network()!=="archive"&&(!ui.date.value||feed?.live)&&
         !/^#profile=.*(?:start|end)=/.test(location.hash)){
        return latest({exchange:ui.date.value?ui.venue.value:QuantDesk.venue()});
      }
      if(entry?.offset===0||entry?.offset===beijing)ui.zone.value=String(entry.offset/3600);
      active=true;
      let recentEnd;
      if(entry||!ui.date.value){
        interval=Object.hasOwn(frames,entry?.interval)?entry.interval:"5m";
        setExchange(entry?.exchange);
        ui.symbol.value=QuantDesk.archive()?.instrument.symbol||entry?.symbol||"ETH_USDT";
        if(!period&&entry?.ts==null&&entry?.until==null)recentEnd=Math.floor(now()/frames[interval])*frames[interval];
        ui.date.value=day(entry?.ts??(entry?.until?entry.until-1:recentEnd?recentEnd-1:now()-86400),offset());
        continuous=!!(period&&entry&&!entry.singleDay&&period.symbol===ui.symbol.value&&ui.venue.value===(period.exchange||"gate")&&
          entry.ts>=period.start&&entry.ts<period.end);
        syncFrames();
        browse=continuous&&!!entry.browse;
        if(continuous&&entry.startPeriod)originTime=null;
      }
      syncPeriod();calendar();
      if(entry||(!allBars.length&&!flight)){
        const until=entry?.until??(entry?.ts?entry.ts+frames[interval]:recentEnd);
        if(continuous&&samePeriod()&&feed.interval===interval&&
           feed.offset===offset()&&!entry?.startPeriod&&entry){
          moveTo(until);
        }else load(until,!!entry,false,browse&&!entry?.startPeriod);
      }else{
        if(feed)status="ready";
        updateOrders();
      }
      catalog();
    }
    function close(){
      active=false;markerCache=null;abort();tool();expand(false);
      orderCard(null);status="closed";notify();
      if(catalogRequest){
        catalogRequest.abort();catalogRequest=null;catalogExchange="";
      }
    }
    function expand(on){
      root.classList.toggle("ir-expanded",on);
      pressed(ui.expand,on);
      ui.expand.setAttribute("aria-label",on?"退出专注模式":"专注模式");
      ui.expand.setAttribute("aria-description",on?"还原图表布局 (Esc)":"展开图表，按 Esc 还原");
    }
    function follow(){
      const n=bars.length;
      if(!feed.continuous)span=Math.min(span,Math.max(24,Math.ceil(n*1.12)));
      left=feed.preview&&n<span?(n-span)/2:Math.max(0,n-span+Math.floor(span*.055));
    }
    function boundary(spec,until){
      // The report's terminal partial bar becomes observable at its own
      // cutoff. Keep the equivalent grid position internally for paging.
      if(until>=actualEnd(spec))return spec.end;
      return clamp(Math.floor(until/spec.step)*spec.step,spec.start,spec.end);
    }
    function setClock(until){
      clock=clamp(until,feed.start,feed.end);
      if(feed.continuous){
        feed.date=day(Math.max(actualStart(feed),Math.min(clock,actualEnd(feed))-1),feed.offset);
        if(ui.date.value!==feed.date){ui.date.value=feed.date;if(!feed.preview)calendar();}
      }
    }
    function updateClock(){
      const n=feed.live?allBars.length:bars.length;
      const position=feed.continuous?Math.ceil((clock-feed.start)/feed.step):n;
      const ts=feed.continuous?Math.max(actualStart(feed),feed.start+Math.max(0,position-1)*feed.step):bars[n-1]?.ts;
      const label=ts==null?"":time(ts,feed.offset,feed.step<60||ts%60!==0);
      ui.time.step=Math.min(60,feed.step);
      ui.time.value=label;
      ui.clock.textContent=feed.continuous||feed.multiDay?day(ts,feed.offset).slice(5)+" "+label:label||"—";
      ui.count.textContent=position+" / "+ui.progress.max;
      ui.progress.min=0;ui.progress.value=position;
      ui.progress.setAttribute("aria-valuetext",ui.clock.textContent+" · "+ui.count.textContent);
      for(const k of instruments)ui[k].disabled=!n&&!["progress","play","next","end","time"].includes(k);
      ui.next.disabled=atEnd();
      ui.back.disabled=feed.continuous?clock<=feed.start:n===0;
      if(feed.continuous)ui.reset.disabled=false;
      if(feed.preview)for(const name of replayControls)ui[name].disabled=true;
    }
    function seek(count,until=null){
      if(!feed)return;
      cancelHistory();
      count=clamp(count,0,allBars.length);
      const sameWindow=browse&&bars===allBars;
      bars=browse?allBars:allBars.slice(0,count);
      setClock(until??(bars.at(-1)?.ts+feed.step||feed.start));
      if(atEnd())pause();
      if(anchors.some(a=>a.index>=bars.length))anchors=[];
      if(range&&range[1]>=bars.length){range=null;selected=null;}
      hover=null;selectedOrder=null;listReview=false;
      if(mode||drag)tool();
      if(browse){
        ahead?.request.abort();ahead=null;
        span=Math.min(span,Math.ceil(feed.expected*1.04));
        // A terminal candle has no future bars to its right. Use the
        // live chart's small price margin instead of a half-empty view.
        if(atEnd())follow();
        else left=panLeft(Math.max(0,count-1)+.5-span/2);
      }else follow();
      if(sameWindow){
        // Moving the cursor in this buffer changes neither indicators nor fills.
        updateClock();updateStatus();notify();paint();
      }else{
        render();updateOrders();
      }
      if(browse)ensureViewport();
    }
    // A browse location is a proposed replay start. Only an explicit playback
    // action cuts the chart and analysis back to the closed prefix.
    function enterReplay(resume=false,delta=0){
      if(!browse)return true;
      browse=false;syncPeriod();
      if(overview()){
        // Never advance by a whole overview bucket or reveal its future close.
        const until=resume&&atEnd()?beginning():clamp(clock+delta*feed.step,feed.start,feed.end);
        load(until,false,resume);
        return false;
      }
      seek(prefix(allBars,feed.step,clock),clock);
      return true;
    }
    function locateCentre(){
      if(!browse||!bars.length)return;
      const bar=bars[clamp(Math.floor(left+span/2),0,bars.length-1)];
      const until=Math.max(bar.ts,feed.start)+feed.step;
      if(until===clock)return;
      setClock(until);
      updateClock();notify();
    }
    function moveTo(until,resume=false){
      if(!feed?.continuous||feed.preview)return;
      pause();
      const {start,end,step}=feed;
      until=boundary(feed,until);
      if(overview()){
        if(!browse)return load(until,false,resume);
        const width=span*barStep();
        const view=boundView(until-step/2-width/2,width);
        return changeView(view,{until,immediate:true});
      }
      if(until>buffer.start&&until<=buffer.end||until===start&&buffer.start===start){
        seek(prefix(allBars,step,until),until);
        if(resume&&!atEnd())toggle();
      }else{
        ui.date.value=day(Math.max(start,until-step),offset());
        load(until,false,resume);
      }
    }
    function cancelHistory(keepReading=false){
      if(!keepReading)readingView?.controller.abort();
      clearTimeout(zoomTimer);zoomTimer=null;
      if(pendingView){
        clearTimeout(pendingView.timer);
        if(!keepReading||pendingView!==readingView)pendingView.controller.abort();
        pendingView=null;
        if(feed&&buffer)coverage();
      }
      historyRequest?.abort();
      historyRequest=null;
      if(fitAll){fitAll=false;coverage();}
    }
    // Viewport coordinates are seconds on the report timeline. The native
    // replay clock never adopts the display resolution of an overview.
    function viewStart(){
      const i=clamp(Math.floor(left),0,bars.length-1);
      return bars[i]?bars[i].ts+(left-i)*barStep():buffer.start;
    }
    function boundView(start,width){
      const duration=feed.end-feed.start;
      if(width>=duration)return {start:feed.start-duration*.02,width:duration*1.04,fit:true};
      return {start:clamp(start,feed.start-width*.04,feed.end-width*.96),width};
    }
    function applyView(view){
      const step=barStep();
      span=Math.max(1,view.width/step);
      const index=Math.min(bars.length-1,prefix(bars,step,view.start));
      const x=index+(view.start-bars[index].ts)/step;
      left=view.fit?(bars.length-span)/2:panLeft(x);
      hover=null;
    }
    function changeView(view,{until=null,immediate=false,extend=false}={}){
      cancelHistory(true);
      const part=viewWindow(feed,view,ui.chart.clientWidth);
      const local=part.step===barStep()&&!extend&&bars.length&&
        (view.start>=buffer.start||buffer.start<=feed.start)&&
        (view.start+view.width<=buffer.end||buffer.end===feed.end);
      if(local){
        applyView(view);
        if(until!=null){
          selectedOrder=null;setClock(until);updateClock();notify();
        }
        paint();
        return;
      }
      // Keep the current image interactive while reading the next level.
      // Successive wheel events share the requested time span and only the
      // final level is read. Unrelated jumps invalidate the pending result.
      if(until==null&&!view.fit&&!extend&&view.width>=barStep()*8&&
        view.width<=barStep()*bars.length*1.25){
        applyView(view);paint();
      }
      const task=pendingView={view,controller:new AbortController()};
      const read=async()=>{
        // An aborted fetch can still be aggregating on the server. Let one
        // read finish, then service only the newest requested viewport.
        if(readingView&&!readingView.controller.signal.aborted){
          await readingView.result.catch(()=>{});
          if(pendingView!==task)return;
        }
        const timeout=setTimeout(()=>task.controller.abort(),60000);
        ui.coverage.classList.toggle("ir-aggregate",true);
        ui.coverage.textContent=part.step>feed.step?"正在加载 "+scaleName(part.step)+"概览…":"正在加载原周期行情…";
        try{
          task.result=readWindow(part,task.controller.signal,undefined,true);
          readingView=task;
          const data=await task.result;
          if(pendingView!==task||!active)return;
          if(!data.length)throw new Error("该区间没有可用行情");
          const previous=bars;
          const remap=i=>{
            const ts=previous[i]?.ts;
            if(ts==null||ts<part.start||ts>=part.end)return -1;
            const k=prefix(data,part.step,ts);
            return data[k]?.ts<=ts?k:-1;
          };
          for(const a of anchors)a.index=remap(a.index);
          if(anchors.some(a=>a.index<0))anchors=[];
          if(range){range=range.map(remap);if(range.includes(-1))range=null;}
          selected=null;first=null;
          buffer=part;bars=allBars=data;
          pendingView=null;
          applyView(view);
          if(until!=null){setClock(until);selectedOrder=null;}
          else if(clock<=part.start||clock>part.end){
            const ts=bars[clamp(Math.floor(left+span/2),0,bars.length-1)].ts;
            setClock(Math.max(ts,feed.start)+feed.step);
          }
          coverage();render();updateOrders();
        }catch(error){
          if(pendingView!==task)return;
          pendingView=null;
          ui.coverage.classList.toggle("ir-warning",true);
          ui.coverage.textContent=task.controller.signal.aborted?"请求超时，请重试":error.message;
          if(until!=null)notify();
        }finally{
          clearTimeout(timeout);
          if(readingView===task)readingView=null;
        }
      };
      if(immediate)read();else task.timer=setTimeout(read,90);
    }
    // In browse mode the buffer slides in both directions. Keep room for a
    // page on either side of the viewport, even at the widest zoom.
    function ensureViewport(){
      if(!browse||!feed||historyRequest||pendingView||!bars.length)return;
      const margin=fitAll?Infinity:Math.min(100,Math.ceil(span/3));
      const before=left,after=bars.length-left-span;
      const older=before<margin&&buffer.start>feed.start;
      const newer=after<margin&&buffer.end<feed.end;
      if(!older&&!newer)return;
      if(overview()){
        if(!drag)changeView(boundView(viewStart(),span*barStep()),{extend:true});
      }else requestHistory(newer&&(!older||after<before));
    }
    function shiftReferences(delta){
      const inside=i=>i>=0&&i<bars.length;
      left=panLeft(left+delta);
      if(drag){drag.left=panLeft(drag.left+delta);drag.index+=delta;}
      if(hover){hover.index+=delta;if(!inside(hover.index))hover=null;}
      if(first){first.index+=delta;if(!inside(first.index))first=null;}
      for(const a of anchors)a.index+=delta;
      if(anchors.some(a=>!inside(a.index)))anchors=[];
      if(range){
        range=range.map(i=>i+delta);
        if(!range.every(inside))range=null;
      }
      if(selected!=null){selected+=delta;if(!inside(selected))selected=null;}
    }
    async function requestHistory(forward=false){
      if(historyRequest||!feed?.continuous||forward&&!browse)return;
      const {step}=feed;
      const end=forward?Math.min(feed.end,buffer.end+360*step):buffer.start;
      const earliest=browse?feed.start:Math.max(feed.start,buffer.end-detailBuffer*step);
      const start=forward?buffer.end:Math.max(earliest,end-360*step);
      if(start>=end){
        if(!browse&&buffer.start>feed.start){
          ui.coverage.classList.toggle("ir-warning",true);
          ui.coverage.textContent="切到全区间可继续浏览更早行情";
        }
        return;
      }
      const request=historyRequest=new AbortController();
      const timeout=setTimeout(()=>request.abort(),30000);
      let fillMore=false;
      try{
        const part={...feed,start,end,expected:(end-start)/step};
        const added=await readWindow(part,request.signal);
        if(request!==historyRequest||!active)return;
        // Keep the same candle under the pointer when the opposite page
        // is evicted. Offset by real rows so gaps do not cause jumps.
        const lo=forward?Math.max(buffer.start,end-detailBuffer*step):start;
        const hi=forward?end:Math.min(buffer.end,start+detailBuffer*step);
        const cut=lo>buffer.start?prefix(allBars,step,lo):0;
        const keep=hi<buffer.end?prefix(allBars,step,hi):allBars.length;
        allBars=forward?allBars.slice(cut).concat(added):added.concat(allBars.slice(0,keep));
        bars=browse?allBars:added.concat(bars);
        buffer={start:lo,end:hi,expected:(hi-lo)/step};
        shiftReferences(forward?-cut:added.length);
        if(fitAll){
          fitLoaded();
          fitAll=lo>feed.start||hi<feed.end;
        }
        if(browse&&(clock<=lo||clock>hi))locateCentre();
        coverage();render();updateOrders();
        // With sparse pages avoid bouncing back and forth over the same gap.
        fillMore=browse&&(fitAll||added.length===part.expected&&
          (buffer.expected<detailBuffer||allBars.length>=span+720));
      }catch(error){
        if(request!==historyRequest)return;
        fitAll=false;
        ui.coverage.classList.toggle("ir-warning",true);
        ui.coverage.textContent=forward?"后续行情加载失败，向左拖动重试":"更早行情加载失败，向右拖动重试";
      }finally{
        clearTimeout(timeout);
        if(request===historyRequest)historyRequest=null;
      }
      if(fillMore)ensureViewport();
    }
    // Prefetch never changes the played prefix. Only a boundary step can
    // commit the next page, and a seek/market change invalidates old replies.
    function prefetch(){
      if(ahead||!feed?.continuous||buffer.end>=feed.end)return;
      const part=windowAt(feed,buffer.end,true),request=new AbortController();
      const timeout=setTimeout(()=>request.abort(),60000);
      const result=readWindow(part,request.signal,undefined,false).then(data=>({data}),error=>({error}))
        .finally(()=>clearTimeout(timeout));
      ahead={request,part,result};
    }
    async function extend(auto){
      if(waiting)return;
      prefetch();
      const task=ahead;
      if(!task)return;
      waiting=true;updateStatus();
      const {data,error}=await task.result;
      if(task!==ahead)return;
      ahead=null;waiting=false;
      if(!active||auto&&!playing||clock!==buffer.end){updateStatus();return;}
      if(error){
        pause();
        ui.coverage.classList.toggle("ir-warning",true);
        ui.coverage.textContent=(task.request.signal.aborted?"请求超时":error.message)+" · 点播放重试";
        return;
      }
      const {step}=feed,end=task.part.end;
      // Keep a bounded analysis window. Rewinding beyond it reads that
      // part of the same report again, without changing the global origin.
      const start=Math.max(buffer.start,end-detailBuffer*step);
      if(start>buffer.start){
        const cut=prefix(allBars,step,start);
        allBars=allBars.slice(cut);
        if(anchors.some(a=>a.index<cut))anchors=[];
        for(const a of anchors)a.index-=cut;
        if(range)range=range[0]<cut?null:range.map(i=>i-cut);
        selected=null;
      }
      allBars=allBars.concat(data);
      buffer={start,end,expected:(end-start)/step};
      coverage();
      seek(allBars.length-data.length+(data.length?1:0),data[0]?data[0].ts+step:end);
      if(playing)schedule();
    }
    function stepBy(delta){
      if(!feed?.continuous)return seek(bars.length+delta);
      if(delta<0){
        const prior=bars.at(-2);
        return moveTo(prior?prior.ts+feed.step:clock-feed.step);
      }
      if(bars.length<allBars.length)return seek(bars.length+1);
      if(clock<buffer.end)return seek(allBars.length,buffer.end);
      if(!atEnd())return extend(playing);
    }
    function advance(delta){
      if(feed?.preview)return;
      freezeHead();pause();if(enterReplay(false,delta))stepBy(delta);
    }
    function restartAt(count){
      if(feed?.preview)return;
      freezeHead();pause();browse=false;syncPeriod();
      if(overview()){
        originTime=Math.max(bars[count-1].ts,feed.start)+feed.step;
        return load(originTime);
      }
      origin=count;seek(count);originTime=clock;
    }
    function tick(){
      if(!active||document.hidden||!playing)return pause();
      stepBy(1);
      if(playing&&!waiting)schedule();
    }
    function schedule(){
      clearTimeout(timer);
      if(feed?.continuous&&buffer.end-clock<=80*feed.step)prefetch();
      timer=setTimeout(tick,1000/parseFloat(ui.speed.value));
    }
    function beginning(){
      const first=feed.start+feed.step;
      return originTime!=null&&originTime>=feed.start&&originTime<feed.end?originTime:first;
    }
    function toggle(){
      if(!feed||feed.preview)return;
      freezeHead();
      if(playing)return pause();
      if(!enterReplay(true))return;
      if(feed.continuous&&atEnd()){
        if(beginning()<feed.end)moveTo(beginning(),true);
        return;
      }
      if(!feed.continuous&&atEnd())seek(origin<allBars.length?origin:1);
      if(atEnd())return;
      tool();playing=true;pressed(ui.play,true);ui.play.setAttribute("aria-label","暂停");
      updateStatus();notify();schedule();
    }
    function render(){
      if(!feed)return;
      const observed=feed.live?allBars:bars,n=observed.length,low=ui.basis.value==="low";
      if(!feed.preview||range)liveStudy=null;
      else liveStudy??={};
      analysis=study(observed,barStep(),range?.[0]??0,range?.[1]??n-1,low,liveStudy);
      const {episodes,current,from,to}=analysis;
      if(!episodes.some(e=>e.peak===selected))selected=null;
      focus=episodes.find(e=>e.peak===selected)??episodes[0];
      ui.empty.hidden=!!n;
      if(!n)ui.empty.textContent=feed.continuous&&!allBars.length?"此段没有行情，拖动进度条或继续播放可跳过缺口。":
        "此时刻尚无该周期已收盘的 K 线，按 → 推进。";
      updateClock();
      ui.clear.disabled=!anchors.length&&!range&&!mode;
      // Avoid rebuilding hundreds of invisible drawdown rows at high speed.
      // The chart always uses the current analysis. Flush the panel on pause.
      studyPending=(playing||browse)&&(feed.continuous||feed.step===10)&&ui.stats.checkVisibility?.()===false;
      if(studyPending){updateStatus();paint();return;}
      ui.period.textContent=n?(range?"选定区间":feed.live?"已收盘":browse?"浏览窗口":feed.continuous?"已播放窗口":"已播放")+" · "+stamp(from)+" – "+stamp(to)+" · "+(to-from+1)+" 根":"尚未开始";
      ui.note.textContent=(low?"最低价相对先前最高收盘价，收盘达到前峰即收复。":"按区间内收盘价逐根计算，收盘回到前峰即收复。")+
        "时间为 K 线开盘时间。"+(analysis.gaps?"数据缺口两侧独立计算。":"")+
        (feed.live?"实时末根仅用于显示。":feed.preview?"实时回测，末根 K 线仅包含已处理的采样。":
          overview()?"当前按 "+scaleName(barStep())+" 聚合，均线与价格回撤按聚合 K 线计算。":
          feed.continuous?"价格回撤按当前加载窗口计算。":"");
      const max=episodes[0],stats=ui.stats;stats.replaceChildren();
      function metric(name,value,cls=""){
        const block=el("div");
        block.append(el("dt",name),el("dd",value,cls));stats.append(block);
      }
      metric("最大回撤",percent(n?max?.depth||0:null),max?"ir-loss":"");
      metric(range?"区末收盘回撤":"当前收盘回撤",percent(current),current?"ir-loss":"");
      metric("峰谷价差",max?(bars[max.peak].close-max.price).toLocaleString("zh-CN",{
        minimumFractionDigits:2,maximumFractionDigits:bars[max.peak].close>=100?2:10}):"—");
      metric("最长水下时间",episodes.length?duration(Math.max(...episodes.map(e=>
        barOpen(e.recovery??e.last??to)-barOpen(e.peak)))):"—");
      ui.detail.replaceChildren();
      if(focus){
        const e=focus,head=el("header"),jump=el("button","从峰值回放");
        jump.hidden=!!feed.preview;
        jump.onclick=()=>{resetStudy();restartAt(e.peak+1);};
        head.append(el("h3",selected==null?"最大回撤":"所选回撤"),jump);
        const pair=(name,value)=>{const row=el("div");row.append(el("span",name),el("b",value));ui.detail.append(row);};
        ui.detail.append(head);
        pair("峰值 · "+stamp(e.peak),price(bars[e.peak].close));
        pair("谷底 · "+stamp(e.trough),price(e.price));
        pair("从谷底收复需涨",change((bars[e.peak].close/e.price-1)*100));
        pair("下跌用时",duration(barOpen(e.trough)-barOpen(e.peak)));
        pair("谷底到收复",e.interrupted?"缺口中断":e.recovery==null?"尚未收复":
          duration(barOpen(e.recovery)-barOpen(e.trough))+" · "+stamp(e.recovery));
      }
      renderList();renderFib();updateStatus();paint();
    }
    function renderList(){
      filtered=(analysis?.episodes||[]).filter(e=>e.depth>=Number(ui.min.value));
      ui.export.disabled=!!feed?.preview||!filtered.length;
      const items=filtered.map(e=>{
        const row=el("button",undefined,"ir-row");
        pressed(row,e===focus);
        row.title="在图上定位这个区间";
        for(const label of [stamp(e.peak),stamp(e.trough),percent(e.depth),e.interrupted?"中断":e.recovery==null?"未收复":stamp(e.recovery)])
          row.append(el("span",label));
        row.onclick=()=>{
          pause();tool();hover=null;
          selected=selected===e.peak?null:e.peak;
          if(feed.live){feed.following=selected===null;updateStatus();}
          if(feed.preview){feed.following=selected===null;previewFit=false;notify();}
          if(selected===null)follow();
          else{
            const width=(e.recovery??e.last??analysis.to)-e.peak+1;
            span=Math.max(20,Math.ceil(width*1.35));left=Math.max(0,Math.floor(e.peak-width*.16));
          }
          render();
        };
        return row;
      });
      ui.list.replaceChildren(...items);
      if(!items.length)ui.list.append(el("p","暂无符合条件的回撤"));
    }
    function renderFib(){
      ui["fib-panel"].hidden=anchors.length<2;
      if(anchors.length<2){ui.levels.replaceChildren();return;}
      ui.levels.replaceChildren(...fibonacci(...anchors).map(level=>{
        const line=el("div");
        line.append(el("span",level.percent+"%"),el("b",price(level.price)));
        return line;
      }));
    }
    function download(){
      if(!filtered.length)return;
      const unit=barStep()<60?"秒":"分钟",divisor=barStep()<60?1:60;
      const rows=[["平台","合约","日期","时区","周期","口径","区间开始","区间结束","峰值时间","峰值价","谷底时间","谷底价","回撤(%)","下跌"+unit,"收复时间","修复"+unit]];
      for(const e of filtered)rows.push([feed.exchange,feed.symbol,feed.date,ui.zone.selectedOptions[0].textContent,overview()?scaleName(barStep()):feed.interval,
        ui.basis.selectedOptions[0].textContent,stamp(analysis.from),stamp(analysis.to),stamp(e.peak),bars[e.peak].close,stamp(e.trough),e.price,
        (-e.depth).toFixed(6),(barOpen(e.trough)-barOpen(e.peak))/divisor,e.interrupted?"缺口中断":e.recovery==null?"未收复":stamp(e.recovery),
        e.recovery==null?"":(barOpen(e.recovery)-barOpen(e.trough))/divisor]);
      const link=el("a");
      link.href=URL.createObjectURL(new Blob(["\uFEFF"+rows.map(row=>row.join(",")).join("\r\n")],{type:"text/csv;charset=utf-8"}));
      link.download=[feed.exchange,feed.symbol,feed.date,feed.interval,"drawdown.csv"].join("-");
      link.click();setTimeout(()=>URL.revokeObjectURL(link.href),1000);
    }

    function paint(){
      if(!paintRequest&&active)paintRequest=requestAnimationFrame(()=>{
        paintRequest=0;
        if(active)draw();
      });
    }
    function orderAt(p){
      if(!p||mode||!orders.visible||handle(p)>=0)return null;
      return orderHits.find(hit=>hit.boxes.some(box=>p.x>=box.x&&p.x<=box.x+box.w&&p.y>=box.y&&p.y<=box.y+box.h));
    }
    const orderExit=f=>f.action==="reduce"||f.action==="close";
    const orderValue=v=>Number.isFinite(v)&&v>0;
    const orderNumber=(v,digits=10)=>String(Number(v.toPrecision(digits)));
    const orderProfit=(v,digits)=>(v>0?"+":"")+orderNumber(v,digits);
    function profitColor(f){
      if(!orderExit(f)||!Number.isFinite(f.pnl))return null;
      return f.pnl>0?"#5bd6ac":f.pnl<0?"#ff827f":"#c7d1cd";
    }
    function orderLinks(rows,x,y,line){
      const previous=new Map(),selected=rows.find(row=>row.index===selectedOrder);
      for(const row of rows){
        const {fill,bar}=row,id=fill.trade_id;
        if(id==null||id===""||(rows.length>40&&id!==selected?.fill.trade_id))continue;
        const prev=previous.get(id);
        previous.set(id,row);
        // A trade id is the only reliable way to pair fills. Do not draw a
        // holding path through missing bars or across an unrelated position.
        if(!prev||prev.bar===bar||prev.fill.side!==fill.side||prev.fill.action==="close"||fill.action==="open"||
          bars[bar].ts-bars[prev.bar].ts!==(bar-prev.bar)*barStep())continue;
        const color=profitColor(fill)??"#95baff";
        line(x(prev.bar),y(prev.fill.price),x(bar),y(fill.price),color+(id===selected?.fill.trade_id?"f0":"94"),[4,3]);
      }
    }
    const orderPrice=new Intl.NumberFormat("zh-CN",{minimumFractionDigits:2,maximumFractionDigits:20});
    let displayedOrder=null,hideOrder=0;
    const floatOrder=chartFloat(ui["order-tip"],"回放成交数据窗",{
      start:()=>{clearTimeout(hideOrder);hideOrder=0;},
      leave:e=>{if(e.relatedTarget!==ui.chart)orderCard(null,true);},
      escape:()=>{hover=null;orderCard(null);}
    });
    floatOrder.grip.onpointerenter=()=>{clearTimeout(hideOrder);hideOrder=0;};
    function orderCard(hit,allowCrossing=false){
      const panel=ui["order-tip"];
      if(!hit){
        if(displayedOrder&&allowCrossing){
          if(!hideOrder&&!floatOrder.dragging&&!floatOrder.grip.matches(":hover,:focus-visible")){
            hideOrder=setTimeout(()=>orderCard(null),420);
          }
          return;
        }
        clearTimeout(hideOrder);hideOrder=0;
        if(displayedOrder){floatOrder.cancel();panel.hidden=true;panel.replaceChildren(floatOrder.grip);displayedOrder=null;}
        return;
      }
      clearTimeout(hideOrder);hideOrder=0;
      const {main,rows,boxes}=hit,{fill,buy}=main,box=boxes[0];
      const count=rows.length,position=rows.indexOf(main)+1;
      const w=ui.chart.clientWidth,h=ui.chart.clientHeight,right=plot.right;
      const changed=displayedOrder?.fill!==fill||displayedOrder.feed!==feed||
        displayedOrder.count!==count||displayedOrder.position!==position;
      if(changed){
        const lines=[];
        const add=(name,value,ink)=>{
          const line=el("div"),amount=el("b",value);
          if(ink)amount.style.color=ink;
          line.append(el("span",name),amount);lines.push(line);
        };
        const crossYear=(feed.continuous||feed.multiDay)&&day(feed.start,feed.offset).slice(0,4)!==day(feed.end-1,feed.offset).slice(0,4);
        const when=new Date(Math.round((fill.ts+feed.offset)*1000)).toISOString()
          .slice(crossYear?0:5,23).replace("T"," ").replace(/\.000$/,"");
        add((buy?"买入":"卖出")+main.label,when);
        if(feed.preview)add("来源","实时回测 · 模拟成交");
        add("成交价",orderPrice.format(fill.price));
        if(orderValue(fill.qty))add("数量",fill.qty+(fill.unit?" "+fill.unit:""));
        if(fill.reason)add(orderExit(fill)?"退出原因":"成交原因",fill.reason);
        if(orderValue(fill.notional))add(orderExit(fill)?"成交名义金额":"开仓名义金额",orderNumber(fill.notional)+" USDT");
        if(orderValue(fill.margin))add("基础保证金",orderNumber(fill.margin)+" USDT");
        if(orderValue(fill.leverage))add("杠杆",orderNumber(fill.leverage)+"×");
        else if(orderValue(fill.leverage_cap))add("杠杆上限",orderNumber(fill.leverage_cap)+"×");
        if(Number.isFinite(fill.fee))add("手续费",orderNumber(fill.fee)+" USDT");
        const pnlColor=profitColor(fill);
        if(pnlColor){
          add(fill.pnl_basis||"平仓盈亏",orderProfit(fill.pnl)+" USDT",pnlColor);
          if(fill.pnl_basis==="整笔净盈亏")add("已含此前减仓盈亏","");
        }
        if(count>1)add("点击标记切换",position+" / "+count+" 笔");
        panel.dataset.side=buy?"buy":"sell";
        panel.replaceChildren(floatOrder.grip,...lines);panel.hidden=false;
      }else if(displayedOrder.x===box.x&&displayedOrder.y===box.y&&displayedOrder.w===w&&displayedOrder.h===h&&displayedOrder.right===right)return;
      displayedOrder={fill,feed,count,position,x:box.x,y:box.y,w,h,right};
      // As on the trading screen, keep the marker reachable on either side of the card.
      const width=panel.offsetWidth,height=panel.offsetHeight;
      const after=box.x+box.w+5,before=box.x-5-width,beside=after+width<=w-6||before>=6;
      const tx=beside?(after+width<=right-4||before<6?after:before):box.x+(box.w-width)/2;
      const ty=beside?box.y+(box.h-height)/2:box.y>h/2?box.y-height-5:box.y+box.h+5;
      floatOrder.place(tx,ty,6,4,w-width-6,h-height-4);
    }
    function orderLabel({fill,buy}){
      if(orderExit(fill)){
        if(["止盈","分批止盈","移动止盈"].includes(fill.reason))return "TP";
        if(["止损","跳空止损","标记价止损"].includes(fill.reason))return "SL";
      }
      return (buy?"B":"S")+(fill.action==="add"?"+":"");
    }
    function markOrders(groups,occupied,{label,bottom,hovered}){
      const {x,y,right,x0,dx,start,stop}=plot;
      const compact=bottom<220,height=compact?14:18;
      const overlaps=box=>occupied.some(b=>box.x<b.x+b.w+1&&box.x+box.w+1>b.x&&box.y<b.y+b.h+1&&box.y+box.h+1>b.y);
      ctx.save();
      for(const {main,rows} of groups){
        const {bar,buy,fill}=main,cx=x(bar),py=y(fill.price);
        const glyph=orderLabel(main),count=rows.length,dir=buy?1:-1;
        const color=glyph==="TP"?"#a3efbf":glyph==="SL"?"#ffb6ac":buy?"#66edbb":"#ff948b";
        const half=count>1?14:glyph.length>1?12:9;
        if(right-x0<2*half)continue;
        const center=clamp(cx,x0+half,right-half);
        // Clear the entire wick range under the marker, not just the anchor candle.
        const pad=half+clamp(dx*.35,.5,13);
        const first=Math.max(start,bar+Math.ceil((center-cx-pad)/dx));
        const last=Math.min(stop-1,bar+Math.floor((center-cx+pad)/dx));
        let edge=py;
        for(let i=first;i<=last;i++)edge=buy?Math.max(edge,y(bars[i].low)):Math.min(edge,y(bars[i].high));
        const top=clamp(edge+(buy?4:-height-4),2,bottom-height-2);
        const box={x:center-half,y:top,w:half*2,h:height};
        // Keep the same hit area when cycling through fills on the same candle.
        for(let level=1;overlaps(box)&&level<=4;level++){
          const delta=Math.ceil(level/2)*(height+2)*dir;
          box.y=clamp(top+(level%2?delta:-delta),2,bottom-height-2);
        }
        orderHits.push({main,rows,boxes:[box],cx,py,color});
        occupied.push(box);
        const active=main.index===selectedOrder||main.index===hovered;
        ctx.shadowColor=active?color:"#07100d";ctx.shadowBlur=active?5:2;
        ctx.font='700 '+(compact?11:12)+'px Consolas, monospace';
        const cy=box.y+height/2;
        label(glyph,center-(count>1?4:0),cy,active?"#ffffff":color,"center");
        if(count>1){
          ctx.font="600 8px Consolas, monospace";
          label(count>9?"9+":String(count),center+(glyph.length>1?4:1),cy-3,"#e0eaf4");
        }
      }
      ctx.restore();
    }
    // Pointer movement does not change which trades belong to each marker.
    // Reuse their layout, price bounds and selected row on crosshair frames.
    let markerCache=null;
    function visibleOrders(start,stop,dx){
      const source=orders.visible?played:empty,cached=markerCache;
      if(cached?.source===source&&cached.start===start&&cached.stop===stop&&
        cached.dx===dx&&cached.index===selectedOrder)return cached;
      const rows=source.length?source.slice(firstOrderAt(source,start),firstOrderAt(source,stop)):empty;
      let min=Infinity,max=-Infinity,chosen=null;
      for(const row of rows){
        min=Math.min(min,row.fill.price);max=Math.max(max,row.fill.price);
        if(row.index===selectedOrder)chosen=row;
      }
      const id=chosen?.fill.trade_id;
      const links=rows.length<=40?rows:id==null?empty:rows.filter(row=>row.fill.trade_id===id);
      return markerCache={source,start,stop,dx,index:selectedOrder,chosen,min,max,links,groups:orderGroups(rows,dx,selectedOrder)};
    }
    const volumeFormat=new Intl.NumberFormat("zh-CN",{maximumFractionDigits:5});
    let lastQuote=null,columns=null,columnStride=1;
    // Once multiple candles occupy a pixel, paint OHLCV buckets at a useful
    // width. Keep the native time axis, execution times, and extrema of both
    // studies, including brief drawdowns hidden inside a tall wick.
    function pixelColumns(start,stop,dx){
      const stride=dx>=1||dx<=0?1:[2,3,6,12,24,48,72,144,288].find(n=>n*dx>=1)??288;
      if(stride!==columnStride){columnStride=stride;coverage();}
      if(stride===1)return columns=null;
      if(columns?.analysis===analysis&&columns.start===start&&columns.stop===stop&&columns.stride===stride)return columns;
      const {ma,depths}=analysis,items=[],averages=[],depthPoints=[];
      let min=Infinity,max=-Infinity,minMA=Infinity,maxMA=-Infinity,maxVol=1,ddMax=.01;
      function include(indices,a,b){
        if(a<0)return;
        if(a===b)indices.push(a);
        else indices.push(Math.min(a,b),Math.max(a,b));
      }
      for(let i=start;i<stop;){
        const first=i,last=Math.min(stop-1,i+stride-1-(feed.start/feed.step+i)%stride);
        let high=-Infinity,low=Infinity,volume=0,maLo=-1,maHi=-1,ddLo=-1,ddHi=-1;
        for(;i<=last;i++){
          const b=bars[i];
          high=Math.max(high,b.high);low=Math.min(low,b.low);volume+=b.volume;
          if(ma[i]!=null){
            if(maLo<0||ma[i]<ma[maLo])maLo=i;
            if(maHi<0||ma[i]>ma[maHi])maHi=i;
          }
          if(depths[i]!=null){
            if(ddLo<0||depths[i]<depths[ddLo])ddLo=i;
            if(ddHi<0||depths[i]>depths[ddHi])ddHi=i;
          }
        }
        items.push({center:(first+last)/2,open:bars[first].open,high,low,close:bars[last].close,volume});
        min=Math.min(min,low);max=Math.max(max,high);maxVol=Math.max(maxVol,volume);
        if(maLo>=0){minMA=Math.min(minMA,ma[maLo]);maxMA=Math.max(maxMA,ma[maHi]);}
        if(ddHi>=0)ddMax=Math.max(ddMax,depths[ddHi]);
        include(averages,maLo,maHi);include(depthPoints,ddLo,ddHi);
      }
      if(ma[stop-1]!=null&&averages.at(-1)!==stop-1)averages.push(stop-1);
      const lastDepth=Math.min(stop-1,analysis.to);
      if(lastDepth>=start&&depths[lastDepth]!=null&&depthPoints.at(-1)!==lastDepth)depthPoints.push(lastDepth);
      return columns={analysis,start,stop,stride,items,averages,depthPoints,min,max,minMA,maxMA,maxVol,ddMax};
    }
    function draw(){
      const canvas=ui.chart,w=canvas.clientWidth,h=canvas.clientHeight,n=bars.length;
      if(!w||!h)return;
      const orderHover=drag?null:orderAt(hover);
      orderHits=[];
      const ratio=Math.min(3,window.devicePixelRatio||1);
      if(canvas.width!==Math.round(w*ratio)||canvas.height!==Math.round(h*ratio)){
        canvas.width=Math.round(w*ratio);canvas.height=Math.round(h*ratio);
      }
      ctx.setTransform(ratio,0,0,ratio,0,0);
      ctx.clearRect(0,0,w,h);
      if(!n||!analysis){
        plot=lastQuote=null;
        orderCard(null);
        if(ui.quote.children.length&&(!feed?.live||!feed.asOf))ui.quote.replaceChildren();
        return;
      }
      const step=barStep();
      const {depths,ma,from,to}=analysis,start=Math.max(0,Math.floor(left)),stop=Math.min(n,Math.ceil(left+span));
      const up="#5bd6ac",down="#ff827f",ink="#c7d1cd",muted="#91a09a",grid="#25312c",accent="#c4f75a";
      const mono='13px Consolas, "SFMono-Regular", monospace';
      ctx.font=mono;ctx.textBaseline="middle";ctx.lineWidth=1;
      const axis=Math.max(66,Math.ceil(ctx.measureText(price(bars[start].close)).width)+16);
      const right=w-axis,x0=8,dx=(right-x0)/span,x=i=>x0+(i-left+.5)*dx;
      // A complete 10s day has 8,640 bars. Keep native studies and merge only
      // candles narrower than a pixel. Draw gaps individually so they stay visible.
      const compact=feed.preview||(!feed.continuous&&step===10&&buffer.expected===allBars.length);
      const buckets=compact?pixelColumns(start,stop,dx):null;
      const markers=visibleOrders(start,stop,dx),{groups,chosen,links}=markers,occupied=[];
      const top=groups.length?38:22,ddTop=Math.min(Math.floor(h*.72),h-81),bottom=ddTop-12,priceFloor=bottom-h*.12,ddFloor=h-30;
      let min=markers.min,max=markers.max,maxVol=1,ddMax=.01;
      if(buckets){
        min=Math.min(min,buckets.min,showMA?buckets.minMA:Infinity);
        max=Math.max(max,buckets.max,showMA?buckets.maxMA:-Infinity);
        maxVol=buckets.maxVol;ddMax=buckets.ddMax;
      }else for(let i=start;i<stop;i++){
        const b=bars[i],depth=depths[i];
        min=Math.min(min,b.low);max=Math.max(max,b.high);
        if(showMA&&ma[i]!=null){min=Math.min(min,ma[i]);max=Math.max(max,ma[i]);}
        maxVol=Math.max(maxVol,b.volume);
        if(Number.isFinite(depth))ddMax=Math.max(ddMax,depth);
      }
      for(const a of anchors){min=Math.min(min,a.price);max=Math.max(max,a.price);}
      const margin=Math.max((max-min)*.06,max*.00005);
      min-=margin;max+=margin;
      const y=p=>priceFloor-(p-min)/(max-min)*(priceFloor-top);
      const zero=ddTop+27,ddY=d=>zero+d/ddMax*(ddFloor-zero-6);
      plot={right,x0,dx,x,y,top,priceFloor,start,stop,priceAt:py=>min+(priceFloor-py)/(priceFloor-top)*(max-min)};
      function line(a,b,c,d,color,dash){
        if(dash)ctx.setLineDash(dash);
        ctx.beginPath();ctx.strokeStyle=color;
        ctx.moveTo(a,b);ctx.lineTo(c,d);ctx.stroke();
        if(dash)ctx.setLineDash([]);
      }
      function label(msg,cx,cy,color,align="left"){
        ctx.textAlign=align;ctx.fillStyle=color;ctx.fillText(msg,cx,cy);
      }
      function tag(msg,cx,cy,color,bg,align="center"){
        const bw=ctx.measureText(msg).width+12;
        const tx=align==="left"?cx:clamp(cx-bw/2,x0,right-bw);
        occupied.push({x:tx,y:cy-9,w:bw,h:18});
        ctx.fillStyle=bg;ctx.fillRect(tx,cy-9,bw,18);
        label(msg,tx+6,cy,color);
      }
      function dot(cx,cy,color,r=3.5){
        ctx.beginPath();ctx.arc(cx,cy,r,0,2*Math.PI);ctx.fillStyle=color;ctx.fill();
        ctx.strokeStyle="#101713";ctx.stroke();
      }
      const pinned=!mode&&!drag&&!listReview&&!hover?chosen:null;
      const pointed=orderHover?.main.bar??hover?.index??pinned?.bar;
      const cursor=pointed>=start&&pointed<stop?pointed:null;
      const pointerY=orderHover?undefined:hover?.y;
      const fillBar=browse&&!drag?chosen?.bar:null;
      const pos=cursor??fillBar??stop-1,bar=bars[pos];
      const current=feed.live&&pos===allBars.length;
      // The readout labels the last confirmed MA and drawdown when the
      // crosshair is over the unfinished display candle.
      const sampleAt=current?pos-1:pos,average=showMA?ma[sampleAt]:null;
      // A history prepend can change the MA for an existing candle. A reload clears the strip.
      const forming=(feed.live||feed.preview)&&bar.ts+step>feed.end;
      if(lastQuote?.bar!==bar||lastQuote.feed!==feed||lastQuote.average!==average||lastQuote.forming!==forming||
        lastQuote.condensed!==!!buckets||!ui.quote.children.length){
        const color=bar.close>=bar.open?"ir-gain":"ir-loss",quote=[el("b",(buckets?scaleName(step)+" ":"")+stamp(pos))];
        for(const [title,value] of [["开",bar.open],["高",bar.high],["低",bar.low],[forming?"现":"收",bar.close]]){
          const part=el("span",title+" ");
          part.append(el("b",price(value),color));quote.push(part);
        }
        quote.push(el("span",change(100*(bar.close/bar.open-1)),color));
        if(average!=null)quote.push(el("span",(current?"MA20 收盘 ":"MA20 ")+price(average),"ir-average"));
        const unit=feed.live&&QuantDesk.network()==="mainnet"||["binance","bitget"].includes(feed.exchange)?feed.symbol.slice(0,-5):"张";
        quote.push(el("span","量 "+volumeFormat.format(bar.volume)+" "+unit));
        ui.quote.replaceChildren(...quote);
        lastQuote={bar,feed,average,forming,condensed:!!buckets};
      }
      const raw=(max-min)/Math.max(3,Math.floor((priceFloor-top)/48)),power=10**Math.floor(Math.log10(raw));
      const stride=power*[1,2,2.5,5,10].find(v=>v*power>=raw);
      for(let p=Math.ceil(min/stride)*stride;p<=max;p+=stride){
        const py=Math.round(y(p))+.5;
        line(x0,py,right,py,grid);
        if(!feed.live||stop!==n||Math.abs(py-y(bars[n-1].close))>18)label(price(p),right+6,py,muted);
      }
      line(right+.5,0,right+.5,ddFloor,grid);
      line(0,ddTop,w,ddTop,grid);line(0,ddFloor,w,ddFloor,grid);
      line(x0,zero,right,zero,grid);
      label("0%",right+6,zero,muted);
      label(percent(ddMax),right+6,ddY(ddMax),muted);
      label((current?"收盘回撤  ":"回撤  ")+percent(depths[sampleAt]),12,ddTop+14,down);
      const tick=[1/6,1/3,1/2,1,2,3,4,6,12,15,24,30,60,90,120,180,240,360,480,720,1440,2880,7200,14400,43200,86400,172800,259200,525600]
        .find(k=>k*60>=Math.max(step,step*(step<60?80:70)/dx))||1051200;
      const overviewAxis=overview();
      const tickStep=buckets?tick*60/step:1;
      // Skip directly to a local tick boundary. Starting on a UTC boundary
      // would skip every midnight label on a compressed UTC+8 chart.
      const firstTick=buckets?start+((tickStep-(bars[start].ts+feed.offset)/step%tickStep)%tickStep):start;
      for(let i=firstTick;i<stop;i+=tickStep){
        const cx=Math.round(x(i))+.5;
        const local=bars[i].ts+feed.offset;
        // A daily UTC bucket can open at 08:00 local time. Label the first
        // bucket across a tick, even if none opens exactly at local midnight.
        const aligned=overviewAxis?Math.floor(local/(tick*60))!==Math.floor((local-step)/(tick*60)):
          local%(tick*60)===0;
        if(aligned&&cx>23&&cx<right-15){
          const ts=barOpen(i),date=(feed.continuous||feed.multiDay)&&((ts+feed.offset)%86400===0||tick>=1440);
          const stamp=day(ts,feed.offset);
          line(cx,0,cx,ddFloor,date?"#405147":grid);
          label(date?(tick>=43200?stamp.slice(0,7):stamp.slice(5)):time(ts,feed.offset,step<60||ts%60!==0),cx,h-14,date?ink:muted,"center");
        }
        if(i&&bars[i].ts-bars[i-1].ts!==step)line(cx-dx/2,0,cx-dx/2,ddFloor,"#daae62",[3,4]);
      }
      ctx.save();ctx.beginPath();ctx.rect(x0,0,right-x0,ddFloor);ctx.clip();
      if(range){
        ctx.fillStyle="#91b7ff13";ctx.fillRect(x(from)-dx/2,0,(to-from+1)*dx,ddFloor);
        for(const boundary of [x(from)-dx/2,x(to)+dx/2])line(boundary,0,boundary,ddFloor,"#8bb9fc",[4,4]);
      }
      if(focus){
        const a=x(focus.peak),b=x(focus.trough);
        const fade=ctx.createLinearGradient(0,0,0,bottom);
        fade.addColorStop(0,"#ee74770a");fade.addColorStop(1,"#ee747720");
        ctx.fillStyle=fade;ctx.fillRect(a,0,b-a,bottom);
        line(a,y(bars[focus.peak].close),b,y(focus.price),"#ff9389",[4,4]);
        if(focus.recovery!=null)
          line(b,y(focus.price),x(focus.recovery),y(bars[focus.recovery].close),"#62cea3",[4,4]);
      }
      const grad=ctx.createLinearGradient(0,zero,0,ddFloor);
      grad.addColorStop(0,"#fb746913");grad.addColorStop(1,"#fb746955");
      if(links.length)orderLinks(links,x,y,line);
      // Keep the segment entering the viewport. Each gap starts a separate subpath,
      // including in the gradient so no drawdown area spans missing candles.
      function series(values,scale,color,area=false){
        ctx.beginPath();
        if(buckets){
          const points=values===depths?buckets.depthPoints:buckets.averages;
          if(!points.length)return;
          const first=points[0];
          ctx.moveTo(x(first),area?zero:scale(values[first]));
          for(const i of points)ctx.lineTo(x(i),scale(values[i]));
          if(area){
            ctx.lineTo(x(points.at(-1)),zero);
            ctx.fillStyle=color;ctx.fill();
          }else{ctx.strokeStyle=color;ctx.stroke();}
          return;
        }
        let active=false;
        for(let i=Math.max(1,start);i<stop;i++){
          if(values[i-1]==null||values[i]==null||bars[i].ts-bars[i-1].ts!==step){
            if(active&&area)ctx.lineTo(x(i-1),zero);
            active=false;
            continue;
          }
          if(!active){
            const px=x(i-1),py=scale(values[i-1]);
            if(area){ctx.moveTo(px,zero);ctx.lineTo(px,py);}
            else ctx.moveTo(px,py);
            active=true;
          }
          ctx.lineTo(x(i),scale(values[i]));
        }
        if(area){
          if(active)ctx.lineTo(x(stop-1),zero);
          ctx.fillStyle=color;ctx.fill();
        }else{ctx.strokeStyle=color;ctx.stroke();}
      }
      ctx.save();ctx.lineJoin="round";
      if(showMA)series(ma,y,"#e3bd79");
      series(depths,ddY,grad,true);
      series(depths,ddY,down);
      ctx.restore();
      const bw=clamp(dx*.7*(buckets?.stride??1),1,26),volUp=up+"6b",volDown=down+"6b";
      const candles=buckets?.items??bars;
      for(let i=buckets?0:start,end=buckets?candles.length:stop;i<end;i++){
        const b=candles[i],cx=x(buckets?b.center:i),rising=b.close>=b.open;
        const volume=b.volume/maxVol*h*.093;
        ctx.fillStyle=rising?volUp:volDown;ctx.fillRect(cx-bw/2,bottom-volume,bw,volume);
        const high=y(b.high),open=y(b.open),close=y(b.close);
        ctx.fillStyle=rising?up:down;
        ctx.fillRect(cx-.5,high,1,y(b.low)-high);
        ctx.fillRect(cx-bw/2,Math.min(open,close),bw,Math.max(1,Math.abs(open-close)));
      }
      if(stop===n){
        const last=bars[n-1],color=last.close>=last.open?up:down;
        line(x0,y(last.close),right,y(last.close),color+"99",[3,4]);
        if(feed.live&&last.ts>=feed.end){
          const py=clamp(y(last.close),10,priceFloor-10);
          ctx.fillStyle=color;ctx.fillRect(right,py-10,axis,20);
          label(price(last.close),right+6,py,"#0b1510");
        }
      }
      if(focus){
        const {peak,trough,recovery,depth}=focus;
        for(const [i,v,color] of [[peak,bars[peak].close,accent],[trough,focus.price,down],[recovery,bars[recovery]?.close,up]]){
          if(i==null||i<start||i>=stop)continue;
          dot(x(i),y(v),color);
          if(!anchors.length&&w>450){
            const py=i===trough?y(bars[i].low)+14:y(bars[i].high)-14;
            const nearOrder=groups.some(({main})=>Math.abs(x(main.bar)-x(i))<56&&main.buy===(i===trough));
            if(!nearOrder&&(i!==recovery||Math.abs(x(i)-x(peak))>96))
              tag(i===peak?"峰 "+price(v):i===trough?"谷 "+percent(depth):"收复",x(i),py,color,"#18241ff2");
          }
        }
        if(trough>=start&&trough<stop)dot(x(trough),ddY(depth),down);
      }
      if(mode==="range"&&first&&hover){
        ctx.fillStyle="#89bdff22";ctx.fillRect(x(first.index),0,x(hover.index)-x(first.index),ddFloor);
      }
      let marks=anchors;
      if(mode==="fib"&&first)marks=hover?[first,snap(hover)]:[first];
      if(marks.length===2){
        const [a,b]=marks,startX=Math.max(x0,Math.min(x(a.index),x(b.index)));
        const levels=fibonacci(a,b);
        line(x(a.index),y(a.price),x(b.index),y(b.price),ink,[3,4]);
        let last=-Infinity;
        for(const level of levels.sort((a,b)=>b.price-a.price)){
          const py=y(level.price);
          line(startX,py,right,py,level.color+"bf");
          if(py-last>=18){
            const msg=level.percent+"%  "+price(level.price);
            tag(msg,right-ctx.measureText(msg).width/2-7,py,level.color,"#101813ed");last=py;
          }
        }
      }
      if(cursor!=null){
        const cx=x(cursor);
        line(cx,0,cx,ddFloor,"#adc1be",[4,4]);
        if(pointerY<bottom)line(x0,pointerY,right,pointerY,"#adc1be",[4,4]);
        if(depths[cursor]!=null)dot(cx,ddY(depths[cursor]),ink);
      }
      if(groups.length)markOrders(groups,occupied,{label,bottom,hovered:orderHover?.main.index});
      const hit=!mode&&!drag&&(orderAt(hover)??(pinned&&orderHits.find(o=>o.main===pinned)));
      orderCard(hit,!drag&&!mode&&!listReview&&!!feed);
      for(const a of marks)dot(x(a.index),y(a.price),"#92bfff",6);
      ctx.restore();
      if(stop===n&&(!hit||Math.abs(y(bars[n-1].close)-hit.py)>=18)){
        const last=bars[n-1];
        tag(price(last.close),right,y(last.close),"#071410",last.close>=last.open?up:down,"left");
      }
      if(hit){
        const amount=orderPrice.format(hit.main.fill.price),tx=Math.min(right,w-Math.ceil(ctx.measureText(amount).width)-12);
        line(x0,hit.py,tx,hit.py,"#b7d8ff",[4,3]);
        tag(amount,tx,hit.py,"#102337","#b7d8ff","left");
      }
      if(cursor!=null){
        tag(stamp(cursor),x(cursor),h-14,"#101713","#d6dfdc");
        if(!hit&&pointerY<bottom)tag(price(plot.priceAt(pointerY)),right,clamp(pointerY,10,bottom),"#101713","#d6dfdc","left");
      }
    }

    // Leave room on either side of the played data. Even when the whole
    // sample fits on screen, a single candle can be dragged to the centre.
    function panLeft(value,width=span){
      const keep=Math.min(width*.45,Math.max(1,bars.length/2));
      return clamp(value,keep-width,bars.length-keep);
    }
    function previewLeft(value,width){
      return width>=bars.length?(bars.length-width)/2:clamp(value,-width*.04,bars.length-width*.96);
    }
    function zoom(factor,ratio=null){
      if(!bars.length)return;
      fitAll=false;
      if(feed.preview){
        const limit=fitSpan(bars.length);
        const next=clamp(span*factor,12,limit);
        if(next===limit)return fitLoaded();
        previewFit=false;
        const selected=selectedOrder==null?null:played.find(r=>r.index===selectedOrder)?.bar;
        const anchor=ratio??(selected!=null?clamp((selected+.5-left)/span,0,1):.5);
        left=previewLeft(ratio==null&&feed.following?bars.length-next*.96:left+(span-next)*anchor,next);
        span=next;hover=null;
        if(feed.following&&left+span<bars.length-.5){
          feed.following=false;updateStatus();notify();
        }
        paint();
        return;
      }
      if(browse){
        const prev=pendingView?.view??{start:viewStart(),width:span*barStep()};
        if(ratio==null){
          const fill=selectedOrder!=null&&!listReview?played.find(r=>r.index===selectedOrder):null;
          ratio=fill?clamp((fill.ts-prev.start)/prev.width,0,1):.5;
        }
        const width=Math.max(12*feed.step,prev.width*factor);
        const view=boundView(prev.start+(prev.width-width)*ratio,width);
        const part=viewWindow(feed,view,ui.chart.clientWidth);
        if(overview()||part.step>feed.step||pendingView){
          return changeView(view);
        }
        applyView(view);paint();
        if(view.fit){
          fitAll=buffer.expected<feed.expected;
          if(fitAll)coverage();
        }
        // Do not page through native history when a wheel gesture is
        // already on its way to a coarser view.
        clearTimeout(zoomTimer);
        if(feed.expected>1500&&(left<span/3||bars.length-left-span<span/3))
          zoomTimer=setTimeout(()=>{zoomTimer=null;ensureViewport();},90);
        else ensureViewport();
        return;
      }
      const next=clamp(Math.round(span*factor),12,Math.max(span,24,Math.ceil(bars.length*1.1)));
      left=panLeft(left+(span-next)*(ratio??.5),next);
      span=next;hover=null;
      if(feed.live){
        if(feed.following&&ratio==null)follow();
        else if(left+span<bars.length-.5)pinHead();
        moreCandles();
      }
      paint();
    }
    function point(e){
      const rect=ui.chart.getBoundingClientRect(),x=e.clientX-rect.left,y=e.clientY-rect.top;
      const bar=Math.floor((x-plot.x0)/plot.dx+left);
      return {x,y,index:clamp(bar,plot.start,plot.stop-1),empty:bar<0||bar>=bars.length};
    }
    function snap(p){
      const bar=bars[p.index],value=plot.priceAt(p.y);
      return {index:p.index,price:Math.abs(value-bar.low)<Math.abs(value-bar.high)?bar.low:bar.high};
    }
    function handle(p){
      return anchors.findIndex(a=>Math.hypot(plot.x(a.index)-p.x,plot.y(a.price)-p.y)<14);
    }
    function selectedBars(a,b){
      let lo=Math.min(a,b),hi=Math.max(a,b);
      // At whole-day zoom a single pixel may be a combined 10s candle.
      // Include its complete visible span, especially the last close.
      if(columnStride>1){
        const offset=i=>(feed.start/feed.step+i)%columnStride;
        if(lo>=plot.start)lo=Math.max(plot.start,lo-offset(lo));
        if(hi<plot.stop)hi=Math.min(plot.stop-1,hi+columnStride-1-offset(hi));
      }
      return [lo,hi];
    }
    function choose(p){
      if(feed.live&&p.index>=allBars.length&&["pick","range"].includes(mode)){
        ui.hint.textContent="当前 K 线尚未收盘，请选择左侧已收盘的 K 线。";return;
      }
      if(mode==="pick"){
        restartAt(p.index+1);
      }else if(mode==="fib"||mode==="range"){
        if(!first){first=snap(p);hint();paint();return;}
        let selection;
        if(mode==="fib"){
          const end=snap(p);
          if(end.price===first.price){ui.hint.textContent="请选择不同价位";return;}
          anchors=[first,end];
        }else{
          if(first.index===p.index){hint();return;}
          range=selectedBars(first.index,p.index);selected=null;
          if(feed.live){pinHead();range[1]=Math.min(allBars.length-1,range[1]);}
          // A zoomed-out bar can span many native candles. Clip partial
          // boundary bars to the actual report and keep the end exclusive.
          selection={start:barOpen(range[0]),
            end:Math.min(actualEnd(feed),buffer.end,bars[range[1]].ts+barStep()),
            symbol:feed.symbol,exchange:feed.exchange};
        }
        tool();render();
        if(selection)api.onRange?.(selection);
      }
    }
    ui.chart.onwheel=e=>{
      if(!plot||!e.deltaY||drag)return;
      e.preventDefault();
      zoom(e.deltaY<0?.8:1.25,clamp((point(e).x-plot.x0)/(plot.right-plot.x0),0,1));
    };
    ui.chart.oncontextmenu=e=>{
      if(e.pointerType==="touch"||drag?.touch)e.preventDefault();
    };
    ui.chart.onpointerdown=e=>{
      if(!plot||drag||e.button!==0||!e.isPrimary)return;
      const p=point(e);
      if(p.x>plot.right||mode&&p.empty)return;
      // Freeze before the first move so a replay tick cannot reset the
      // viewport or release a stationary press waiting to become a drag.
      pause();if(pendingView)cancelHistory();fitAll=false;
      ui.chart.setPointerCapture(e.pointerId);
      const anchor=mode?-1:handle(p);
      drag={...p,left,dx:plot.dx,lastX:p.x,anchor,initial:anchors[anchor],first,
        id:e.pointerId,touch:e.pointerType==="touch",moved:false};
      if(!mode&&anchor<0)ui.chart.style.cursor="grabbing";
      hover=null;paint();
    };
    function moveGesture(p){
      if(!drag.moved&&Math.hypot(p.x-drag.x,p.y-drag.y)<=4)return;
      drag.moved=true;
      if(drag.anchor>=0){
        const a=snap(p);
        if(anchors[1-drag.anchor].price!==a.price)anchors[drag.anchor]=a;
        renderFib();
      }else if(!mode){
        if(feed.preview){previewFit=false;}
        if(feed.preview&&feed.following){feed.following=false;updateStatus();notify();}
        listReview=true;
        hover=null;
        // Ignore travel past the boundary. When more history arrives, the
        // next movement should not suddenly apply the discarded distance.
        const delta=p.x-drag.lastX;
        drag.lastX=p.x;
        left=panLeft(left-delta/drag.dx);
        if(feed.live){pinHead();moreCandles();}
        if(browse)ensureViewport();
        else if(feed.continuous&&left<10&&delta>0)requestHistory();
      }else if(!first&&mode!=="pick"){
        first=snap(drag);hint();
      }
    };
    ui.chart.onpointermove=e=>{
      if(!plot||!e.isPrimary||drag&&drag.id!==e.pointerId)return;
      const p=point(e);
      if(drag){
        if(mode||drag.anchor>=0)hover=p;
        moveGesture(p);
      }else{
        const hit=orderAt(p);
        hover=p.x>plot.right||p.empty&&!hit?null:p;
        ui.chart.style.cursor=!mode&&handle(p)>=0?"move":hit?"pointer":"";
      }
      paint();
    };
    ui.chart.onpointerup=e=>{
      if(!plot||!drag||drag.id!==e.pointerId)return;
      const p=point(e);
      moveGesture(p);
      const tap=!mode&&!drag.moved&&drag.anchor<0;
      const panned=browse&&drag.moved&&!mode&&drag.anchor<0;
      if(panned)locateCentre();
      drag=null;ui.chart.style.cursor="";
      if(panned&&overview())ensureViewport();
      if(tap){
        const hit=orderAt(p);
        if(hit){
          const prev=hit.rows.findIndex(row=>row.index===selectedOrder);
          focusOrder(hit.rows[(prev+1)%hit.rows.length].index,true);
          return;
        }
        if(selectedOrder!=null){selectedOrder=null;notify();}
      }
      choose(p);paint();
    };
    ui.chart.onpointercancel=ui.chart.onlostpointercapture=e=>{
      if(!drag||drag.id!==e.pointerId)return;
      if(drag.anchor>=0){anchors[drag.anchor]=drag.initial;renderFib();}
      else if(mode){first=drag.first;hint();}
      else left=drag.left;
      drag=null;hover=null;ui.chart.style.cursor="";paint();
    };
    ui.chart.onpointerleave=e=>{
      if(drag||floatOrder.contains(e.relatedTarget))return;
      hover=null;ui.chart.style.cursor="";paint();
    };
    ui.chart.ondblclick=()=>{if(!mode)ui.fit.click();};
    for(const name of ["pick","range","fib"])ui[name].onclick=()=>{
      tool(mode===name?"":name);ui.chart.focus({preventScroll:true});
      ui.clear.disabled=!mode&&!anchors.length&&!range;
    };
    ui.clear.onclick=()=>{resetStudy();render();};
    ui.reverse.onclick=()=>{anchors.reverse();renderFib();paint();};
    ui.remove.onclick=()=>{anchors=[];tool();render();};
    ui.ma.onclick=()=>{showMA=!showMA;pressed(ui.ma,showMA);paint();};
    ui.in.onclick=()=>zoom(.8);ui.out.onclick=()=>zoom(1.25);
    function fitLoaded(){
      if(feed.preview)previewFit=true;
      span=fitSpan(bars.length);
      left=browse?panLeft((bars.length-span)/2):0;
      hover=null;paint();
    }
    ui.fit.onclick=()=>{
      if(feed?.preview)return fitLoaded();
      if(browse){
        const view=boundView(feed.start,feed.end-feed.start);
        if(overview()||viewWindow(feed,view,ui.chart.clientWidth).step>feed.step)
          return changeView(view,{immediate:true});
        cancelHistory();
      }
      fitLoaded();
      fitAll=browse&&buffer.expected<feed.expected;
      if(fitAll){coverage();ensureViewport();}
    };
    ui.export.onclick=download;
    ui.min.onchange=renderList;
    ui.basis.onchange=()=>{selected=null;render();};
    ui.expand.onclick=()=>expand(!root.classList.contains("ir-expanded"));
    function changeDate(){
      if(!feed?.continuous)return load();
      const date=Date.parse(ui.date.value+"T00:00:00Z")/1000-offset();
      const secs=(Math.max(feed.start,clock-feed.step)+offset())%86400;
      moveTo(clamp(date+secs+feed.step,feed.start+feed.step,feed.end));
    }
    function switchScope(nextBrowse){
      if(!period)return;
      if(samePeriod()){
        if(browse===nextBrowse)return;
        pause();
        browse=nextBrowse;syncPeriod();
        return moveTo(clock);
      }
      const keep=feed?.exchange===(period.exchange||"gate")&&feed.symbol===period.symbol&&clock>period.start&&clock<=period.end;
      open({symbol:period.symbol,exchange:period.exchange||"gate",interval,ts:keep?clock-1:period.start,
        until:keep?clock:undefined,startPeriod:true,browse:nextBrowse});
    }
    ui.browse.onclick=()=>switchScope(true);
    ui.whole.onclick=()=>switchScope(false);
    ui.single.onclick=()=>{
      if(!continuous&&!feed?.multiDay)return;
      continuous=false;originTime=null;load(feed?clamp(clock,actualStart(feed),actualEnd(feed)):clock);
    };
    ui.begin.onclick=()=>{
      if(!period)return;
      originTime=null;
      if(samePeriod())moveTo(feed.start+feed.step);
      else open({symbol:period.symbol,exchange:period.exchange||"gate",interval,ts:period.start,startPeriod:true});
    };
    ui.market.onsubmit=e=>{e.preventDefault();changeMarket();};
    ui.venue.onchange=()=>{changeMarket();catalog();};
    ui.symbol.onfocus=catalog;
    ui.symbol.onchange=()=>{if(ui.symbol.value.trim())changeMarket();};
    ui.date.onchange=()=>{if(ui.date.value&&ui.date.validity.valid)changeDate();};
    ui.zone.onchange=()=>{
      if(channel)return latest();
      if(clock!=null)ui.date.value=day(continuous?Math.max(period.start,clock-1):clock-1,offset());
      if(ui.date.value>currentDay())ui.date.value=currentDay();
      load(clock);
    };
    ui.yesterday.onclick=()=>{ui.date.stepDown();changeDate();};
    ui.tomorrow.onclick=()=>{ui.date.stepUp();changeDate();};
    for(const button of frameButtons)button.onclick=()=>{
      if(button.disabled||button.value===interval||!ui.market.reportValidity())return;
      if(feed?.preview)return api.onReplayFrame?.(replayFrames[button.value]);
      interval=button.value;
      if(channel)latest({interval});else load();
    };
    ui.play.onclick=toggle;
    ui.speed.onchange=()=>{if(playing)schedule();};
    ui.back.onclick=()=>advance(-1);ui.next.onclick=()=>advance(1);
    ui.reset.onclick=()=>{freezeHead();pause();if(feed.continuous)moveTo(beginning());else seek(origin);};
    ui.end.onclick=()=>{
      if(feed.live)return ui.live.click();
      if(feed.continuous)return moveTo(feed.end);
      pause();seek(allBars.length);ui.fit.click();
    };
    ui.progress.oninput=()=>{
      freezeHead();pause();
      const value=Number(ui.progress.value);
      if(!feed.continuous)return seek(value);
      const until=feed.start+value*feed.step;
      if(until>buffer.start&&until<=buffer.end)return moveTo(until);
      const ts=Math.max(actualStart(feed),until-feed.step);
      ui.clock.textContent=day(ts,feed.offset).slice(5)+" "+time(ts,feed.offset,feed.step<60);
      ui.count.textContent=value+" / "+feed.expected;
      scrub=setTimeout(()=>moveTo(until),130);
    };
    ui.time.onfocus=pause;
    ui.time.onchange=()=>{
      if(!feed||!ui.time.value)return;
      freezeHead();
      const [hours,minutes,sub=0]=ui.time.value.split(":").map(Number);
      const seconds=hours*3600+minutes*60+sub;
      if(feed.continuous){
        const midnight=Date.parse(ui.date.value+"T00:00:00Z")/1000-offset();
        originTime=clamp(midnight+Math.floor(seconds/feed.step)*feed.step+feed.step,feed.start+feed.step,feed.end);
        return moveTo(originTime);
      }
      const midnight=feed.multiDay?Date.parse(ui.date.value+"T00:00:00Z")/1000-offset():feed.start;
      const start=midnight+Math.floor(seconds/feed.step)*feed.step;
      restartAt(prefix(allBars,feed.step,start+feed.step));
    };
    document.addEventListener("keydown",e=>{
      if(!active||e.altKey||e.metaKey||e.ctrlKey||e.defaultPrevented||
        document.querySelector("dialog[open]")||e.target.closest("#view-backtest"))return;
      if(e.key==="Escape"){
        if(mode)tool();
        else if(root.classList.contains("ir-expanded"))expand(false);
        else {pause();hover=null;selectedOrder=null;notify();paint();}
        return;
      }
      if(!feed||feed.preview||e.target.closest("input,select,textarea,[contenteditable],[role=separator]"))return;
      if(e.key===" "&&e.target.closest("button")&&e.target!==ui.play)return;
      const action={" ":toggle,ArrowRight:()=>advance(1),ArrowLeft:()=>advance(-1),
        Home:()=>ui.reset.click(),End:()=>ui.end.click()}[e.key];
      if(typeof action==="function"){e.preventDefault();if(!e.repeat||e.key!==" ")action();}
    });
    document.addEventListener("visibilitychange",()=>{if(document.hidden)pause();});
    if(window.ResizeObserver){
      new ResizeObserver(paint).observe(ui.chart);
      new ResizeObserver(()=>{
        if(active&&studyPending&&ui.stats.checkVisibility?.()!==false)render();
      }).observe(ui.stats);
    }
    else window.addEventListener("resize",paint);
    return {open,latest,close,pause,focusOrder,updateOrders,syncPeriod,beginPreview,preview,followPreview,endPreview};
  }
})();
