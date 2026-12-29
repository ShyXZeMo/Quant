"use strict";

// A formula reading is indicative. Only task records can supply execution receipts.
function utHullChartRule(profile){
  if(!profile?.score_only)return null;
  const one=model=>{
    const factors=model?.factors?.filter(f=>f.weight>0)||[];
    const f=factors[0];
    return factors.length===1&&f.metric==="custom_indicator"&&f.score_formula?.replace(/\s/g,"")==="100*x"&&f.sample_minutes?.length===1?f:null;
  };
  const ut=one(profile.direction_score),hull=one(profile.regime_score);
  const definitions=profile.indicator_library||[];
  if(!ut||!hull||ut.sample_minutes[0]!==hull.sample_minutes[0]||!profile.score_directions||
     !definitions.some(d=>d.id===ut.metric_id&&/^\s*UTCROSS\s*\(/i.test(d.expression))||
     !definitions.some(d=>d.id===hull.metric_id))return null;
  return {minutes:ut.sample_minutes[0],ut:ut.metric_id,hull:hull.metric_id,
    permission:profile.trade_direction||profile.execution_modules?.market?.direction||"both",
    long:profile.direction_score.long_threshold,short:profile.direction_score.short_threshold,
    up:profile.regime_score.up_threshold,down:profile.regime_score.down_threshold,directions:profile.score_directions};
}
function utHullChartSide(rule,ut,hull){
  if(!Number.isFinite(ut)||!Number.isFinite(hull)||!rule)return null;
  const regime=hull*100>=rule.up?"trend_up":hull*100<=rule.down?"trend_down":"range";
  const side=ut>0&&ut*100>=rule.long?"long":ut<0&&ut*100<=rule.short?"short":null;
  return side&&[side,"both"].includes(rule.permission||"both")&&[side,"both"].includes(rule.directions[regime])?side:null;
}
function chartFillGroups(fills,symbol,frame){
  const buckets=new Map();
  for(const f of fills){
    if(f.symbol!==symbol||!["entry","exit"].includes(f.kind)||!["long","short"].includes(f.side)||
       !["gate_fill","order_average","paper"].includes(f.source)||!Number.isFinite(f.ts)||!(f.price>0&&f.qty>0))continue;
    const ts=Math.floor(f.ts/frame)*frame;
    if(!buckets.has(ts))buckets.set(ts,[]);
    buckets.get(ts).push(f);
  }
  return buckets;
}
// A quote at a boundary starts a window. A sample or close there ends the previous one.
function chartSignalWindow(ts,timing,span){
  if(!span)return ts;
  return (timing==="close"?Math.ceil(ts/span)-1:Math.floor(ts/span))*span;
}
function chartSignalLookup(records){
  const windows=new Map();
  return (event,span)=>{
    if(!records.length)return false;
    if(!windows.has(span)){
      const index=new Map();
      for(const row of records){
        const key=chartSignalWindow(row.ts,row.timing,span);
        if(!index.has(key))index.set(key,[]);
        index.get(key).push(row);
      }
      windows.set(span,index);
    }
    const key=chartSignalWindow(event.ts,event.timing,span);
    return windows.get(span).get(key)?.some(row=>row.side===event.side&&
      (!row.profileId||!event.profileId||row.profileId===event.profileId)&&
      (!row.version||!event.version||row.version===event.version))??false;
  };
}
function chartTriggerGroups(records,frame,replay=[]){
  const groups=new Map();
  const actual=Array.from(records);
  const hasActual=chartSignalLookup(actual);
  for(const record of [...actual,...replay]){
    if(!Number.isFinite(record.ts)||![1,-1].includes(record.side))continue;
    if(record.replay&&hasActual(record,record.span))continue;
    const ts=chartSignalWindow(record.ts,record.timing,frame);
    if(!groups.has(ts))groups.set(ts,[]);
    groups.get(ts).push(record);
  }
  return groups;
}
const chartIsAdd=f=>f.kind==="entry"&&(f.action==="add"||["manual_add","factor_add"].includes(f.reason));
const chartFillLabel=f=>(f.reason==="manual_add"?"手动加":chartIsAdd(f)?"加":f.kind==="entry"?"开":"平")+(f.side==="long"?"多":"空");
const chartMarkerTime=new Intl.DateTimeFormat("zh-CN",{timeZone:"Asia/Shanghai",month:"2-digit",day:"2-digit",
  hour:"2-digit",minute:"2-digit",second:"2-digit",hourCycle:"h23"});
const chartHistoryTime=new Intl.DateTimeFormat("zh-CN",{timeZone:"Asia/Shanghai",year:"numeric",month:"2-digit",day:"2-digit",
  hour:"2-digit",minute:"2-digit",second:"2-digit",hourCycle:"h23"});
function chartTriggerTime(ts,timing,formatter=chartMarkerTime){
  const ms=Math.floor(ts*1000);
  return formatter.format(ms)+(timing==="quote"&&!Number.isInteger(ts)?"."+String(ms%1000).padStart(3,"0"):"");
}
const chartMarkerPrice=new Intl.NumberFormat("zh-CN",{minimumFractionDigits:2,maximumFractionDigits:20});
const chartQuantity=new Intl.NumberFormat("zh-CN",{maximumFractionDigits:20});
const chartBarTime=new Intl.DateTimeFormat("zh-CN",{timeZone:"Asia/Shanghai",month:"2-digit",day:"2-digit",
  hour:"2-digit",minute:"2-digit",hourCycle:"h23"});

// A touch starts as navigation. Only a stationary, single contact may become inspection.
function chartLongPress(inspect){
  let start=null,timer=null,held=false;
  function cancel(){
    clearTimeout(timer);start=null;timer=null;held=false;
  }
  function arm(ev){
    cancel();
    if(ev.pointerType!=="touch"||ev.isPrimary===false)return;
    start=ev;
    timer=setTimeout(()=>{
      held=true;
      inspect(start);
    },420);
  }
  function move(ev){
    if(!start||ev.pointerId!==start.pointerId)return false;
    if(held){inspect(ev);return true;}
    if(Math.hypot(ev.clientX-start.clientX,ev.clientY-start.clientY)>8)cancel();
    return false;
  }
  return {arm,move,cancel,get held(){return held;}};
}

function chartTipRow(label,value){
  const row=document.createElement("div"),key=document.createElement("span"),number=document.createElement("b");
  key.textContent=label;number.textContent=value;row.append(key,number);
  return row;
}

function placeChartTip(box,plot,x,y,touch=false){
  const width=box.offsetWidth,height=box.offsetHeight;
  const left=plot.left,right=plot.right-width,bottom=plot.bottom-height;
  // In a short chart let the glass overlap the toolbar before the time axis or the panel below.
  const top=Math.max(3,Math.min(plot.top,bottom));
  // On a phone stay opposite the finger. On desktop follow the pointer until the plot edge.
  const roomLeft=x-left>=width+10;
  const preferLeft=roomLeft&&(touch?x>(plot.left+plot.right)/2:x+12>right);
  const maxX=Math.max(right,Math.min(x+12,box.offsetParent.clientWidth-width-4));
  const atX=touch?(preferLeft?left:maxX):preferLeft?x-width-12:x+12;
  const atY=touch||y==null?top:y-height/2;
  let px=Math.max(left,Math.min(atX,maxX)),py=Math.max(top,Math.min(atY,bottom));
  // Prefer the usual position on a tie. Only try corners on the same side of
  // the pointer so the tooltip cannot jump across the inspected candle.
  if(plot.obstacles?.length){
    const covered=(cx,cy)=>{
      let overlap=0;
      for(const r of plot.obstacles){
        if(r.right<=cx||r.left>=cx+width)continue;
        overlap+=Math.max(0,Math.min(r.bottom,cy+height)-Math.max(r.top,cy));
      }
      return overlap;
    };
    let best=covered(px,py);
    const edge=preferLeft?left:Math.max(left,maxX);
    for(const cx of [px,edge])for(const cy of [top,Math.max(top,bottom)]){
      const area=covered(cx,cy);
      if(area<best){px=cx;py=cy;best=area;}
    }
  }
  box.style.transform="translate3d("+Math.round(px)+"px,"+Math.round(py)+"px,0)";
}

function createCandleTip(id,volumeUnit=()=>"张"){
  const box=document.createElement("div"),time=document.createElement("time"),fields=document.createElement("div");
  box.id=id;box.className="tc-candle-tip";box.hidden=true;box.setAttribute("role","tooltip");
  const extras=document.createElement("div");
  extras.className="tc-tip-extra";
  box.append(time,fields,extras);
  const numbers=[];
  for(const [key,label] of [["open","开"],["high","高"],["low","低"],["close","收"],["volume","量"]]){
    const row=chartTipRow(label,""),value=row.lastElementChild;
    value.dataset.field=key;numbers.push([key,value]);fields.append(row);
  }
  let previous=null,extraKey="";
  function show(bar,plot,x,y,touch=false,rows=[]){
    if(previous!==bar){
      previous=bar;
      const date=new Date(Number(bar.ts)*1000);
      time.dateTime=date.toISOString();
      time.textContent=chartBarTime.format(date);
      for(const [key,number] of numbers){
        // Hide floating-point noise from summed volume and generated prices.
        // Significant digits also preserve small quotes below one cent.
        const value=Number(Number(bar[key]).toPrecision(15));
        number.textContent=key==="volume"?chartQuantity.format(value)+" "+volumeUnit():chartMarkerPrice.format(value);
      }
    }
    const key=JSON.stringify(rows);
    if(key!==extraKey){
      extraKey=key;
      extras.replaceChildren(...rows.map(([name,value])=>chartTipRow(name,value)));
    }
    box.hidden=false;
    box.classList.toggle("tc-tip-tight",plot.bottom-plot.top<116);
    extras.hidden=!rows.length||plot.bottom-plot.top<115+rows.length*16;
    placeChartTip(box,plot,x,y,touch);
  }
  return {box,show};
}

function chartSignalTags(triggers,side,bar,frame,latest){
  const tags=triggers.map(row=>{
    const buy=row.side===1;
    if(row.replay){
      const close=row.timing==="close",time=chartTriggerTime(row.ts,row.timing),side=buy?"多":"空";
      const priceLabel=close?"收盘价":"首触价";
      const rows=[["回放"+side,time],[priceLabel,chartMarkerPrice.format(row.price)]];
      const sample=row.sample;
      if(sample&&sample.side!==row.side&&Number.isFinite(sample.ts)&&Number.isFinite(sample.price)){
        rows.push([row.poll+"秒采样"+(sample.side===1?"多":"空"),chartMarkerTime.format(sample.ts*1000).slice(-8)],
          ["采样价",chartMarkerPrice.format(sample.price)]);
      }
      const basis=close?"收盘确认":sample?.side===row.side?"逐笔首触":sample?"采样为估算":"估算采样未命中";
      const note=[basis,"回放未下单",...(Array.isArray(row.notes)?row.notes:[])].join(" · ");
      return {buy,at:row.ts,barTs:bar.ts,replay:true,price:row.price,priceLabel:"回放"+priceLabel,rows,note,detail:rows.map(pair=>pair.join(" ")).join("\n")+"\n"+note};
    }
    const delayed=Number.isFinite(row.firstTs)&&row.firstTs!==row.ts;
    const price=Number(row.price);
    const label=(row.confirmed?row.adding?"任务加":"任务开":row.timing==="quote"?"盘中":row.timing==="close"?"收盘":"触发")+(buy?"多":"空");
    const time=chartTriggerTime(row.ts,row.timing);
    const lines=[label+(row.confirmed?" · 确认时间 ":" · 触发时间 ")+time];
    const rows=[[label,time]];
    // Some opportunities are first evaluated after the signal began.
    if(delayed){
      const first=chartTriggerTime(row.firstTs,row.timing);
      lines.push("首次评估 "+first);rows.push(["首评",first]);
    }
    const priceLabel=row.confirmed?"确认价":delayed?"首次评估价":"触发价",known=Number.isFinite(price)&&price>0;
    const amount=known?chartMarkerPrice.format(price):"未记录";
    rows.push([priceLabel,amount]);
    lines.push(priceLabel+(known?" "+amount+" USDT":"未记录"));
    if(row.status==="blocked")rows.push(["入场","已拦截"]);
    if(row.detail)lines.push(row.detail);
    // A delayed first evaluation isn't a price observation at the original trigger.
    return {buy,at:row.ts,origin:row.origin,orderId:row.orderId,barTs:bar.ts,confirmed:row.confirmed,adding:row.adding,
      taskRecord:true,status:row.status,price:known&&(row.confirmed||!delayed)?price:null,priceLabel,rows,note:row.detail,detail:lines.join("\n")};
  });
  const buy=side==="long";
  if(!side||tags.some(tag=>tag.buy===buy))return tags;

  // The chart has snapshots and candle boundaries, never an inferred intrabar first touch.
  const end=bar.ts+frame,asOf=latest?.as_of;
  const inBar=Number.isFinite(asOf)&&asOf>=bar.ts&&asOf<end;
  const forming=latest?.forming||inBar;
  const stamp=forming&&!inBar?null:chartMarkerTime.format((forming?asOf:end)*1000);
  const clock=(forming?"快照时间":"收盘时间")+(stamp?" "+stamp:"未记录");
  const label=(forming?"盘中指标预览":"指标预览")+(buy?"多":"空")+" · UT Bot + Hull";
  const rows=[["预览"+(buy?"多":"空"),stamp||"时间未记录"],
    [latest?.stale?"旧快照参考价":forming?"盘中参考价":"收盘参考价",chartMarkerPrice.format(bar.close)]];
  tags.push({buy,preview:true,price:bar.close,priceLabel:"预览参考价",rows,detail:label+"\n"+clock+(latest?.stale?"（旧快照）":"")+"\n"+
    (forming?"盘中参考价 ":"收盘参考价 ")+chartMarkerPrice.format(bar.close)+" USDT"});
  return tags;
}

function a1Direction(buy){return buy?"做多":"做空";}
function appendA1Correction(rows,buy,raw){
  if([1,-1].includes(raw)&&(raw===1)!==buy)
    rows.push(["方向修正",(raw===1?"原始多":"原始空")+" → "+a1Direction(buy)]);
}
function chartObservation(live,barTs,source=live.pulse){
  const {side,stage,adding,pulse}=live.marker,buy=side===1;
  const at=stage==="candidate"&&pulse?pulse:live.ts;
  const original=source?.ts===pulse&&source?.side===side?source:null;
  // Repeated waiting observations belong to the original crossing. Never
  // label a later heartbeat price as the price of that crossing.
  const price=at===live.ts?live.marker.price:original?.price??null;
  const label=stage==="candidate"?"任务"+a1Direction(buy):(adding?"待加":"待开")+(buy?"多":"空");
  const rows=[[label,chartTriggerTime(at,"quote")]];
  if(stage==="candidate")appendA1Correction(rows,buy,original?.raw_side);
  if(pulse&&pulse!==at)rows.push(["信号时间",chartTriggerTime(pulse,"quote")]);
  if(Number.isFinite(price)&&price>0)rows.push(["采样价",chartMarkerPrice.format(price)]);
  if(at!==live.ts){
    if(!price)rows.push(["触发价","未记录"]);
    rows.push(["最新采样",chartTriggerTime(live.ts,"quote")]);
    if(live.marker.price>0)rows.push(["最新价",chartMarkerPrice.format(live.marker.price)]);
  }
  const note=live.label+" · 当前采样，非成交标记";
  return {buy,at,origin:pulse||live.pulse?.ts||live.ts,barTs,observation:true,adding,rows,note,price,priceLabel:"采样价",
    detail:rows.map(pair=>pair.join(" ")).join("\n")+"\n"+note};
}

const chartExitNames={
  target:["TP","止盈"],partial_take:["TP","分批止盈"],scale_out:["TP","分仓止盈"],
  factor_giveback:["TP","回撤止盈"],giveback:["TP","回撤止盈"],trailing_stop:["TP","跟踪止盈"],
  trailing_profit:["TP","跟踪止盈"],trailing_gap:["TP","跟踪止盈跳空"],trail:["TP","跟踪止盈"],
  stop:["SL","止损"],stop_gap:["SL","跳空止损"],exchange_stop:["SL","交易所止损"],
  factor_exit:["平","规则退出"],rule:["平","分仓规则退出"],lot_reduce:["减","分仓减仓"],
  manual_close:["平","手动平仓"],timeout:["平","持仓到期"],max_hold:["平","持仓到期"],
  exchange_liquidation:["强","交易所强平"],risk_halt:["平","风控退出"]
};
function chartExit(reason){
  return Object.hasOwn(chartExitNames,reason)?chartExitNames[reason]:["平","平仓"];
}

const directionPage=30*86400;
function terminalHistoryStart(){
  const file=QuantDesk.archive();
  return file?file.from-file.interval_secs:QuantDesk.network()==="sample"?1546300800:1514764800;
}
// Calibrated A1 requires the full position and confirmation path, even on an
// older desk. Never downgrade this chart to an indicator-only snapshot.
function chartConfirmedA1(profile){
  return Boolean(profile?.execution_modules&&!profile.execution_modules.context);
}
function a1NoTradingHistory(profile){
  return chartConfirmedA1(profile)||Boolean(profile?.a1_full);
}
function validA1Page(page,profile){
  return page?.confirmed_only===true&&!page.candidate_only&&page.profile_id===profile.id&&page.symbol==="ETH_USDT"&&
    !!page.replay_revision&&page.simulated===true&&
    Array.isArray(page.rows)&&page.rows.every(r=>r?.simulated===true&&Number.isSafeInteger(r.ts)&&
      (r.kind==null||r.kind==="pilot"||r.kind==="reserve"&&Number.isSafeInteger(r.pilot_ts)&&r.pulse<=r.pilot_ts&&r.pilot_ts<r.ts)&&
      Number.isSafeInteger(r.pulse)&&r.pulse>0&&r.pulse<=r.ts&&[1,-1].includes(r.side)&&Number.isFinite(r.price)&&r.price>0)&&
    Array.isArray(page.coverage)&&page.coverage.length>0&&
    page.coverage.every(w=>Number.isFinite(w.start)&&Number.isFinite(w.end)&&w.end>w.start)&&
    (page.covered==null||Array.isArray(page.covered)&&page.covered.every(w=>Number.isFinite(w?.start)&&Number.isFinite(w.end)&&w.end>w.start))&&
    !!page.replay_stats;
}
function chartA1Money(value){
  return Number.isFinite(value)?(value>0?"+":"")+value.toFixed(2):"—";
}
function chartSignalSnapshot(profile){
  if(!profile?.execution_modules||chartConfirmedA1(profile))return profile;
  const {execution_modules:modules,...source}=profile;
  const direction=modules.market?.direction;
  if(!source.rules&&direction&&direction!=="both")source.trade_direction=direction;
  return source;
}
function chartSignalContract(profile){
  return profile?.projection?.context?.contract||profile?.execution_modules?.context?.contract||profile?.rules?.contract||
    profile?.a1_full?.contract||(profile?.execution_modules?"ETH_USDT":null);
}
function chartRefreshDelay(now,followSignals,seconds=300){
  const ms=seconds*1000;
  return followSignals?Math.min(10000,ms-(now-1200)%ms):10000;
}
function directionInterval(profile,frame,choice){
  if(profile?.projection?.context?.interval)return profile.projection.context.interval;
  if(chartConfirmedA1(profile))return 10;
  if((!profile?.rules&&profile?.score_timing!=="intrabar")||frame>3600)return 300;
  if(choice===10&&frame<=900)return 10;
  return choice===300?300:60;
}
const sampleLabel=seconds=>({10:"10 秒",60:"1 分钟",300:"5 分钟",900:"15 分钟",1800:"30 分钟",3600:"1 小时"})[seconds]||seconds+" 秒";
function recordedWindows(job,from,until){
  const {seconds}=job,width=Math.min(30*86400,seconds*10000);
  const windows=[],left=Math.max(from,job.start);
  let end=Math.min(until,job.end);
  while(end>left){
    const grid=Math.floor((end-1)/width)*width;
    const start=Math.max(grid,job.start);
    windows.push({key:"recorded/"+job.id+"/"+grid,start,end:Math.min(job.end,grid+width),seconds,width});
    end=start;
  }
  return windows;
}
// Request just the visible windows. A page containing a partial response
// is revisited even if the user leaves the mouse and time range still.
function projectionWindows(from,stop,now,seconds){
  const width=directionPage,windows=[];
  let end=Math.min(Math.floor((now-1)/seconds)*seconds,stop);
  while(end>from){
    const start=Math.floor((end-1)/width)*width;
    const visible=[Math.max(start,from),Math.min(stop,end)];
    if(visible[0]<visible[1])windows.push({start,end,width,seconds,visible,projection:true,key:"projected/"+start});
    end=start;
  }
  return windows;
}

function projectionGroups(pages,frame,from,until){
  const map=new Map(),seen=new Set(),coverage=chartCoverage(pages);
  let longs=0,shorts=0,latest=0,estimated=false,repair="",early=false;
  for(const page of pages){
    if(!page.projection)continue;
    const chart=page.chart;
    latest=Math.max(latest,page.latest_ts||0,chart?.latest||0);
    const progress=page.history_repair;
    if(chart?.pending||(progress&&progress.state!=="complete"&&progress.until>from&&progress.through<until))
      repair=chart?.retry||progress?.state==="retry"?"等待补读行情":"后台补算中";
    if(chart?.reason&&!repair)repair=chart.reason;
    for(const overlay of [false,true]){
      if(overlay&&!chart)continue;
      const intervals=overlay?chart.coverage:page.coverage;
      const replay=overlay?chart.estimated:page.replayed||[];
      if(replay.some(r=>r.end>from&&r.start<until))estimated=true;
      if(overlay&&replay.some(r=>r.source==="earlier"&&r.end>from&&r.start<until))early=true;
      for(const {ts:at,pulse,side,price} of overlay?chart.rows:page.rows){
        if(!Number.isFinite(at)||at<page.start||at>=page.end||at<from||at>=until||
            !Number.isSafeInteger(pulse)||pulse<=0||pulse>at||![1,-1].includes(side)||
            !Number.isFinite(price)||price<=0||!intervals.some(([a,b])=>at>=a&&at<b))continue;
        const id=at+"/"+pulse+"/"+side;
        if(seen.has(id))continue;
        seen.add(id);
        const ts=chartSignalWindow(at,"quote",frame),buy=side===1;
        const recovered=replay.find(r=>at>=r.start&&at<r.end);
        if(overlay&&!recovered)continue;
        if(buy)longs++;else shorts++;
        const rows=[["历史"+(buy?"多":"空"),chartTriggerTime(at,"quote",chartHistoryTime)],["确认价",chartMarkerPrice.format(price)]];
        if(pulse<at)rows.push(["原始信号",chartTriggerTime(pulse,"quote",chartHistoryTime)]);
        const source=recovered?.source==="earlier"?"历史模型 · 估算":overlay?"预览补算 · 估算":
          recovered?"历史补算 · 估算":"校准归档 · 分仓前";
        rows.push(["信号来源",source]);
        if(recovered?.trained_until)rows.push(["模型训练截至",chartHistoryTime.format(recovered.trained_until*1000)]);
        if(recovered)rows.push(["行情精度",sampleLabel(recovered.seconds)+(recovered.prints?"逐笔合成":" K 线")+" · "+sampleLabel(recovered.marks)+"标记价"]);
        const note=page.profile_id+" · "+sampleLabel(recovered?.seconds||page.sample_seconds)+"采样 · 校准后，分仓前 · 非实际成交";
        const tag={buy,at,barTs:ts,historic:true,observation:true,projected:true,estimated:!!recovered,price,priceLabel:"历史确认价",rows,note,
          profileId:page.profile_id,version:page.profile_fingerprint,detail:rows.map(pair=>pair.join(" ")).join("\n")+"\n"+note};
        if(!map.has(ts))map.set(ts,[]);
        map.get(ts).push(tag);
      }
    }
  }
  for(const tags of map.values())tags.sort((a,b)=>b.at-a.at);
  map.counts={longs,shorts};map.latest=latest;
  const closed=Math.min(until,Math.floor((Date.now()/1000-1)/(pages[0]?.sample_seconds||60))*(pages[0]?.sample_seconds||60));
  const span=coverage.reduce((sum,[a,b])=>sum+Math.max(0,Math.min(b,closed)-Math.max(a,from)),0);
  map.estimateLabel=early?"历史模型估算":estimated?"历史估算":"";
  map.rangeNote=[map.size?"":map.estimateLabel,
    repair||(span<=0?"此区间无信号归档":span<closed-from?"部分区间无归档":"")].filter(Boolean).join(" · ");
  return map;
}

function directionWindows(from,stop,frame,now,seconds){
  const width=seconds===10?21600:frame<=300?86400:frame<=900?172800:frame<=3600?432000:directionPage;
  const closed=Math.floor((now-(seconds===10?1:0))/seconds)*seconds,windows=[];
  let end=Math.min(closed,Math.ceil(stop/width)*width);
  while(end>from){
    const start=Math.floor((end-1)/width)*width;
    windows.push({start,end,width,seconds,key:seconds+"/"+width+"/"+start});
    end=start;
  }
  return windows;
}
function a1RangeWindows(from,stop,now,follow=false){
  // Reuse the same range across candle changes. Include the boundary sample
  // and warm a full day so even a 1m chart can locate a prior signal.
  const day=86400,origin=follow?Math.min(from,now-day):from;
  const first=Math.max(terminalHistoryStart(),Math.floor((origin+28800)/day)*day-28800-10),windows=[];
  let end=Math.min(Math.floor((now-1)/10)*10,Math.ceil(stop/10)*10);
  while(end>first){
    const start=end-first<=directionPage?first:Math.max(first,Math.floor((end-1)/directionPage)*directionPage);
    windows.push({start,end,seconds:10,width:directionPage,key:"a1-range/"+start});
    end=start;
  }
  return windows;
}
function a1AutomaticAllowed(view,profile){
  if(view?.running!==true)return false;
  const bound=Object.hasOwn(view,"confirmedReplayProfile")?view.confirmedReplayProfile:view.profile;
  return profile===bound;
}
function a1StageStart(start,end,previous){
  // A wider projection replaces the shorter one. Do not splice rows from
  // different portfolio simulations, or restart a strategy at a page edge.
  const span=previous==null?86400:Math.max(86400,(end-previous)*4);
  return end-start<=span+900?start:Math.max(start,Math.floor((end-span)/900)*900-10);
}
function chartDefaultCount(width,frame,confirmed){
  const regular=Math.max(28,Math.min(125,Math.floor(width/9)));
  return confirmed&&frame>=900?Math.max(regular,Math.ceil(86400/frame)):regular;
}
function a1RangeCovered(pages,from,end){
  let cursor=from;
  const spans=pages.flatMap(p=>p.covered||[]).sort((a,b)=>a.start-b.start);
  for(const w of spans){
    if(w.start>cursor)break;
    cursor=Math.max(cursor,w.end);
    if(cursor>=end)return true;
  }
  return cursor>=end;
}
function reconcileA1Pages(pages,key,page,range){
  for(const [id,saved] of pages){
    if(id===key||!saved.coverage)continue;
    const conflict=!range?saved.replay_revision!==page.replay_revision:
      saved.coverage.some(a=>page.coverage.some(b=>
        (a.start<b.end&&b.start<a.end||a.segment&&a.segment===b.segment&&a.start===b.start)&&
        (a.revision||saved.replay_revision)!==(b.revision||page.replay_revision)));
    if(conflict)pages.delete(id);
  }
}
function a1MissingCoverage(pages,from,end,now){
  if(pages.some(p=>p.outside_reason==="risk_halt"))return "回放在该时段已触发风控暂停";
  if(pages.every(p=>p.outside_reason==="model_period"))return "该日期超出模型校准期";
  const spans=pages.flatMap(p=>Array.isArray(p.available)?p.available:[])
    .filter(s=>Number.isSafeInteger(s?.start)&&Number.isSafeInteger(s.end)&&s.start<s.end)
    .sort((a,b)=>a.start-b.start);
  const last=spans.at(-1);
  if(last&&last.end<=from&&now-last.end<300&&end>=now-60)return "回放追赶中 · 已核验至 "+chartTriggerTime(last.end,"close");
  const nearest=spans.find(w=>w.start>=end)||last;
  return nearest?"缺少该段回放 · 可查 "+chartBarTime.format(nearest.start*1000)+" 至 "+chartBarTime.format(nearest.end*1000):
    "该段缺少可核验的回放行情";
}
function extendDirections(previous,page){
  if(!previous)return page;
  if(previous.end!==page.start||previous.profile_id!==page.profile_id||previous.symbol!==page.symbol)
    throw new Error("历史信号区间不连续");
  return {...page,start:previous.start,rows:previous.rows.concat(page.rows),
    missing:Math.max(previous.missing||0,page.missing||0)};
}
function inA1Projection(page,ts){
  return ts>page.start&&ts<=page.end&&page.coverage.some(w=>ts>w.start&&ts<=(w.last_sample??w.end))&&
    (!page.covered||page.covered.some(w=>ts>w.start&&ts<=w.end));
}
function replayChecks(row,page){
  const origin=row.pulse??row.ts;
  return Array.isArray(row.checks)?row.checks.filter(r=>r?.pulse===origin&&[1,-1].includes(r.side)&&
    Number.isSafeInteger(r.ts)&&r.ts>=origin&&inA1Projection(page,r.ts)&&typeof r.reason==="string"&&
    ["pulse","pending","confirming","expired","blocked","triggered","waiting"].includes(r.state)&&
    ["signal","pilot","reserve"].includes(r.kind)):[];
}
function a1PulseTag(row,barTs,page){
  const buy=row.side===1,at=row.ts,label="A1 "+a1Direction(buy);
  const rows=[[label,chartTriggerTime(at,"quote")],["采样价",chartMarkerPrice.format(row.price)]];
  appendA1Correction(rows,buy,row.raw_side);
  const admitted=Number.isSafeInteger(row.pilot_ts)&&row.pilot_ts>=at&&inA1Projection(page,row.pilot_ts)&&
    page.rows.some(p=>p.kind!=="reserve"&&p.pulse===at&&p.ts===row.pilot_ts&&p.side===row.side);
  if(admitted)rows.push(["模拟首仓确认",chartTriggerTime(row.pilot_ts,"quote")]);
  const note="A1 方向信号 · 回放未下单";
  return {buy,at,origin:at,barTs,historic:true,pulse:true,rawSide:row.raw_side,price:row.price,priceLabel:label+" · 回放采样价",
    checks:replayChecks(row,page),admitted,
    rows,note,detail:rows.map(pair=>pair.join(" ")).join("\n")+"\n"+note};
}
function taskPulseTag(row,barTs){
  const buy=row.side===1,at=row.ts;
  const rows=[["任务"+a1Direction(buy),chartTriggerTime(at,"quote")]];
  appendA1Correction(rows,buy,row.raw_side);
  const price=Number.isFinite(row.price)&&row.price>0?row.price:null;
  if(price)rows.push(["采样价",chartMarkerPrice.format(price)]);
  const note="任务采样记录 · 成交以回执为准";
  return {buy,at,origin:at,barTs,pulse:true,observedPulse:true,price,priceLabel:"任务信号采样价",
    rows,note,detail:rows.map(pair=>pair.join(" ")).join("\n")+"\n"+note};
}
function directionGroups(pages,frame,from,until,profile,showPulses=true){
  const map=new Map(),seen=new Set();
  if(chartConfirmedA1(profile)){
    let prior=0;
    for(const page of pages){
      if(!validA1Page(page,profile))continue;
      const replayAdds=new Map(page.rows.filter(r=>r.kind==="reserve"&&inA1Projection(page,r.ts)).map(r=>[r.pulse,r.ts]));
      // Older servers only project the confirmed rows. Validate and clip
      // pulses independently, even if they arrive for the complete archive.
      const sources=new Map();
      if(Array.isArray(page.candidates)){
        for(const r of page.candidates){
          if(r?.kind!=="pulse"||r.simulated!==true||!Number.isSafeInteger(r.ts)||r.ts%10||r.ts>=until||
            ![1,-1].includes(r.side)||!Number.isFinite(r.price)||r.price<=0||!inA1Projection(page,r.ts))continue;
          sources.set(r.ts,r);
          if(!showPulses)continue;
          if(r.ts<from){prior=Math.max(prior,r.ts);continue;}
          const key="pulse/"+r.ts;
          if(seen.has(key))continue;
          seen.add(key);
          const ts=chartSignalWindow(r.ts,"quote",frame);
          if(!map.has(ts))map.set(ts,[]);
          map.get(ts).push({...a1PulseTag(r,ts,page),replayAdd:replayAdds.get(r.ts)});
        }
      }
      for(const row of page.rows){
        if(row.ts>=until||!inA1Projection(page,row.ts))continue;
        if(row.ts<from){prior=Math.max(prior,row.ts);continue;}
        const adding=row.kind==="reserve";
        const key=JSON.stringify([row.ts,row.side,row.pulse,adding]);
        if(seen.has(key))continue;
        seen.add(key);
        // Attribute execution to its confirmation clock, never to a prior UT candle.
        const ts=chartSignalWindow(row.ts,"quote",frame),buy=row.side===1;
        const priceLabel=adding?"模拟加仓价":"模拟首仓价";
        const rows=[[(adding?"回放加":"回放开")+(buy?"多":"空"),chartTriggerTime(row.ts,"quote")],
          [priceLabel,chartMarkerPrice.format(row.price)]];
        const checks=replayChecks(row,page);
        const source=sources.get(row.pulse)??checks.find(e=>e.state==="pulse"&&e.ts===row.pulse);
        if(!adding&&source?.side===row.side){
          appendA1Correction(rows,buy,source.raw_side);
          if(row.ts!==row.pulse){
            rows.push(["信号时间",chartTriggerTime(row.pulse,"quote")]);
            if(source.price>0)rows.push(["采样价",chartMarkerPrice.format(source.price)]);
          }
        }
        if(adding)rows.push(["首仓确认",chartTriggerTime(row.pilot_ts,"quote")]);
        else if(typeof row.reduced==="boolean")rows.push(["仓位",row.reduced?"模型缩量":"正常开仓"]);
        if(row.fill_ts>row.ts)rows.push(["模拟成交",chartTriggerTime(row.fill_ts,"quote")]);
        const segment=page.coverage.find(w=>row.ts>w.start&&row.ts<=(w.last_sample??w.end));
        if(segment?.initial>0)rows.push(["模拟本金",chartQuantity.format(segment.initial)+" USDT"]);
        if(Number.isFinite(row.contracts)&&row.contracts>0)rows.push(["数量",chartQuantity.format(row.contracts)+" 张"]);
        if(Number.isFinite(row.notional_usdt)&&row.notional_usdt>0)rows.push(["名义金额",row.notional_usdt.toFixed(2)+" USDT"]);
        if(Number.isFinite(row.margin_usdt)&&row.margin_usdt>0)rows.push(["占用保证金",row.margin_usdt.toFixed(4)+" USDT"]);
        if(!adding&&Number.isFinite(row.exit_ts)&&Number.isFinite(row.net)){
          rows.push(["平仓时间",chartTriggerTime(row.exit_ts,"quote")],["扣费净额",chartA1Money(row.net)+" USDT"]);
        }else if(!adding)rows.push(["段末状态","未平仓"]);
        const note=(page.refreshing?(page.cached||!page.range_status?"上次回放 · 更新中 · ":"已核验片段 · 更新中 · "):
          page.cached?"回放缓存 · ":"")+"A1 最终确认 · 模拟"+(adding?"加仓":"开仓")+"，未下单";
        const tag={buy,at:row.ts,origin:row.pulse,barTs:ts,historic:true,confirmed:true,adding,price:row.price,priceLabel,
          rows,note,checks,replayAdd:replayAdds.get(row.pulse),span:0,profileId:page.profile_id,version:page.profile_fingerprint,
          detail:rows.map(pair=>pair.join(" ")).join("\n")+"\n"+note};
        if(!map.has(ts))map.set(ts,[]);
        map.get(ts).push(tag);
      }
    }
    if(prior)map.previous=prior;
    for(const tags of map.values())tags.sort((a,b)=>b.at-a.at);
    return map;
  }
  return sampledDirectionGroups(pages,frame,from,until,profile);
}
function sampledDirectionGroups(pages,frame,from,until,profile){
  const map=new Map(),seen=new Set();
  const rule=utHullChartRule(profile),rules=profile?.rules;
  for(const page of pages)for(const row of page.rows){
    const permission=profile?.execution_modules?.market?.direction;
    if(!page.recorded&&permission&&permission!=="both"&&permission!==(row.side>0?"long":"short"))continue;
    if(!Number.isSafeInteger(row.ts)||row.ts<=page.start||row.ts>page.end||row.ts<=from||row.ts>until||
       ![1,-1].includes(row.side)||!Number.isFinite(row.price)||row.price<=0)continue;
    const key=row.ts+"|"+row.side;
    if(seen.has(key))continue;
    seen.add(key);
    // A known close belongs to the candle ending at that instant.
    const ts=chartSignalWindow(row.ts,"close",frame),buy=row.side===1;
    const sampled=page.timing==="intrabar";
    const seconds=row.sample_seconds??page.sample_seconds;
    // Older servers did not include the strategy's first-touch window.
    const span=page.bucket_seconds??(sampled||profile?.score_timing==="intrabar"?(rule?.minutes*60||300):
      rules?.timing==="intrabar"?(rules.first?rules.minutes*60:seconds):0);
    const label=sampled?"采样价":"确认价";
    const rows=[[(sampled?"盘中推算":"历史")+(buy?"多":"空"),chartTriggerTime(row.ts,"close")],[label,chartMarkerPrice.format(row.price)]];
    if(typeof row.allowed==="boolean")rows.push(["开仓依据",row.reason||(row.ordered?"满足条件，已生成模拟委托":row.allowed?"通过过滤，仓位或风控限制":"市场或风控过滤")]);
    const sampling=sampleLabel(seconds);
    const basis=sampling?(page.note||"").replace(/^(10 秒|[15] 分钟)(收盘)?采样/,sampling+"采样"):page.note;
    const source=rule?"UT + Hull · "+rule.minutes+" 分钟":page.profile_id;
    const note=page.recorded?[source,basis].join(" · "):[source,basis,profile?.execution_modules?"分仓前候选，未计入方向修正和入场确认":null,
      sampled?"非实际成交":"历史推算，未下单"].filter(Boolean).join(" · ");
    const tag={buy,at:row.ts,barTs:ts,historic:true,sampled,price:row.price,priceLabel:"历史"+label,rows,note,
      span,profileId:page.profile_id,version:page.profile_fingerprint,
      detail:rows.map(pair=>pair.join(" ")).join("\n")+"\n"+note};
    if(!map.has(ts))map.set(ts,[]);
    map.get(ts).push(tag);
  }
  for(const tags of map.values())tags.sort((a,b)=>b.at-a.at);
  return map;
}

// Use the UT list's lightweight intrabar endpoint independently of the A1
// portfolio job. Pin an in-flight end time and only append a completed suffix.
function createA1IntrabarSeries(redraw){
  const pages=new Map(),failures=new Map();
  let current=null,timer=null,anchor=null,preferHistory=false;
  function stop(reset=false){
    clearTimeout(timer);
    current?.controller.abort();current=null;
    if(reset){pages.clear();failures.clear();anchor=null;preferHistory=false;}
  }
  async function load(req){
    if(current!==req)return;
    if(document.hidden){stop();return;}
    const {key,start,end,profile,read,controller,seconds}=req;
    const timeout=setTimeout(()=>controller.abort(),12000);
    try{
      const page=await read(profile,start,end,controller,seconds);
      if(current!==req)return;
      if(controller.signal.aborted)throw Error();
      if(["busy","pending"].includes(page.status)&&Date.now()<req.deadline){
        timer=setTimeout(()=>load(req),page.status==="busy"?650:180);
        return;
      }
      if(page.status!=="ready"||page.symbol!=="ETH_USDT"||page.profile_id!==profile.id||
        page.candidate_only!==true||page.timing!=="intrabar"||page.bucket_seconds!==900||
        page.start!==start||page.end!==end||!Array.isArray(page.rows)||!page.profile_fingerprint||
        ![10,60].includes(page.sample_seconds)||page.rows.some(row=>{
          const n=row?.sample_seconds??page.sample_seconds;
          return ![10,60].includes(n)||!Number.isSafeInteger(row?.ts)||row.ts%n||
            row.ts<=start||row.ts>end||![1,-1].includes(row.side)||!(Number.isFinite(row.price)&&row.price>0);
        }))throw Error();
      const prior=pages.get(key);
      if(prior&&prior.profile_fingerprint!==page.profile_fingerprint)throw Error();
      pages.set(key,extendDirections(prior,page));
      failures.delete(key);
      while(pages.size>48)pages.delete(pages.keys().next().value);
      preferHistory=req.latest;
    }catch(error){
      if(current!==req)return;
      failures.set(key,Date.now()+15000);
    }finally{clearTimeout(timeout);}
    current=null;
    redraw();
  }
  function project(profile,read,from,until,frame,now){
    // Fetch the forming strategy period first, then fill older pages. Page
    // boundaries stay fixed across ticks, even on a one-minute chart.
    const last=Math.floor((now/1000-1)/10)*10;
    if(anchor===null)anchor=Math.floor(last/900)*900;
    const windows=[];
    let end=Math.min(last,until);
    while(end>from&&windows.length<40){
      const seconds=end>last-86400?10:60;
      const width=seconds===10?21600:86400;
      let start=Math.floor((end-1)/width)*width;
      if(anchor>start&&anchor<end)start=anchor;
      windows.push({start,end,seconds,key:seconds+"/"+start});
      end=start;
    }
    for(const [k,at] of failures)if(at<=now)failures.delete(k);
    const missing=windows.filter(w=>!failures.has(w.key)&&(pages.get(w.key)?.end??w.start)<w.end);
    if(current&&!windows.some(w=>w.key===current.key))stop();
    if(!current&&missing.length&&!document.hidden){
      const w=preferHistory&&missing.length>1?missing[1]:missing[0];
      const req=current={...w,start:pages.get(w.key)?.end??w.start,profile,read,
        controller:new AbortController(),deadline:now+30000,latest:w.end===last};
      timer=setTimeout(()=>load(req),12);
    }
    const available=windows.map(w=>pages.get(w.key)).filter(Boolean);
    const groups=sampledDirectionGroups(available,frame,from,until,profile);
    return {groups,ready:!!available.length,failed:windows.some(w=>failures.has(w.key)),
      partial:end>from||available.some(p=>p.missing),loading:!!current,
      coarser:available.some(p=>p.sample_seconds===60||p.rows.some(r=>r.sample_seconds===60))};
  }
  return {project,stop};
}

// Never append raw scores to the verified portfolio pages or their counts.
// One 15-minute strategy window has at most one first hit. A1 can reverse it.
function mergeA1Intrabar(verified,estimates){
  const result=new Map(verified),owners=new Map();
  for(const [ts,tags] of verified){
    for(const tag of tags){
      if(!tag.pulse&&(!tag.confirmed||tag.adding))continue;
      const bucket=chartSignalWindow(tag.origin??tag.at,"quote",900);
      if(tag.pulse||!owners.has(bucket))owners.set(bucket,{tag,ts});
    }
  }
  for(const [ts,tags] of estimates){
    for(const tag of tags){
      const bucket=chartSignalWindow(tag.at,tag.forming?"quote":"close",900);
      const owner=owners.get(bucket);
      if(owner){
        if(tag.forming)continue;
        // The triangle belongs to A1. Never put an opposite standalone
        // intrabar headline beside it. Only the model can attest to a flip.
        const t=owner.tag,extra=[];
        if(![1,-1].includes(t.rawSide)||(t.rawSide===1)!==tag.buy)
          extra.push(["独立采样",tag.buy?"原始多":"原始空"]);
        if(t.at!==tag.at)extra.push(["采样时间",tag.rows[0][1]]);
        if(t.price!==tag.price)extra.push(["推算价",chartMarkerPrice.format(tag.price)]);
        if(extra.length)result.set(owner.ts,result.get(owner.ts).map(v=>v!==t?v:{...t,
          rows:[...t.rows,...extra],detail:t.detail+"\n"+extra.map(pair=>pair.join(" ")).join("\n")}));
      }else{
        result.set(ts,[...(result.get(ts)||[]),{...tag,intrabar:true,bucket}]);
      }
    }
  }
  return result;
}

function a1FormingDirection(profile,bar,frame,snapshot,indicators,now){
  if(!bar||frame!==900||!snapshot?.forming||snapshot.stale||snapshot.symbol!=="ETH_USDT"||
     !Number.isFinite(snapshot.as_of)||snapshot.as_of<bar.ts||snapshot.as_of>=bar.ts+frame||
     now<bar.ts||now>=bar.ts+frame||now-snapshot.as_of>20||snapshot.as_of>now+3)return null;
  // Only the plain UT + Hull rule is reproducible from these two indicator
  // values. Custom filters must wait for the full formula sampler.
  const rule=utHullChartRule(profile),groups=profile.decision_rules?.groups;
  if(rule?.minutes!==15||!groups||groups.market?.rows?.length!==0||profile.decision_rules.minutes!==15||
     profile.decision_rules.events?.length||!(bar.volume>0))return null;
  for(const [name,formula] of [["long","direction>0"],["short","direction<0"]]){
    const group=groups[name];
    if(group?.mode!=="all"||group.rows?.length!==1||group.rows[0].formula?.replace(/\s/g,"")!==formula)return null;
  }
  const ut=indicators.valueAt(rule.ut,bar.ts),hull=indicators.valueAt(rule.hull,bar.ts);
  if(!Number.isFinite(ut)||!Number.isFinite(hull))return null;
  const side=utHullChartSide(rule,ut,hull);
  if(!side)return {label:"盘中推算 · 暂无触发"};
  const buy=side==="long",label=buy?"盘中推算多":"盘中推算空",at=snapshot.as_of;
  const rows=[[label,chartTriggerTime(at,"quote")],["盘中参考价",chartMarkerPrice.format(bar.close)]];
  const note="UT + Hull · 当前 K 线试算，随行情变化 · 未计入 A1 方向修正和入场确认";
  return {label,tag:{buy,forming:true,at,barTs:bar.ts,price:bar.close,priceLabel:"盘中参考价",
    rows,note,detail:rows.map(pair=>pair.join(" ")).join("\n")+"\n"+note}};
}

// Outcome rows are inspection-only. Never feed a later price into signal generation or layout.
function chartFollowUp(tag,bar,next,frame,closedThrough){
  if(!bar||!Number.isFinite(tag.at)||!Number.isFinite(tag.price)||tag.price<=0)return [];
  const rows=[],end=bar.ts+frame;
  const closing=b=>{
    const time=chartTriggerTime(b.ts+frame,"close");
    return [(frame>=86400?time.slice(0,5):time.slice(-8,-3))+" 收盘",chartMarkerPrice.format(b.close)];
  };
  if(end<=closedThrough&&tag.at<end)rows.push(closing(bar));
  if(next?.ts===end&&end+frame<=closedThrough){
    const change=(next.close/tag.price-1)*100;
    const relation=change===0?"持平":(change>0)===tag.buy?"同向":"反向";
    const basis=tag.priceLabel.replace(/^(历史|回放)/,"");
    rows.push(closing(next),["较"+basis,(change>0?"+":"")+change.toFixed(2)+"% · "+relation]);
  }
  return rows;
}
// A pulse may reverse at confirmation, and may independently lead to one
// addition. Never match an execution by candle, proximity or direction alone.
function mergeA1RecordedTimeline(previous,next){
  // The newest authenticated head owns its overlap. Retention is a set of
  // proven observations, not a promise of continuous coverage before first.
  if(!next||!Array.isArray(next.events))return null;
  if(!previous||!["launch_id","profile_fingerprint","profile_id","symbol"].every(k=>
    typeof next[k]==="string"&&next[k]&&next[k]===previous[k])||
    ![previous.first,previous.through,next.since,next.first,next.through].every(Number.isFinite)||
    next.since>next.first||next.first>next.through)return next;
  if(next.through<previous.through)return previous;
  const keep=new Map(),cutoff=Math.max(next.since,next.through-31*86400);
  for(const row of [...(previous.retained||[]),...previous.events]){
    if(!Number.isSafeInteger(row?.ts)||row.ts<cutoff||row.ts>=next.first)continue;
    keep.set(JSON.stringify([row.ts,row.pulse,row.side,row.kind,row.state,row.code]),row);
  }
  return {...next,retained:[...keep.values()].sort((a,b)=>a.ts-b.ts).slice(-4500)};
}
function chartRecordedDirectionSummary(pulses,index,from,until){
  if(!pulses)return "";
  const rows=[...pulses.values()].filter(p=>Number.isSafeInteger(p.ts)&&p.ts>=from&&p.ts<until&&[1,-1].includes(p.side))
    .sort((a,b)=>b.ts-a.ts);
  const changed=p=>[1,-1].includes(p.raw_side)&&p.raw_side!==p.side;
  const pulse=rows.find(changed)||rows[0];
  if(!pulse)return "";
  const base="任务记录 "+chartTriggerTime(pulse.ts,"quote").slice(-8)+" · "+
    (changed(pulse)?"区间最近修正 · ":"")+"A1 "+a1Direction(pulse.side===1);
  const correction=changed(pulse)?"原始"+(pulse.raw_side===1?"多":"空")+" → "+a1Direction(pulse.side===1):"";
  const evidence=index?.byPulse.get(pulse.ts)||[];
  // Adaptive confirmation can reverse the candidate. Only an actual pilot
  // event bound to this origin can attest to a different later direction.
  const order=evidence.filter(r=>r.kind==="pilot"&&[1,-1].includes(r.side));
  const actions=evidence.filter(r=>r.kind==="signal"&&r.side===pulse.side);
  const receipt=order.find(r=>r.state==="filled"||r.state==="partial_fill");
  const last=order.at(-1)||actions.at(-1);
  const submitted=order.filter(r=>["submitted","unfilled"].includes(r.state)).at(-1);
  const blocked=["blocked","expired"].includes(last?.state);
  const result=receipt?(receipt.state==="partial_fill"||receipt.code==="partial_fill"?"部分成交":"已成交"):
    submitted?(submitted.state==="unfilled"?"委托未成交":"委托已提交")+(blocked?" · 后续尝试未执行":""):
    blocked?"未执行 · 未见委托回执":last?.kind==="pilot"&&last.state==="triggered"?"首仓条件已满足 · 委托待核实":
    ["unverified","unknown"].includes(last?.state)?"委托待核实":last?.state==="pending"?"等待回踩 · 未见委托回执":
    last?.state==="confirming"?"等待确认 · 未见委托回执":"候选 · 未见委托回执";
  const final=receipt||submitted||(last?.kind==="pilot"&&last.state==="triggered"?last:null);
  const later=final&&final.side!==pulse.side?"最终"+a1Direction(final.side===1):"";
  return [base,correction,later,result].filter(Boolean).join(" · ");
}
function chartDecisionIndex(log,attempts){
  const byPulse=new Map(),gaps=new Map(),requests=new Map(),pulses=new Map(),adds=new Map();
  const valid=r=>Number.isSafeInteger(r?.ts)&&Number.isSafeInteger(r.pulse)&&r.pulse>0&&
    r.pulse<=r.ts&&[1,-1].includes(r.side);
  function put(r){
    if(!byPulse.has(r.pulse))byPulse.set(r.pulse,[]);
    byPulse.get(r.pulse).push(r);
  }
  const current=log?.events||[],retained=log?.retained||[];
  const cutoff=Math.max(log?.since??Infinity,(log?.through??Infinity)-31*86400);
  const series=retained.filter(r=>Number.isSafeInteger(r?.ts)&&r.ts>=cutoff&&r.ts<log.first)
    .concat(current.filter(r=>Number.isSafeInteger(r?.ts)&&r.ts>=log.first));
  for(const r of series){
    if(r.ts>log.through||typeof r.reason!=="string")continue;
    if(r.kind==="gap"){
      const bucket=Math.floor(r.ts/900);
      if(!gaps.has(bucket)&&!(r.until<(bucket+1)*900))gaps.set(bucket,r);
      continue;
    }
    if(!valid(r)||!["signal","pilot","reserve"].includes(r.kind))continue;
    put(r);
    if(r.state==="pulse"&&r.kind==="signal"&&r.pulse===r.ts)pulses.set(r.ts,r);
    if(r.state==="triggered"){
      requests.set(r.ts+"/"+r.side,r);
      if(r.kind==="reserve")adds.set(r.ts,r);
    }
    if(r.kind==="reserve"&&r.state==="blocked"&&r.code==="risk"&&!adds.has(r.ts))adds.set(r.ts,r);
  }
  for(const r of attempts){
    if(!valid(r)||r.ts<log?.since)continue;
    const req=requests.get(r.ts+"/"+r.side);
    if(req&&r.pulse!==req.pulse&&r.pulse!==r.ts)continue;
    const record=req?{...r,pulse:req.pulse,kind:req.kind}:r;
    put(record);
    if(record.kind==="reserve"&&!adds.has(r.ts))adds.set(r.ts,record);
  }
  for(const list of byPulse.values())list.sort((a,b)=>a.ts-b.ts);
  return {byPulse,gaps,pulses,adds,log};
}
function chartDecisionRows(tag,index){
  const rows=[],leg=tag.adding?"加仓":"首仓",origin=tag.origin??tag.at;
  const time=t=>chartTriggerTime(t,"quote").slice(-8);
  const status={pulse:"已触发，待确认",pending:"等待回踩",confirming:"等待确认",expired:"未执行",
    blocked:"未执行",waiting:"等待条件",triggered:"已触发，待核实委托",submitted:"已提交，待回报",
    unfilled:"未成交",partial_fill:"部分成交",filled:"已成交",unverified:"待核实",unknown:"待核实"};
  if(tag.fill)return [["成交结果","已成交"]];
  if(tag.projected)return [];
  if(tag.preview||tag.intrabar||tag.forming||tag.historic&&!tag.pulse&&!tag.confirmed){
    const gap=index?.gaps.get(Math.floor(origin/900));
    rows.push(["执行状态","指标推算，尚未核实任务触发"]);
    if(gap&&gap.ts<=origin&&origin<=(index.log?.through??Date.now()/1000))
      rows.push([time(gap.ts),gap.reason+"，该 15 分钟周期暂停新开仓"]);
    return rows;
  }
  if(tag.replay)return [["执行状态","历史回放，未发单"]];
  if(tag.taskRecord&&!tag.confirmed)return [["任务结果",tag.note||status[tag.status]||"尚无可核验回执"]];
  const actual=index?.byPulse.get(origin)||[];
  const source=actual.find(r=>r.state==="pulse");
  // A different side at the original signal is a separate projection.
  const matched=source&&tag.pulse?(source.side===1)===tag.buy:
    !actual.length||actual.some(r=>(r.side===1)===tag.buy);
  const task=matched?actual:[];
  const replay=tag.checks||[];
  function show(events,adding,simulated){
    const history=events.filter(r=>(r.kind==="reserve")===adding);
    const label=(simulated?"回放":"任务")+(adding?"加仓":"首仓");
    const verified=history.find(r=>["filled","partial_fill"].includes(r.state));
    const final=history.filter(r=>["blocked","expired","unfilled"].includes(r.state)).at(-1);
    const current=history.filter(r=>!["unverified","unknown"].includes(r.state)).at(-1);
    const last=verified||(final&&final.ts===current?.ts?final:current)||history.at(-1);
    if(!last)return false;
    const result=last.code==="partial_fill"?"部分成交":status[last.state]||"待核实";
    rows.push([label,result+((last.side===1)!==tag.buy?" · 最终"+a1Direction(last.side===1):"")]);
    if(last.reason&&!verified)rows.push([time(last.ts),adding?last.reason.replace(/^未开仓/,"未加仓"):last.reason]);
    if(verified){
      rows.push(["委托时间",chartTriggerTime(last.ts,"quote")]);
      if(last.contracts>0)rows.push(["成交数量",chartQuantity.format(last.contracts)+" 张"]);
      if(last.price>0)rows.push(["成交价",chartMarkerPrice.format(last.price)]);
    }else if(last.trigger_price>0)rows.push(["触发价",chartMarkerPrice.format(last.trigger_price)]);
    if(last.until>last.ts&&["pending","confirming","waiting"].includes(last.state))
      rows.push(["等待至",chartTriggerTime(last.until,"quote")]);
    return true;
  }
  if(tag.taskRecord&&tag.confirmed)rows.push(["任务"+leg,tag.status==="partial_fill"?"部分成交":"已成交"]);
  else if(!show(task,!!tag.adding,false)){
    const log=index?.log,gap=index?.gaps.get(Math.floor(origin/900));
    if(!index)rows.push(["任务"+leg,"未关联当前任务回执"]);
    else if(origin<log?.since)rows.push(["任务"+leg,"信号早于本次任务启动"]);
    else if(origin<log?.first)rows.push(["任务"+leg,"超出已保留的任务记录范围"]);
    else if(!matched)rows.push(["任务"+leg,"同一时刻任务方向不同，无法匹配"]);
    else if(gap&&gap.ts<=origin&&!source&&origin<=(log?.through??Date.now()/1000))
      rows.push(["任务"+leg,"未执行"],[time(gap.ts),gap.reason+"，该 15 分钟周期暂停新开仓"+(tag.adding?"，无对应首仓可追加":"")]);
    else if(tag.observation)rows.push(["任务"+leg,tag.note]);
    else rows.push(["任务"+leg,index.error?"任务记录读取失败，等待重试":index.loading?"正在读取任务回执":
      origin>log?.through?"等待任务采样更新":"没有匹配的成交回执，具体原因未记录"]);
  }
  if(!tag.adding)show(task,true,false);
  if(tag.historic||tag.checks){
    if(tag.admitted||tag.confirmed&&tag.historic)rows.push(["回放"+leg,"模拟成交，未发单"]);
    else if(!show(replay,!!tag.adding,true))rows.push(["回放"+leg,"暂无模拟成交，未记录确认过程"]);
    if(!tag.adding){
      if(tag.replayAdd)rows.push(["回放加仓",time(tag.replayAdd)+" 模拟成交，未发单"]);
      else show(replay,true,true);
    }
  }
  return rows;
}
function chartSignalOrder(a,b){
  // Never let a simulated pilot take the price guide from a recorded task.
  return Number(!!a.intrabar)-Number(!!b.intrabar)||Number(!!a.pulse)-Number(!!b.pulse)||Number(!!a.observation)-Number(!!b.observation)||
    Number(!!(a.confirmed&&a.historic))-Number(!!(b.confirmed&&b.historic))||b.at-a.at;
}
function chartCandleMarkers(ts,index,tags){
  const trades=[],directions=[],observations=[];
  for(const buy of [false,true]){
    const signals=[],adds=[],fills=new Map();
    for(const tag of tags){
      if(tag.buy!==buy)continue;
      if(!tag.fill){(tag.adding?adds:signals).push(tag);continue;}
      const text=tag.code==="TP"||tag.code==="SL"?tag.code:(buy?"B":"S")+(tag.adding?"+":"");
      if(!fills.has(text))fills.set(text,[]);
      fills.get(text).push(tag);
    }
    for(const [text,events] of fills){
      events.sort((a,b)=>b.at-a.at);
      trades.push({ts,index,buy,fill:true,adding:!!events[0].adding,text,tags:events});
    }
    for(const group of [signals,adds])if(group.length){
      group.sort(chartSignalOrder);
      const {historic,replay,preview,adding,observation,pulse,intrabar}=group[0];
      const marker={ts,index,buy,fill:false,historic,replay,preview,adding,text:(buy?"△":"▽")+(adding?"+":""),tags:group};
      // A direction and its confirmation share a triangle. An unconfirmed
      // sample alone must never be attached to a fill on the same candle.
      if(observation||pulse||intrabar){
        const observedPulse=group.some(t=>t.observedPulse);
        const count=new Set(group.filter(t=>t.pulse||t.projected).map(t=>t.at)).size;
        observations.push({...marker,observation,pulse,intrabar,observedPulse,historic:historic&&!observedPulse,grouped:count>1?count:0});
      }else directions.push(marker);
    }
  }
  // A buy-to-close is not a long entry. Only combine a signal with a
  // directionally matching entry of the same leg, never an unrelated exit.
  const markers=[...trades,...observations];
  for(const signal of directions){
    const trade=trades.find(m=>m.buy===signal.buy&&m.adding===!!signal.adding&&m.tags[0].entry===true);
    if(!trade){markers.push(signal);continue;}
    trade.signal=(signal.preview?"preview-":"")+(signal.buy?"buy":"sell");
    trade.tags.splice(1,0,...signal.tags);
  }
  return markers;
}
function markerIdentity(marker){
  return [marker.ts,marker.buy,!!marker.replay,!!marker.historic,marker.text].join("|");
}

function markerPriceTags(marker){
  return (marker.tags||[]).filter(t=>Number.isFinite(t.price)&&t.price>0);
}

function layoutChartMarkers(markers,rows,x,y,{left,right,step,markerHeight=18},top,bottom){
  const placed=[];
  if(!markers.length)return placed;
  const priority=m=>m.fill?0:m.preview?5:m.pulse?4:m.historic?3:m.replay?2:1;
  const clamp=(v,lo,hi)=>Math.max(lo,Math.min(hi,v));
  const halfHeight=markerHeight/2,bodyHalf=Math.max(.5,step*.33);
  const bars=rows.map(row=>({x:x(row.ts),high:y(row.high),low:y(row.low)}));
  // When zoomed out, many candles project onto the same pixel. Reuse the
  // outermost wick for each covered column instead of scanning the chart per label.
  const edges=new Map();
  function outerWick(cx,half,buy){
    const start=Math.floor(cx-half-bodyHalf-1),end=Math.ceil(cx+half+bodyHalf+1);
    const key=[start,end,buy].join("|");
    if(edges.has(key))return edges.get(key);
    let lo=0,hi=bars.length;
    while(lo<hi){
      const mid=(lo+hi)>>1;
      if(bars[mid].x<start)lo=mid+1;else hi=mid;
    }
    let edge=-Infinity;
    for(let i=lo;i<bars.length&&bars[i].x<=end;i++){
      const value=buy?bars[i].low:-bars[i].high;
      if(value>edge)edge=value;
    }
    edges.set(key,edge);
    return edge;
  }
  for(const marker of [...markers].sort((a,b)=>priority(a)-priority(b))){
    const anchor=x(marker.ts),direction=marker.buy?1:-1;
    const wick=marker.buy?"low":"high";
    const base=bars[marker.index][wick];
    const priced=markerPriceTags(marker);
    const points=priced.map(t=>({x:anchor,y:y(t.price),price:t.price,label:t.priceLabel,time:t.rows?.[0]?.[1]}));
    // Reserve the entire clickable area, including the padding around small triangles.
    const half=(marker.text?.length>1?15:10)+(marker.signal?3:0);
    if(!points.length)points.push({x:anchor,y:base});
    if(right-left<2*half||bottom-top<markerHeight)continue;
    const center=clamp(anchor,left+half,right-half);
    // Align with the originating candle first. Only shift sideways to clear a
    // tall neighbour or another label. The true trade price stays in points.
    const stride=half+22;
    const nearby=placed.filter(p=>Math.abs(p.x-center)<stride+half+p.half+3);
    const limit=marker.buy?bottom-halfHeight-1:top+halfHeight+1;
    const columns=new Set([center]);
    for(const p of nearby){
      const gap=half+p.half+2;
      for(const cx of [p.x-gap,p.x+gap]){
        if(Math.abs(cx-center)<=stride&&cx>=left+half&&cx<=right-half)columns.add(cx);
      }
    }
    const nudge=Math.min(step/2,half);
    for(const offset of [nudge,-nudge,half+3,-half-3,stride,-stride])
      columns.add(clamp(center+offset,left+half,right-half));
    let best=null,score=Infinity;
    for(const cx of columns){
      const shift=Math.abs(cx-anchor)*2;
      if(shift+halfHeight+4>=score)continue;
      const edge=Math.max(direction*base,outerWick(cx,half,marker.buy));
      // Slide just past the blocking label, without skipping narrow gaps.
      let cy=direction*(edge+halfHeight+4);
      while(direction*(cy-limit)<=0){
        const block=nearby.find(p=>Math.abs(cx-p.x)<half+p.half+2&&Math.abs(cy-p.y)<markerHeight+2);
        if(!block)break;
        cy=block.y+direction*(markerHeight+3);
      }
      if(direction*(cy-limit)>0)continue;
      const distance=shift+Math.abs(cy-base);
      if(distance<score){best={x:cx,y:cy};score=distance;}
      if(cx===anchor)break;
    }
    if(!best||score>halfHeight+markerHeight+4){
      const group=nearby.filter(p=>p.text===marker.text&&p.buy===marker.buy&&!!p.pulse===!!marker.pulse&&!!p.observedPulse===!!marker.observedPulse&&
        !!p.observation===!!marker.observation&&p.signal===marker.signal&&!!p.preview===!!marker.preview&&
        Math.abs(p.x-anchor)<(best?half+p.half:stride+half))
        .sort((a,b)=>Math.abs(a.x-anchor)-Math.abs(b.x-anchor))[0];
      if(group){
        group.points.push(...points);
        group.tags.push(...(marker.tags||[]));
        group.grouped=(group.grouped||1)+(marker.grouped||1);
        continue;
      }
    }
    // Never force a label through a wick or another button. The full events
    // remain in markerDetails for candle inspection even in a collapsed plot.
    if(best)placed.push({...marker,...best,half,points,tags:[...(marker.tags||[])],wick:base});
  }
  return placed;
}

const chartVenueName=()=>typeof runtimeExchangeName==="function"?runtimeExchangeName():"Gate";
const chartQuantityUnit=symbol=>typeof runtimeQuantityUnit==="function"?runtimeQuantityUnit(symbol):"张";
/* Public USDT perpetual chart. The active candle belongs to the display feed only. */
function createGateCandleChart(mountPoints=null) {
  let feedVenue=chartVenueName();
  // Keep an explicit bound for historical reports. Refresh timers still use
  // wall time, but no candle after the chosen end belongs in that view.
  let reportEnd=null,pinned=false,disconnect=null,headTick=null,headMode="",pendingClose=null,retryAt=0;
  const recordedTape=()=>pinned?sourceView?.frozen?.archive:null;
  const frozenReport=()=>pinned&&!overlayId?sourceView?.frozen:null;
  function alignHorizon(){
    stopDirections();directionPages.clear();directionErrors.clear();directionMemo=null;
    selectFrame(interval);syncDisplay();resetFeed();
  }
  const candleEnd=()=>pinned?reportEnd:Date.now()/1000;
  function switchHorizon(){
    if(reportEnd&&viewEnd===null){
      pinned=!pinned;
      alignHorizon();
    }else goLatest();
  }
  function archivedPage(ts){
    if(pinned||mountPoints||!options.directions||!directionProfile?.projection||QuantDesk.selected()!=="public")return null;
    const frame=frames[interval];
    // The candle service clips the first page to the verified start.
    // Never switch a live candle or a different market.
    for(const page of directionPages.values()){
      if(page.projection&&page.symbol===symbol&&page.exchange===sourceView.exchange&&
          frame%page.sample_seconds===0&&page.archive_range?.[0]<=ts&&
          page.archive_range[1]>=ts+frame&&/^[0-9a-f]{64}$/.test(page.archive))return page;
    }
    return null;
  }
  const historicalTape=before=>recordedTape()??archivedPage(before-frames[interval])?.archive??null;
  function candleRequest(query,signal,archive=recordedTape()){
    const headers=typeof state!=="undefined"&&state.csrf?{"X-CSRF-Token":state.csrf}:{};
    query.set("exchange",mountPoints?QuantDesk.venue():rt.exchange||QuantDesk.venue());
    if(pinned&&!query.has("before")){
      const step=frames[query.get("interval")];
      query.set("before",String(Math.floor(reportEnd/step)*step));
    }
    return QuantDesk.request("/api/terminal/candles?"+query,{signal,headers,archive,cache:"no-store"});
  }
  const frames = {"1m":60, "5m":300, "15m":900, "30m":1800, "1h":3600, "4h":14400, "1d":86400};
  const priceFormat = new Intl.NumberFormat("zh-CN", {minimumFractionDigits:2,maximumFractionDigits:2});
  const volumeQuantity = new Intl.NumberFormat("zh-CN", {maximumFractionDigits:8});
  const timeFormat = new Intl.DateTimeFormat("zh-CN", {timeZone:"Asia/Shanghai", hour:"2-digit", minute:"2-digit", hourCycle:"h23"});
  const dateFormat = new Intl.DateTimeFormat("zh-CN", {timeZone:"Asia/Shanghai", month:"2-digit", day:"2-digit"});
  const fullDate = new Intl.DateTimeFormat("zh-CN", {timeZone:"Asia/Shanghai",year:"numeric",month:"2-digit",day:"2-digit"});
  let root, head, tools, canvas, ctx, volumeCanvas, priceEl, infoEl, timeEl, symbolEl, frameBox, settings, emptyEl;
  let chartToggle,candleTip,tip,markerLegend,markerLayer,inspectionPoint=null;
  let drawnMarkers="",activeMarker=null;
  let fills=[],chartRule=null,chartScope=null,markerKey="",markerDetails=new Map(),fillMarket="";
  let fillScope=null,readFillPage=null,fillRead=null,fillRows=[],fillSince=Infinity,fillRefresh=0,fillError=false;
  const fillHistory=new Map();
  let fillIncomplete=false;
  let signalScope=null,readSignalPage=null,signalRead=null,signalRows=new Map(),signalSince=Infinity;
  let taskTimeline=null,decisionIndex=null;
  const taskAttempts=new Map();
  function clearDecisions(){
    taskAttempts.clear();taskTimeline=null;decisionIndex=null;livePulses.clear();liveGaps.clear();
    // The new task redraws after its readers are installed. Do not start a
    // request with the previous task's callbacks while dismissing its guide.
    if(activeMarker){activeMarker=null;clearInspection();}
    markerLayer?.decision.close();
  }
  let replayRows=[],replayError=false,replayLink,replayState;
  let signalRefresh=0,signalError=false,signalCursor=null,signalNewest=-Infinity,signalContinueAt=0,signalTimer=null;
  // A receipt can arrive without any change in the candle feed or the runtime
  // summary. Poll those two task-local heads independently of chart repainting.
  const receiptInterval=2000;
  let receiptTimer=null,running=false,awaitingBar=null,liveReading=null;
  const livePulses=new Map(),liveGaps=new Map();
  function followReceipts(){
    return running&&active&&!document.hidden&&options.receipts&&viewEnd===null&&plot&&
      canvas.clientHeight>=100&&chartToggle?.getAttribute("aria-expanded")!=="false";
  }
  function scheduleReceipts(){
    clearTimeout(receiptTimer);receiptTimer=null;
    if(!followReceipts())return;
    const due=Math.min(fillScope&&readFillPage&&!fillRead?fillRefresh:Infinity,
      signalScope&&readSignalPage&&!signalRead?signalRefresh:Infinity);
    if(!Number.isFinite(due))return;
    receiptTimer=setTimeout(()=>{
      receiptTimer=null;
      if(!followReceipts())return;
      void readChartFills(plot.start);
      void readSignals(plot.start);
      scheduleReceipts();
    },Math.max(0,due-Date.now()));
  }
  function receiptUpdate(changed){
    if(!active)return;
    if(changed)draw();
    else scheduleReceipts();
  }
  function stopReceiptReads(){
    clearTimeout(receiptTimer);receiptTimer=null;awaitingBar=null;
    fillRead?.abort();fillRead=null;fillRefresh=0;
    signalRead?.abort();signalRead=null;signalRefresh=0;clearTimeout(signalTimer);signalTimer=null;
  }
  async function readChartFills(since){
    if(!fillScope||!readFillPage||fillRead||Date.now()<fillRefresh)return;
    const controller=new AbortController(), read=readFillPage;
    fillRead=controller;
    let changed=fillError;
    const timeout=setTimeout(()=>controller.abort(),15000);
    try{
      const records=new Map();
      let before=null,oldest=Infinity,reads=0,incomplete=false;
      for(let i=0;i<48;i++){
        let page=before!=null&&fillHistory.get(before);
        if(!page){
          if(++reads>6)break;
          page=await read(before,controller);
          if(fillRead!==controller)return;
          // Only the new cursor explicitly excludes active positions. Reuse
          // closed pages while continuing to refresh the live head.
          if(before!=null&&page.complete){
            fillHistory.set(before,page);
            if(fillHistory.size>48)fillHistory.delete(fillHistory.keys().next().value);
          }
        }
        if(fillRead!==controller)return;
        if(before!=null&&page.next!=null&&page.next>=before)throw new Error("成交流水游标未推进");
        incomplete=incomplete||!!page.truncated;
        for(const row of page.fills){
          const id=row.execution_id??JSON.stringify(row.order_id!=null?[row.symbol,row.order_id,row.side,row.kind]:
            [row.symbol,row.fill_id,row.side,row.kind,row.ts,row.qty,row.price]);
          if(!records.has(id))records.set(id,row);
        }
        before=page.next;
        if(!before){oldest=-Infinity;break;}
        if(page.complete){
          oldest=Number.isFinite(page.remaining)?page.remaining+1:Infinity;
          if(page.remaining!=null&&page.remaining<since)break;
        }else{
          oldest=page.truncated?Infinity:page.oldest??Infinity;
          if(oldest<since&&!page.truncated)break;
        }
      }
      const rows=[...records.values()];
      incomplete=incomplete||!!before&&oldest>=since;
      changed=changed||incomplete!==fillIncomplete||fillSince!==oldest||JSON.stringify(rows)!==JSON.stringify(fillRows);
      fillRows=rows;fillSince=oldest;fillError=false;fillIncomplete=incomplete;
    }catch(e){
      if(fillRead!==controller)return;
      fillError=true;
      if(e.status===401||e.status===403){fillRows=[];fillHistory.clear();}
    }finally{
      clearTimeout(timeout);
      if(fillRead===controller){
        fillRead=null;fillRefresh=Date.now()+(followReceipts()&&!fillError?receiptInterval:15000);
        receiptUpdate(changed||fillError);
      }
    }
  }
  async function readSignals(since){
    const now=Date.now(), refresh=now>=signalRefresh;
    if((!mountPoints&&!options.receipts&&(options.taskConfirmed||!options.gapReplay))||!signalScope||!readSignalPage||signalRead||(!refresh&&
       (signalError||!signalCursor||since>signalSince||now<signalContinueAt)))return;
    clearTimeout(signalTimer);signalTimer=null;
    const controller=new AbortController(),read=readSignalPage;
    signalRead=controller;
    let changed=signalSince===Infinity||signalError;
    const timeout=setTimeout(()=>controller.abort(),15000);
    const merge=page=>{
      for(const r of page.attemptsLog||[]){
        const id=[r.pulse,r.kind,r.side,r.ts].join("/");
        if(!changed&&JSON.stringify(taskAttempts.get(id))!==JSON.stringify(r))changed=true;
        taskAttempts.set(id,r);
      }
      for(const row of page.signals){
        const key=row.key??JSON.stringify([row.ts,row.side,row.timing]);
        if(!changed&&JSON.stringify(signalRows.get(key))!==JSON.stringify(row))changed=true;
        signalRows.set(key,row);
      }
    };
    try{
      if(refresh){
        const page=await read(null,controller);
        if(signalRead!==controller)return;
        merge(page);
        const log=mergeA1RecordedTimeline(taskTimeline,page.timeline??null);
        changed=changed||log?.since!==taskTimeline?.since||log?.first!==taskTimeline?.first||
          JSON.stringify(log?.events)!==JSON.stringify(taskTimeline?.events)||
          JSON.stringify(log?.retained)!==JSON.stringify(taskTimeline?.retained);
        taskTimeline=log;
        if(decisionIndex)decisionIndex.log=log;
        changed=changed||replayError!==!!page.replayError||JSON.stringify(replayRows)!==JSON.stringify(page.replay||[]);
        replayRows=page.replay||[];replayError=!!page.replayError;
        if(replayState)replayState.textContent=replayError?"回放报告暂时无法读取":
          page.replayWindows?"已回放 "+page.replayWindows+" 个时段 · "+(replayRows.length?replayRows.length+" 个首触信号":"没有符合条件的多空信号"):
          "当前任务暂无回放报告";
        // A fresh head can be separated from the previous snapshot after a long disconnect.
        if(signalSince===Infinity||page.oldest>signalNewest){
          signalCursor=page.next;
          signalSince=signalCursor?page.oldest:-Infinity;
        }
        signalNewest=page.newest??signalNewest;
        signalRefresh=Date.now()+(followReceipts()?receiptInterval:5000);
      }
      for(let i=0;i<4&&signalCursor&&since<=signalSince;i++){
        const page=await read(signalCursor,controller);
        if(signalRead!==controller)return;
        if(page.next===signalCursor){
          signalSince=Infinity;signalCursor=null;
          throw new Error("机会历史游标未推进");
        }
        merge(page);
        signalCursor=page.next;
        signalSince=signalCursor?page.oldest:-Infinity;
      }
      signalError=false;
    }catch(e){
      if(signalRead!==controller)return;
      signalError=true;
      if(replayState)replayState.textContent="信号记录暂时无法读取";
      signalRefresh=Date.now()+15000;
      // Reacquire an anchor if the older page's cursor was invalidated.
      if(e.status===400||e.status===401||e.status===403){
        clearDecisions();
        signalRows.clear();replayRows=[];replayError=false;signalSince=Infinity;signalNewest=-Infinity;signalCursor=null;
      }
    }finally{
      clearTimeout(timeout);
      if(signalRead===controller){
        signalRead=null;signalContinueAt=Date.now()+1200;
        if(changed||signalError)decisionIndex=null;
        if(!signalError&&signalCursor&&(plot?.start??since)<=signalSince){
          signalTimer=setTimeout(()=>{
            signalContinueAt=0;
            if(active&&!document.hidden&&plot)void readSignals(plot.start);
          },1200);
        }
        receiptUpdate(changed||signalError);
      }
    }
  }
  let zoomOut,zoomIn,latestButton,retryButton,historyState;
  let symbol="",interval="5m",bars=[],snapshot=null,selection=null,plot=null;
  let visibleCount=null,viewEnd=null,ranges=[],oldest=null,historyRequest=null,failedBefore=null,pageBudget=0;
  let active=false,pending=null,timer,onSymbolChange,catalogId;
  const minCount=12,maxCount=480;
  const pointers=new Map(), navigationSurfaces=new WeakSet();
  let gesture=null,gestureSurface=null;
  const bandCache=new Map();
  const defaults={boll:!mountPoints,grid:true,period:20,deviations:2,bandReadings:true,legend:true,
    directions:true,candidates:true,intrabar:!mountPoints,pulses:!mountPoints,sampleSeconds:QuantDesk.network()==="mainnet"?60:10,gapReplay:!mountPoints,receipts:!mountPoints};
  const options={...defaults}, displayInputs={};
  let displayKey;
  let indicatorLayers, paneSettings, feedRevision=0;
  let strategySelect,strategyHint,sourceView,sourceOptions="",sourceScope="",overlayId="";
  let directionKey="",directionProfile,directionRead,directionTimer,directionState,dateInput,directionPending,directionHint,directionJump;
  let directionRevision=0,directionMemo=null;
  const directionPages=new Map(),directionErrors=new Map();
  const intrabarSeries=createA1IntrabarSeries(draw);
  const candleCandidates=createCandleCandidates(draw,readPriorCandles);
  const candleRepair=createCandleRepair(fillCandleGap,draw);
  let checkTimer=null,checkAt=0;
  function wakeDirections(at){
    if(!Number.isFinite(at)||at<=Date.now()||checkTimer&&checkAt<=at)return;
    clearTimeout(checkTimer);
    checkAt=at;
    checkTimer=setTimeout(()=>{
      checkTimer=null;checkAt=0;
      if(active&&!document.hidden&&options.directions)draw();
    },Math.max(30,at-Date.now()+5));
  }

  function node(tag, cls, value) {
    const n=document.createElement(tag);
    if(cls) n.className=cls;
    if(value!==undefined) n.textContent=value;
    return n;
  }
  function clearChartMarkers(){
    activeMarker=null;clearInspection();
    markerLayer.decision.close();
    markerLayer.replaceChildren();drawnMarkers="";
  }
  function selectTradeMarker(marker){
    clearInspection();
    activeMarker=markerIdentity(marker);selection=marker.ts;
    draw();
  }
  function leaveTradeMarker(){
    if(!activeMarker||markerLayer.decision.open)return;
    activeMarker=null;clearInspection();draw();
  }
  function createDecisionPopover(){
    const panel=node("div","tc-decision-panel"),body=node("div","tc-decision-body");
    const summary=node("button","tc-decision-summary");
    const header=node("div","tc-decision-head"),title=node("strong","","信号与执行详情");
    const dismiss=node("button","tc-settings-close","×");
    panel.id=mountPoints?"tc-preview-decision":"tc-decision";
    panel.hidden=true;panel.setAttribute("role","dialog");
    panel.setAttribute("aria-label",title.textContent);
    panel.setAttribute("popover","manual");
    dismiss.type="button";dismiss.setAttribute("aria-label","关闭执行详情");
    dismiss.onclick=()=>close(true);
    body.id=panel.id+"-body";body.tabIndex=0;
    summary.type="button";summary.setAttribute("aria-controls",body.id);
    header.append(title,dismiss);panel.append(summary,header,body);
    // The browser top layer escapes narrow, clipped chart panes without a modal backdrop.
    (panel.showPopover?root:document.body??root).append(panel);
    let anchor=null,button=null,painted="",mode=null,leaveTimer=null;
    function hold(){
      clearTimeout(leaveTimer);leaveTimer=null;
    }
    function leave(target){
      if(mode!=="hover"||target!==button)return;
      // The cursor must be able to cross the gap between the label and its card.
      hold();
      leaveTimer=setTimeout(()=>{if(mode==="hover")close();},320);
    }
    panel.onpointerenter=hold;
    panel.onpointerleave=()=>leave(button);
    summary.onfocus=()=>{hold();if(mode==="hover")mode="pinned";};
    summary.onclick=e=>{
      if(!anchor||mode==="detail")return;
      hold();mode="detail";
      bind(anchor,button);body.scrollTop=0;
      if(e?.detail===0)body.focus({preventScroll:true});
    };
    function close(restoreFocus=false){
      if(!anchor)return;
      hold();mode=null;
      const previous=button;
      previous.setAttribute("aria-expanded","false");
      if(restoreFocus)previous.focus?.({preventScroll:true});
      anchor=button=null;painted="";
      panel.hidePopover?.();panel.hidden=true;summary.replaceChildren();body.replaceChildren();
      leaveTradeMarker();
    }
    function position(){
      if(!anchor)return;
      const box=canvas.getBoundingClientRect();
      const x=box.left+anchor.x,y=box.top+anchor.y;
      const viewport=window.visualViewport;
      const left=(viewport?.offsetLeft??0)+10,top=(viewport?.offsetTop??0)+10;
      const right=left+(viewport?.width??window.innerWidth)-20;
      const bottom=top+(viewport?.height??window.innerHeight)-20;
      if(x<left-10||x>right+10||y<top-10||y>bottom+10){close();return;}
      const start=Math.max(left,box.left+plot.left),gap=anchor.half+(mode==="detail"?10:5);
      panel.style.maxWidth=Math.min(mode==="detail"?340:anchor.tags[0].projected?244:196,right-left)+"px";
      panel.style.width=mode==="detail"?"100%":"max-content";
      const width=panel.offsetWidth;
      const beside=x+gap+width<=right||x-gap-width>=start;
      const down=bottom-y>=y-top;
      const height=beside?bottom-top:Math.max(120,(down?bottom-y:y-top)-18);
      panel.style.maxHeight=Math.min(428,height,bottom-top)+"px";
      const h=panel.offsetHeight;
      const px=beside?(x+gap+width<=right?x+gap:x-gap-width):x-width/2;
      const py=beside?y-h/2:down?y+18:y-18-h;
      panel.style.left=Math.round(Math.max(left,Math.min(right-width,Math.max(start,px))))+"px";
      panel.style.top=Math.round(Math.max(top,Math.min(bottom-h,py)))+"px";
    }
    function paintSummary(tags){
      const tag=tags[0];
      // Keep the signal's own rows, including A1 corrections and the separate
      // trigger/confirmation clocks. Financial breakdowns stay in the detail.
      const lines=tag.rows.filter(([key])=>!["模拟本金","名义金额","占用保证金","平仓时间","扣费净额","段末状态"].includes(key));
      for(const [key,value] of tag.execution||[]){
        if(!["任务首仓","任务加仓","回放首仓","回放加仓","任务结果","执行状态","等待至"].includes(key))continue;
        if(key==="任务结果"&&tag.status==="blocked")continue;
        const short=value.split("，")[0].split(" · ")[0];
        lines.push([key,short]);
      }
      lines.push(...extraRows(tag));
      if(lines.length>9)lines.length=9;
      const signature=JSON.stringify(["summary",tag.buy,lines,tags.length]);
      if(signature===painted)return;
      painted=signature;
      summary.dataset.side=tag.buy?"buy":"sell";
      summary.setAttribute("aria-label",lines.map(pair=>pair.join(" ")).join("，")+"，查看详情");
      summary.replaceChildren(...lines.map(([key,value])=>{
        const row=node("span","tc-summary-row");
        row.append(node("span","",key),node("b","",value));
        return row;
      }));
    }
    function extraRows(t){
      return !t.fill&&!t.confirmed&&!t.observation&&!t.pulse&&!t.forming&&Number.isFinite(t.barTs)?followUp(t):[];
    }
    function paint(tags){
      const details=mode==="detail";
      panel.dataset.view=details?"detail":"summary";
      header.hidden=body.hidden=!details;summary.hidden=details;
      summary.setAttribute("aria-expanded",String(details));
      if(!details){paintSummary(tags);return;}
      const entries=tags.map(t=>({...t,rows:[...t.rows,...extraRows(t)]}));
      const signature=JSON.stringify(entries);
      if(signature===painted)return;
      painted=signature;
      const sections=entries.map(t=>{
        const card=node("section","tc-decision-event");
        card.dataset.side=t.buy?"buy":"sell";
        const [first,...rest]=t.rows;
        card.append(chartTipRow(...first));
        for(const [key,value] of t.execution||[]){
          const line=chartTipRow(key,value);
          line.className="tc-decision-result";
          card.append(line);
        }
        card.append(...rest.map(pair=>chartTipRow(...pair)));
        if(t.note&&!t.execution?.some(pair=>pair[1]===t.note))card.append(node("small","",t.note));
        return card;
      });
      body.replaceChildren(...sections,node("small","","时间为北京时间（UTC+8） · 以任务成交回执为准"));
    }
    function bind(marker,target){
      if(button!==target)button?.setAttribute("aria-expanded","false");
      anchor=marker;button=target;
      button.setAttribute("aria-expanded","true");
      paint(marker.tags);position();
    }
    function show(marker,target,source){
      if(source==="hover"&&mode==="detail")return;
      hold();
      if(button===target&&mode==="detail")return;
      if(source!=="hover"||target!==button)mode=source==="hover"?"hover":"pinned";
      if(!anchor){
        panel.hidden=false;panel.showPopover?.();
      }
      if(button!==target)body.replaceChildren();
      bind(marker,target);body.scrollTop=0;
      selectTradeMarker(marker);
      if(source==="keyboard")summary.focus({preventScroll:true});
    }
    function sync(layout){
      if(!anchor)return;
      // A late receipt can turn the inspected triangle into a B+/S+ label.
      const index=layout.findIndex(m=>m.ts===anchor.ts&&m.tags.some(t=>anchor.tags.some(a=>
        (a.origin??a.at??anchor.ts)===(t.origin??t.at??m.ts)&&a.buy===t.buy&&
        !!a.adding===!!t.adding&&!!a.fill===!!t.fill)));
      if(index<0){activeMarker=null;clearInspection();close();return;}
      activeMarker=markerIdentity(layout[index]);
      bind(layout[index],markerLayer.children[index]);
    }
    window.addEventListener("resize",position);
    window.addEventListener("scroll",position,true);
    window.visualViewport?.addEventListener("resize",position);
    window.visualViewport?.addEventListener("scroll",position);
    return {id:panel.id,show,leave,close,sync,get open(){return !!anchor;},contains:target=>panel.contains(target)};
  }
  function followUp(tag){
    const frame=frames[interval],i=lowerBound(tag.barTs);
    if(bars[i]?.ts!==tag.barTs)return [];
    const tail=bars.at(-1);
    const through=Math.min(snapshot?.as_of??Infinity,tail.ts+(snapshot?.forming?0:frame));
    return chartFollowUp(tag,bars[i],bars[i+1],frame,through);
  }
  let guide,stamp,inspectView=null,hoverFrame=0,pendingHover=null;
  function cancelHover(){
    if(hoverFrame)cancelAnimationFrame(hoverFrame);
    hoverFrame=0;pendingHover=null;
  }
  function clearInspection(){
    cancelHover();
    if(guide)guide.hidden=stamp.hidden=true;
    selection=null;inspectionPoint=null;
    if(!tip.hidden){
      tip.hidden=true;canvas.removeAttribute("aria-describedby");
    }
  }
  function showTip(bar,x,y){
    const point=inspectionPoint;
    const pane=point?.pane;
    const tags=markerDetails.get(bar.ts)||[];
    const signals=tags.filter(t=>!t.fill&&!t.preview).sort(chartSignalOrder);
    const focus=signals[0]||tags[0];
    const extras=pane?indicatorLayers.inspectAt(bar.ts,pane):
      focus?focus.rows.slice(0,focus.replay?2:undefined).map(([label,value])=>[label,value.replace(/^\d{2}\/\d{2} /,"")]):[];
    if(!pane&&signals.length>1){
      const opposite=signals.find(t=>t.buy!==focus.buy);
      if(opposite)extras.splice(0,extras.length,...[focus,opposite].map(t=>
        [t.rows[0][0],t.rows[0][1].replace(/^\d{2}\/\d{2} /,"")]));
      extras.unshift(["本根信号",signals.length+" 条 · "+(opposite?"双向":"最近")]);
    }
    candleTip.show(bar,plot,point?.x??x,point?.y??y,point?.pinned,extras);
    canvas.setAttribute("aria-describedby",tip.id);
  }
  function barAtPoint(point){
    if(!plot||point.x<plot.left||point.x>=plot.right||
       (point.y!==null&&(point.y<plot.top||point.y>plot.bottom)))return null;
    const ts=plot.start+Math.floor((point.x-plot.left)/plot.step)*frames[interval];
    return bars[lowerBound(ts)]?.ts===ts?ts:null;
  }
  function selectFrame(next) {
    const step=(recordedTape()?sourceView.frozen.seconds:QuantDesk.archive()?.interval_secs)||1;
    for(const button of frameBox.children)button.disabled=frames[button.dataset.frame]%step!==0;
    if(frames[next]%step!==0)next=Object.keys(frames).find(k=>frames[k]%step===0)||next;
    interval=next;
    for(const btn of frameBox.children) btn.setAttribute("aria-pressed",String(btn.dataset.frame===next));
  }
  function toggleFrame(next) {
    if(interval===next)return;
    const center=viewEnd!==null&&plot?(plot.start+plot.end)/2:null, count=plot?.count||80;
    selectFrame(next);
    resetFeed();
    if(center!==null){
      const frame=frames[next],target=(Math.floor(center/frame)+Math.floor(count/2))*frame;
      viewEnd=target*1000<Date.now()?target:null;
      visibleCount=count;
    }
  }
  function syncDisplay(){
    options.confirmed=chartConfirmedA1(directionProfile);
    options.taskConfirmed=chartConfirmedA1(sourceView?.profile);
    const historyHidden=options.historyHidden=a1NoTradingHistory(directionProfile);
    options.taskA1=a1NoTradingHistory(sourceView?.profile);
    if(directionState)directionState.hidden=historyHidden||!options.directions;
    displayInputs.directions?.closest?.("label")?.toggleAttribute("hidden",historyHidden);
    for(const [key,input] of Object.entries(displayInputs)){
      if(input.type==="checkbox")input.checked=options[key];
      else input.value=options[key];
    }
    if(displayInputs.sampleSeconds){
      const frozen=frozenReport(),fixed=!directionProfile?.rules&&directionProfile?.score_timing!=="intrabar";
      displayInputs.sampleSeconds.disabled=!!frozen||!options.directions||fixed||historyHidden;
      const projected=!!directionProfile?.projection&&!frozen;
      displayInputs.sampleSeconds.closest?.("label")?.toggleAttribute("hidden",historyHidden||projected);
      directionJump.hidden=true;
      if(frozen)displayInputs.sampleSeconds.value=String(frozen.seconds);else if(fixed)displayInputs.sampleSeconds.value="300";
      displayInputs.gapReplay.closest("label").hidden=!!mountPoints||!sourceView?.replayUrl;
      displayInputs.receipts.closest("label").hidden=!!mountPoints;
      displayInputs.candidates.disabled=!options.directions;
      displayInputs.candidates.closest("label").hidden=historyHidden;
      displayInputs.gapReplay.disabled=options.taskA1;
      if(options.taskA1)displayInputs.gapReplay.checked=false;
      displayInputs.intrabar.disabled=!options.confirmed;
      displayInputs.intrabar.closest?.("label")?.toggleAttribute("hidden",!options.confirmed);
      directionHint.textContent=projected?"△ 多、▽ 空。虚线表示 K 线候选，金点表示历史补算估算。有校准记录后自动替换。":frozen?"历史标记来自此任务保存的回测依据。采样和方向按原版本锁定，切换至最新行情后可调整。":options.confirmed?
        "△ 做多，▽ 做空，带 + 为加仓。盘中推算先显示原始方向，A1 更新后按策略方向画箭头，点按查看方向修正。B/S 是买卖成交，B+/S+ 是加仓成交。":
        "△ 多、▽ 空。同一次信号优先显示任务触发，其次是停机回放、历史推算。悬停或点按可查看来源和价格。盘中策略在 15 分钟及以下主图优先用 10 秒采样。";

    }
    for(const key of ["period","deviations","bandReadings"])displayInputs[key].disabled=!options.boll;
    indicatorLayers.setLegendVisible(options.legend);
  }
  function restoreDisplay(workspaceId){
    const key="gatequant.chart.display."+JSON.stringify([workspaceId??null,mountPoints?"preview":"terminal"]);
    if(key===displayKey)return;
    displayKey=key;
    let saved;
    try{saved=JSON.parse(window.localStorage.getItem(key));}catch{}
    for(const [name,initial] of Object.entries(defaults)){
      const input=displayInputs[name],value=saved?.[name];
      options[name]=initial;
      if(typeof value!==typeof initial)continue;
      if(name==="sampleSeconds"&&![10,60,300].includes(value))continue;
      if(!input)continue;
      if(input.type==="number"){
        input.value=value;
        if(!input.value||!input.validity.valid)continue;
      }
      options[name]=value;
    }
    bandCache.clear();syncDisplay();
  }
  function chartIndicators(view){
    const current=view.indicator_library??[],workspace=view.workspaceId??null;
    const follow=()=>indicatorLayers.configure(current,
      JSON.stringify([workspace,mountPoints?"preview":"terminal",view.profileId??null]));
    sourceView=view;
    const sources=view.chartSources||[];
    const key=JSON.stringify([workspace,view.taskScope,view.profileId]);
    if(key!==sourceScope){
      sourceScope=key;overlayId="";
    }
    const selected=sources.find(p=>p.id===overlayId);
    if(!selected)overlayId="";
    const label=view.profile?.name||view.profileId;
    const options=[["",label?"跟随当前策略 · "+label:"跟随当前策略"],
      ...sources.map(p=>[p.id,(p.name&&p.name!==p.id?p.name+" · ":"")+p.id+" ("+p.library.length+")"])];
    const signature=JSON.stringify(options);
    if(strategySelect&&signature!==sourceOptions){
      sourceOptions=signature;
      strategySelect.replaceChildren(...options.map(([value,text])=>new Option(text,value)));
    }
    if(strategySelect)strategySelect.value=overlayId;
    const count=(selected?.library??current).length;
    if(strategyHint)strategyHint.textContent=selected?"指标与历史多空跟随所选策略。成交标记仍跟随当前任务。":
      count?"自动加载 "+count+" 个策略输出，可在下方调整显示和顺序。":"当前策略没有自定义图表因子，可选择其他已保存策略。";
    directionProfile=selected?.profile??view.profile;
    const next=JSON.stringify([key,view.symbol,view.exchange,QuantDesk.selected(),directionProfile,!!view.readDirections,!!view.readIntrabar,view.replayScope]);
    const changed=directionKey!==next;
    if(changed){
      syncDisplay();

      stopDirections();candleCandidates.stop();intrabarSeries.stop(true);directionKey=next;directionPages.clear();directionErrors.clear();directionMemo=null;
    }
    return (selected?indicatorLayers.configure(selected.library,JSON.stringify([workspace,"terminal",selected.id])):follow())||changed;
  }

  function stopDirections(){
    clearTimeout(checkTimer);checkTimer=null;checkAt=0;
    clearTimeout(directionTimer);directionTimer=null;directionPending=null;
    directionRead?.abort();directionRead=null;
  }
  async function loadDirections(request){
    if(directionPending!==request)return;
    directionTimer=null;
    if(!active||document.hidden||!options.directions||!sourceView?.readDirections||a1NoTradingHistory(directionProfile)){
      directionPending=null;return;
    }
    // An incremental checkpoint can arrive behind wall time. Re-read
    // the open page instead of skipping any late published decisions.
    const {key,end}=request,previous=request.projection?null:directionPages.get(key),start=previous?.end??request.start;
    const controller=directionRead=new AbortController();
    let delay=0;
    try{
      const frozen=frozenReport();
      const page=frozen?await sourceView.readRecorded(frozen.id,start,end,controller):
        await sourceView.readDirections(directionProfile,start,end,controller,request.seconds,request.visible);
      if(controller!==directionRead)return;
      if(page.status==="pending"||page.status==="busy"){
        delay=page.status==="busy"?500:120;
      }else{
        if(page.status!=="ready"||page.profile_id!==directionProfile.id||page.symbol!==symbol||
          page.end!==end||page.start!==start||!Array.isArray(page.rows))
          throw new Error(page.message||"历史信号时间或策略不匹配");
        if(request.projection){
          if(!page.projection||page.exchange!==sourceView.exchange||!page.signal_version||
              !Array.isArray(page.coverage)||!page.coverage.length&&!page.chart||
              page.chart&&![page.chart.rows,page.chart.estimated,page.chart.coverage].every(Array.isArray))throw new Error("历史信号来源与当前行情不匹配");
          for(const [id,old] of directionPages)if(old.signal_version!==page.signal_version)directionPages.delete(id);
        }
        const merged=extendDirections(previous,page);
        if(request.projection&&page.history_repair?.next&&page.history_repair.until>start&&page.history_repair.through<end)
          merged.checkAfter=Date.now()+(page.history_repair.state==="retry"?60000:15000);
        if(request.projection){
          merged.requested=request.visible;
          if(page.chart?.pending){
            const seconds=Number(page.chart.retry_seconds)||15;
            merged.checkAfter=Date.now()+(page.chart.retry?Math.max(2,Math.min(seconds,60))*1000:2500);
          }
          if(page.chart?.observe&&!merged.checkAfter)merged.checkAfter=Date.now()+15000;
          if(merged.checkAfter)wakeDirections(merged.checkAfter);
        }
        directionPages.delete(key);
        directionPages.set(key,merged);
        while(directionPages.size>48)directionPages.delete(directionPages.keys().next().value);
        directionRevision++;
        directionErrors.delete(key);
      }
    }catch(error){
      if(controller!==directionRead)return;
      wakeDirections(Date.now()+30010);
      directionErrors.set(key,{until:Date.now()+30000,
        text:error.status===404?"回测依据不可用，请检查是否已移除该报告":error.message||"历史信号暂不可用"});
    }finally{
      if(directionRead===controller){
        directionRead=null;
        if(delay)directionTimer=setTimeout(()=>loadDirections(request),delay);
        else{
          directionPending=null;
          if(active&&!document.hidden)draw();
        }
      }
    }
  }
  function a1ChartEstimates(rows,frame,taskPulses){
    const empty=new Map();
    if(!chartConfirmedA1(directionProfile)||!options.intrabar||!sourceView?.readIntrabar||
       directionProfile.score_timing!=="intrabar"||!active||document.hidden)return empty;
    const from=rows[0].ts,until=rows.at(-1).ts+frame,now=Date.now();
    const quick=intrabarSeries.project(directionProfile,sourceView.readIntrabar,from,until,frame,now);
    if(!quick)return empty;
    let liveLabel="";
    if(viewEnd===null&&rows.at(-1).ts===bars.at(-1)?.ts){
      const tail=rows.at(-1),current=quick.groups.get(tail.ts)?.[0];
      const forming=a1FormingDirection(directionProfile,tail,frame,snapshot,indicatorLayers,now/1000);
      if(forming?.tag&&!current)quick.groups.set(tail.ts,[forming.tag]);
      if(frame===900){
        const livePulse=!overlayId&&options.receipts&&options.taskConfirmed&&
          Array.from((taskPulses||livePulses).values()).find(p=>p.ts>=tail.ts&&p.ts<tail.ts+frame);
        liveLabel=current?.rows[0][0]||forming?.label||"";
        if(livePulse)liveLabel="A1 "+a1Direction(livePulse.side===1)+
          ([1,-1].includes(livePulse.raw_side)&&livePulse.raw_side!==livePulse.side?" · 已修正":"");
      }
    }
    // Keep the sampler's raw/15m metadata so a recorded task candidate
    // still owns its window; no simulated executions seed this layer.
    const estimates=mergeA1Intrabar(new Map(),quick.groups);
    // A raw estimate is not a second signal if this task recorded one for
    // the same strategy window. Overlay indicators remain separate.
    const observed=taskPulses&&!overlayId&&new Set([...taskPulses.keys()].map(t=>chartSignalWindow(t,"quote",900)));
    let hidden=0;
    if(observed)for(const [ts,tags] of estimates){
      const separate=tags.filter(tag=>!observed.has(tag.bucket));
      hidden+=tags.length-separate.length;
      if(separate.length)estimates.set(ts,separate);else estimates.delete(ts);
    }
    const count=Array.from(estimates.values()).reduce((n,g)=>n+g.length,0);
    if(hidden&&!count&&!liveLabel)return estimates;
    estimates.notice=[liveLabel||(count?"盘中推算 "+count+" 次":quick.ready&&!quick.loading?"盘中推算 0 次":"盘中推算中"),
      quick.coarser?"含 1 分钟采样":null,quick.failed?"部分推算暂不可用":quick.partial?"采样有缺口":null].filter(Boolean).join(" · ");
    return estimates;
  }
  function historicalDirections(rows,frame,taskPulses){
    if(!rows.length||!directionState)return new Map();
    const contract=chartSignalContract(directionProfile);
    if(a1NoTradingHistory(directionProfile)){
      if(directionPending)stopDirections();
      directionState.hidden=true;directionState.textContent="";
      return contract&&contract!==symbol?new Map():a1ChartEstimates(rows,frame,taskPulses);
    }
    if(!directionProfile||!sourceView?.readDirections||contract&&contract!==symbol){
      directionState.textContent=!directionProfile?"请选择策略":!sourceView?.readDirections?"登录后可查看历史多空":"请切换至 "+contract;
      return new Map();
    }
    const from=rows[0].ts,until=rows.at(-1).ts+frame,now=Date.now();
    const realtime=directionProfile.score_timing==="intrabar";
    const frozen=frozenReport();
    const seconds=frozen?.seconds??directionInterval(directionProfile,frame,options.sampleSeconds);
    const projected=!frozen&&!!directionProfile.projection;
    const windows=frozen?recordedWindows(frozen,from,until):projected?
      projectionWindows(from,until,now/1000,seconds):directionWindows(from,until,frame,now/1000,seconds);
    const available=windows.map(w=>directionPages.get(w.key)).filter(Boolean);
    const failed=w=>directionErrors.get(w.key)?.until>now;
    const needed=w=>{
      if(failed(w)){wakeDirections(directionErrors.get(w.key).until);return false;}
      const cached=directionPages.get(w.key);
      if(!cached)return true;
      if(!projected)return cached.end<w.end;
      if(cached.end<w.end&&!(cached.chart?.retry&&cached.checkAfter>now))return true;
      if(cached.checkAfter<=now)return true;
      if(cached.checkAfter)wakeDirections(cached.checkAfter);
      const [left,right]=w.visible;
      if(cached.chart?.retry&&cached.checkAfter>now&&left>=cached.requested[0])return false;
      return cached.requested&&(left<cached.requested[0]||right>cached.requested[1])&&
        !chartCoverage([cached]).some(([a,b])=>a<=left&&b>=right);
    };
    const next=windows.find(needed);
    const oldest=windows.at(-1);
    let warm;
    if(!frozen&&!next&&oldest&&oldest.start-oldest.width>=terminalHistoryStart()&&oldest.width<directionPage){
      const {width}=oldest,start=oldest.start-width;
      const page={start,end:oldest.start,width,seconds,key:seconds+"/"+width+"/"+start};
      if(!directionPages.has(page.key)&&!failed(page))warm=page;
    }
    if(directionPending){
      if(!windows.some(w=>w.key===directionPending.key)&&directionPending.key!==warm?.key)
        stopDirections();
      else if(next?.key===directionPending.key&&directionPending.warming){
        directionPending.warming=false;
        if(!directionRead)stopDirections();
      }
    }
    if(!directionPending&&(next||warm)&&active&&!document.hidden){
      const request=directionPending=next||{...warm,warming:true};
      directionTimer=setTimeout(()=>loadDirections(request),next?16:450);
    }
    if(!directionMemo||directionMemo.revision!==directionRevision||directionMemo.from!==from||
        directionMemo.until!==until||directionMemo.frame!==frame){
      const groups=projected?projectionGroups(available,frame,from,until):
        directionGroups(available,frame,from,until,directionProfile);
      const count=Array.from(groups.values()).reduce((s,x)=>s+x.length,0);
      const samples=new Set();
      for(const page of available){
        if(projected){projectionSamples(page,from,until,samples);continue;}
        samples.add(page.sample_seconds??300);
        for(const row of page.rows)if(row.sample_seconds&&row.ts>from&&row.ts<=until)samples.add(row.sample_seconds);
      }
      const periods=Array.from(samples).sort((a,b)=>a-b).map(sampleLabel).join(" / ");
      const closedOnly=realtime&&available.some(page=>page.timing!=="intrabar");
      const rule=utHullChartRule(directionProfile);
      groups.sampling=frozen?["回测依据",sampleLabel(seconds)].join(" · "):periods&&[rule?rule.minutes+" 分钟策略":null,directionProfile.execution_modules?"分仓前候选":null,realtime&&!closedOnly?"盘中":null,periods].filter(Boolean).join(" · ");
      directionMemo={from,until,frame,revision:directionRevision,groups,count,periods,closedOnly};
    }
    const {groups,count,periods,closedOnly}=directionMemo;
    const error=windows.find(failed);
    groups.notice=error?directionErrors.get(error.key).text:closedOnly?"该区间只记录了收盘信号":null;
    if(projected){
      const {longs,shorts}=groups.counts;
      const busy=next&&!available.length?"读取历史信号中…":null;
      const summary=longs+shorts?"多 "+longs+" · 空 "+shorts:groups.rangeNote?"":"本段无信号";
      const label=groups.rangeNote==="此区间无信号归档"?groups.rangeNote:
        [summary,groups.rangeNote].filter(Boolean).join(" · ");
      groups.notice=groups.notice||busy||[overlayId,available.some(p=>p.chart?.estimated?.some(s=>s.end>from&&s.start<until))||!periods?"历史多空":"校准归档",periods,label].filter(Boolean).join(" · ");
      if(directionState.textContent!==groups.notice)directionState.textContent=groups.notice;
      directionJump.hidden=!(groups.latest>0);
      if(groups.latest>0&&directionJump.dataset.at!==String(groups.latest)){
        directionJump.dataset.at=String(groups.latest);
        directionJump.textContent="定位最近信号 · "+chartHistoryTime.format(groups.latest*1000);
      }
      return groups;
    }
    const msg=groups.notice||(frozen&&!next?"回测依据 · "+sampleLabel(seconds)+"采样 · "+count+" 个候选":next?"正在读取此区间的历史信号…":
      directionProfile.id+" · "+periods+"采样 · "+count+(directionProfile.execution_modules?" 个分仓前候选":" 个信号")+(available.some(p=>p.missing)?" · 部分行情有缺口":"")+
      (available.length&&available.every(p=>p.saved)?" · 已保存在本工作台":""));
    if(directionState.textContent!==msg)directionState.textContent=msg;
    return groups;
  }

  function jumpToDate(){
    if(!dateInput.value||!dateInput.reportValidity()||!bars.length)return;
    const day=Date.parse(dateInput.value+"T12:00:00+08:00")/1000;
    if(!Number.isFinite(day))return;
    settings.close();
    jumpToSignal(day);
  }
  function jumpToSignal(ts){
    if(!Number.isSafeInteger(ts)||!bars.length)return;
    const frame=frames[interval],bar=Math.floor(ts/frame)*frame;
    const end=bar+Math.floor((plot?.count||80)/2)*frame;
    // On a daily chart, centring a recent archived signal can land past
    // today or beyond the tape and make the target disappear.
    const page=archivedPage(bar);
    jumpToEnd(page?Math.min(end,(Math.floor(page.archive_range[1]/frame)-1)*frame):end);
  }
  function jumpToEnd(end){
    if(end>=bars.at(-1).ts){goLatest();return;}
    cancelGesture();clearInspection();stopDirections();activeMarker=null;
    markerLayer.decision.close();
    historyRequest?.abort();historyRequest=null;failedBefore=null;oldest=null;pageBudget=0;
    viewEnd=end;
    draw();
    requestHistory(Math.max(4,Math.ceil(((plot?.count||80)+(indicatorLayers.warmup||0))/180)+1));
  }

  function buildOptions() {
    const group=node("div","tc-settings"),open=node("button","tc-settings-open","K 线设置");
    open.type="button";open.title="K 线设置";open.setAttribute("aria-label",open.title);
    open.setAttribute("aria-haspopup","dialog");
    settings=node("dialog","tc-settings-dialog");
    const header=node("header","tc-settings-head"),title=node("h2","","K 线设置"),close=node("button","tc-settings-close","×");
    title.id=mountPoints?"tc-preview-settings-title":"tc-settings-title";
    title.tabIndex=-1;title.autofocus=true;
    settings.setAttribute("aria-labelledby",title.id);
    close.type="button";close.setAttribute("aria-label","关闭 K 线设置");
    header.append(title,close);
    const body=node("div","tc-options"),main=node("section","tc-main-options");
    function field(key,label,min,max,step){
      const row=node("label","tc-option"),input=displayInputs[key]=node("input");
      input.type=min===undefined?"checkbox":"number";
      if(input.type==="number"){
        input.min=min;input.max=max;input.step=step;
      }else input.setAttribute("role","switch");
      input.setAttribute("aria-label",label);
      input.addEventListener("change",()=>{
        if(input.type==="number"&&(!input.value||!input.validity.valid)){input.value=options[key];return;}
        options[key]=input.type==="number"?Number(input.value):input.checked;
        try{window.localStorage.setItem(displayKey,JSON.stringify(options));}catch{}
        if(key==="period"||key==="deviations")bandCache.clear();
        if(key==="receipts")stopReceiptReads();
        if(key==="pulses")directionMemo=null;
        if(key==="intrabar"||key==="directions")intrabarSeries.stop();
        if(key==="directions"||key==="candidates")candleCandidates.stop();
        if(key==="directions"){
          stopDirections();directionState.hidden=!options.directions;
          if(options.directions)directionErrors.clear();
        }
        syncDisplay();draw();
        if(options.boll&&["boll","period","deviations"].includes(key))requestHistory(2);
      });
      row.append(node("span","",label),input);
      return row;
    }
    const display=node("div","tc-display-options");
    display.append(field("grid","网格线"),field("legend","指标横条"));
    const bands=node("div","tc-band-options"),parameters=node("div","tc-band-parameters");
    parameters.append(field("period","周期",2,60,1),field("deviations","标准差倍数",0.5,6,0.5),field("bandReadings","显示数值"));
    bands.append(field("boll","布林带 BOLL"),parameters);
    main.append(node("h3","","K 线主图"),display,bands);
    {
      const layers=node("div","tc-history-options");
      directionState=node("small","tc-replay-state");
      directionHint=node("small","tc-replay-state");
      directionJump=node("button","tc-direction-jump","定位最近信号");
      directionJump.type="button";directionJump.hidden=true;
      directionJump.onclick=()=>{settings.close();jumpToSignal(Math.floor(Number(directionJump.dataset.at)));};

      const dateRow=node("div","tc-date-row"),jump=node("button","secondary","跳转");
      dateInput=node("input");dateInput.type="date";
      dateInput.setAttribute("aria-label","历史日期（北京时间）");
      jump.type="button";jump.onclick=jumpToDate;
      dateRow.append(dateInput,jump);
      const sampleRow=node("label","tc-sample-row","历史采样"),sample=displayInputs.sampleSeconds=node("select");
      sample.append(new Option("自动 · 优先 10 秒","10"),new Option("1 分钟","60"),new Option("5 分钟","300"));
      sample.onchange=()=>{
        options.sampleSeconds=Number(sample.value);
        try{window.localStorage.setItem(displayKey,JSON.stringify(options));}catch{}
        stopDirections();directionMemo=null;directionErrors.clear();draw();
      };
      sampleRow.append(sample);
      layers.append(field("directions","△ / ▽ 历史多空"),field("candidates","K 线候选预览"),field("intrabar","盘中推算多空"),sampleRow,directionState,directionJump,directionHint,
        field("gapReplay","停机逐笔回放"),field("receipts","任务触发与实际成交"));
      main.append(node("h3","","跳转到日期 · 北京时间"),dateRow,node("h3","","交易标记"),layers);
      replayLink=node("a","text-link tc-replay-link","停机信号 · 逐笔回放 ↗");
      replayLink.target="_blank";replayLink.rel="noopener";replayLink.hidden=true;
      replayState=node("small","tc-replay-state");
      main.append(replayLink,replayState);
    }
    paneSettings=node("fieldset","tc-pane-options");
    body.append(main);
    if(!mountPoints){
      const source=node("section","tc-strategy-source"),label=node("label","","图表指标与历史多空");
      strategySelect=node("select");strategySelect.id="tc-strategy-source";
      strategySelect.setAttribute("aria-label","策略因子");
      strategyHint=node("small");strategyHint.setAttribute("role","status");
      strategySelect.onchange=()=>{
        if(!sourceView)return;
        overlayId=strategySelect.value;
        chartIndicators(sourceView);draw();requestHistory(3);
      };
      label.append(strategySelect);source.append(label,strategyHint);body.append(source);
    }
    body.append(paneSettings);
    const footer=node("footer","tc-settings-foot"),done=node("button","tc-settings-done","完成");
    done.type="button";
    footer.append(node("small","","仅调整图表显示，设置自动保存"),done);
    settings.append(header,body,footer);group.append(open,settings);
    if(chartToggle)group.append(chartToggle);
    open.onclick=()=>{
      if(dateInput){
        const day=ms=>new Date(ms+28800000).toISOString().slice(0,10);
        dateInput.min=day((recordedTape()?sourceView.frozen.start:terminalHistoryStart())*1000);
        dateInput.max=day(candleEnd()*1000);
        dateInput.value=plot?day((plot.start+plot.end)*500):dateInput.max;
      }
      settings.showModal();
    };
    close.onclick=done.onclick=()=>settings.close();
    settings.addEventListener("click",event=>{
      if(event.target!==settings)return;
      const box=settings.getBoundingClientRect();
      if(event.clientX<box.left||event.clientX>box.right||event.clientY<box.top||event.clientY>box.bottom)settings.close();
    });
    settings.addEventListener("keydown",event=>{
      if(event.key==="Enter"&&event.target.type==="number"){event.preventDefault();event.target.blur();}
    });
    return group;
  }
  function buildViewTools(){
    const group=node("div","tc-view-tools");
    group.setAttribute("role","group");group.setAttribute("aria-label","K 线视图");
    function control(action,label,title,run){
      const button=node("button","",label);
      button.type="button";button.dataset.chartAction=action;button.title=title;button.setAttribute("aria-label",title);
      button.addEventListener("click",run);group.append(button);
      return button;
    }
    zoomOut=control("zoom-out","−","缩小 K 线",()=>zoom(1.25));
    zoomIn=control("zoom-in","+","放大 K 线",()=>zoom(.8));
    latestButton=control("latest","回到最新","回到最新 K 线并跟随行情",switchHorizon);
    historyState=node("span","tc-history-state");historyState.setAttribute("role","status");group.append(historyState);
    retryButton=control("retry","重试","重新加载历史 K 线",()=>{failedBefore=null;updateViewTools();requestHistory(3);});
    return group;
  }
  function updateViewTools(){
    root.dataset.chartView=viewEnd===null?"latest":"history";
    zoomOut.disabled=!plot||plot.count>=maxCount;
    zoomIn.disabled=!plot||plot.count<=minCount;
    const label=viewEnd!==null&&pinned?"回到任务":reportEnd&&!pinned&&viewEnd===null?"回到任务":"回到最新";
    latestButton.disabled=!plot&&!reportEnd||viewEnd===null&&!reportEnd;
    latestButton.textContent=label;
    latestButton.title=label==="回到任务"?"查看任务截止时的 K 线":"回到最新 K 线并跟随行情";
    latestButton.setAttribute("aria-label",latestButton.title);
    root.dataset.horizon=pinned?"report":"latest";
    const failed=failedBefore!==null&&failedBefore===historyCursor();
    retryButton.hidden=!failed;
    const atStart=plot&&oldest!==null&&plot.start<=oldest;
    const loading=historyRequest&&historyCursor(false)!==null;
    const msg=loading?"正在加载历史":failed?"历史加载失败":atStart?"已到最早记录":"";
    if(historyState.textContent!==msg)historyState.textContent=msg;
    historyState.hidden=!msg;
  }
  function cancelGesture(){
    const ids=[...pointers.keys()], surface=gestureSurface;
    gesture?.press.cancel();
    pointers.clear();gesture=null;gestureSurface=null;
    surface?.classList.remove("is-dragging");
    for(const id of ids)if(surface?.hasPointerCapture(id))surface.releasePointerCapture(id);
  }
  function goLatest(){
    stopDirections();
    if(running&&viewEnd!==null)stopReceiptReads();
    cancelGesture();viewEnd=null;clearInspection();failedBefore=null;
    historyRequest?.abort();historyRequest=null;pageBudget=0;
    draw();requestHistory(3);
  }
  function moveView(end,count,keepSelection=false){
    if(!bars.length)return;
    const frame=frames[interval],latest=bars.at(-1).ts;
    // Keep part of the oldest loaded window visible while the next page is pending.
    const first=bars[0].ts,overhang=oldest===null?Math.floor(count*.4):0;
    const earliestEnd=first+(count-1-overhang)*frame;
    const target=Math.min(latest,Math.max(earliestEnd,Math.round(end/frame)*frame));
    viewEnd=target>=latest?null:target;
    if(!keepSelection)clearInspection();
    draw();requestHistory(3);
  }
  function zoom(factor,anchor){
    if(!plot)return;
    const count=Math.max(minCount,Math.min(maxCount,Math.round(plot.count*factor)));
    if(count===plot.count)return;
    const fraction=anchor??(viewEnd===null?1:.5);
    const target=plot.end+(count-plot.count)*(1-fraction)*frames[interval];
    visibleCount=count;moveView(target,count,true);
  }
  function bindNavigation(surface){
    if(navigationSurfaces.has(surface))return;
    navigationSurfaces.add(surface);
    surface.tabIndex=0;
    const isPrice=surface===canvas;
    const localX=x=>x-canvas.getBoundingClientRect().left;
    const fraction=x=>Math.max(0,Math.min(1,(localX(x)-plot.left)/(plot.right-plot.left)));
    const pointFor=(ev,pinned=false)=>({x:localX(ev.clientX),
      y:isPrice?ev.clientY-canvas.getBoundingClientRect().top:null,pinned,pane:isPrice?null:surface});
    const press=chartLongPress(inspect);
    let closingPress=null;
    function restartGesture(){
      press.cancel();
      if(!pointers.size||!plot){gesture=null;gestureSurface=null;surface.classList.remove("is-dragging");return;}
      const [a,b]=pointers.values();
      gesture={x:a.x,y:a.y,end:plot.end,count:plot.count,step:plot.step,dragging:false,press};
      if(b){
        gesture.distance=Math.max(1,Math.hypot(a.x-b.x,a.y-b.y));
        gesture.anchor=fraction((a.x+b.x)/2);
        clearInspection();draw();
      }
    }
    function inspect(ev){
      if(!active||!plot||!inspectView||markerLayer.decision.open)return;
      const repaint=!!activeMarker;
      activeMarker=null;
      const point=pointFor(ev,ev.pointerType==="touch");
      const next=barAtPoint(point);
      if(next===null){
        if(selection!==null){clearInspection();if(repaint)draw();else inspectView();}
        return;
      }
      inspectionPoint=point;
      if(next===selection&&!tip.hidden&&point.y!==null){placeChartTip(tip,plot,point.x,point.y,point.pinned);return;}
      selection=next;
      if(repaint)draw();else inspectView();
    }
    surface.addEventListener("pointerdown",ev=>{
      cancelHover();
      if(!plot||ev.button!==0||pointers.size>=2||gestureSurface&&gestureSurface!==surface)return;
      closingPress=markerLayer.decision.open?ev.pointerId:null;
      if(ev.pointerType==="mouse")surface.focus({preventScroll:true});
      gestureSurface=surface;
      pointers.set(ev.pointerId,{x:ev.clientX,y:ev.clientY});
      surface.setPointerCapture(ev.pointerId);restartGesture();
      if(ev.pointerType==="touch"){
        dismiss();
        if(pointers.size===1&&closingPress===null)press.arm(ev);
      }
    });
    surface.addEventListener("contextmenu",ev=>{
      if(ev.pointerType==="touch"||press.held)ev.preventDefault();
    });
    surface.addEventListener("pointermove",ev=>{
      if(!plot)return;
      if(!pointers.has(ev.pointerId)){
        if(!pointers.size&&ev.pointerType!=="touch"){
          pendingHover=ev;
          if(!hoverFrame)hoverFrame=requestAnimationFrame(()=>{
            const last=pendingHover;
            hoverFrame=0;pendingHover=null;
            if(last)inspect(last);
          });
        }
        return;
      }
      pointers.set(ev.pointerId,{x:ev.clientX,y:ev.clientY});
      if(!gesture)return;
      if(press.move(ev))return;
      const [a,b]=pointers.values();
      if(b){
        const distance=Math.max(1,Math.hypot(a.x-b.x,a.y-b.y));
        visibleCount=Math.max(minCount,Math.min(maxCount,Math.round(gesture.count*gesture.distance/distance)));
        const offset=(1-fraction((a.x+b.x)/2))*visibleCount-(1-gesture.anchor)*gesture.count;
        inspectionPoint=null;
        gesture.dragging=true;moveView(gesture.end+offset*frames[interval],visibleCount,true);
      }else{
        const dx=a.x-gesture.x,dy=a.y-gesture.y;
        const touch=ev.pointerType==="touch";
        if(!gesture.dragging&&(Math.abs(dx)<(touch?8:4)||touch&&Math.abs(dx)<=Math.abs(dy)))return;
        press.cancel();
        inspectionPoint=touch?null:pointFor(ev);
        gesture.dragging=true;moveView(gesture.end-dx/gesture.step*frames[interval],gesture.count,true);
      }
      surface.classList.add("is-dragging");
    });
    function release(ev){
      if(!pointers.has(ev.pointerId))return;
      const pinching=pointers.size>1;
      if(ev.pointerType==="touch"||ev.type!=="pointerup")dismiss();
      else if(!pinching&&ev.pointerId!==closingPress)inspect(ev);
      closingPress=null;
      pointers.delete(ev.pointerId);restartGesture();
      if(pinching&&gesture)gesture.dragging=true;
    }
    for(const type of ["pointerup","pointercancel","lostpointercapture"])surface.addEventListener(type,release);
    function dismiss(){
      cancelHover();
      if(selection===null)return;
      clearInspection();
      if(activeMarker)draw();else inspectView?.();
    }
    surface.addEventListener("pointerleave",ev=>{
      if(ev.pointerType!=="touch"&&!pointers.size&&(inspectionPoint||pendingHover))dismiss();
    });
    surface.addEventListener("blur",dismiss);
    if(isPrice){
      function insideDecision(ev){
        return markerLayer.contains(ev.target)||markerLayer.decision.contains(ev.target);
      }
      document.addEventListener("pointerdown",ev=>{
        if(gestureSurface&&ev.target!==gestureSurface&&ev.pointerType==="touch")gesture?.press.cancel();
        if(insideDecision(ev))return;
        markerLayer.decision.close();
        if(!navigationSurfaces.has(ev.target))dismiss();
        if(activeMarker)leaveTradeMarker();
      });
      document.addEventListener("click",ev=>{
        if(markerLayer.decision.open&&!insideDecision(ev))markerLayer.decision.close();
      },true);
      document.addEventListener("keydown",ev=>{
        if(ev.key==="Escape"){
          if(markerLayer.decision.open){markerLayer.decision.close(true);return;}
          if(!tip.hidden)dismiss();
          if(activeMarker)leaveTradeMarker();
        }
      });
    }
    let wheelRemainder=0,lastWheel=0,wheelScope="";
    const wheel=ev=>{
      cancelHover();
      if(!plot||!ev.deltaX&&!ev.deltaY)return;
      activeMarker=null;
      markerLayer.decision?.close();
      inspectionPoint=pointFor(ev);
      const unit=ev.deltaMode===1?16:ev.deltaMode===2?plot.right-plot.left:1;
      const horizontal=Math.abs(ev.deltaX)>Math.abs(ev.deltaY);
      if(!ev.ctrlKey&&(horizontal||ev.shiftKey)){
        ev.preventDefault();
        const delta=(horizontal?ev.deltaX:ev.deltaY)*unit/plot.step;
        const scope=symbol+"|"+interval,now=performance.now();
        if(wheelScope!==scope||now-lastWheel>250||delta*wheelRemainder<0)wheelRemainder=0;
        wheelScope=scope;lastWheel=now;wheelRemainder+=delta;
        const slots=Math.trunc(wheelRemainder);
        if(slots){wheelRemainder-=slots;moveView(plot.end+slots*frames[interval],plot.count,true);}
        return;
      }
      wheelRemainder=0;
      if(!ev.deltaY)return;
      ev.preventDefault();
      zoom(Math.exp(Math.max(-1,Math.min(1,ev.deltaY*unit*.0025))),fraction(ev.clientX));
    };
    surface.addEventListener("wheel",wheel,{passive:false});
    if(isPrice)markerLayer.addEventListener("wheel",wheel,{passive:false});
    surface.addEventListener("keydown",ev=>{
      if(!plot||ev.altKey||ev.ctrlKey||ev.metaKey)return;
      const {end,start,count}=plot,frame=frames[interval];
      switch(ev.key){
        case "+":case "=":zoom(.8);break;
        case "-":zoom(1.25);break;
        case "End":goLatest();break;
        case "PageUp":case "PageDown":moveView(end+(ev.key==="PageUp"?-1:1)*Math.max(1,Math.floor(count*.8))*frame,count);break;
        case "ArrowLeft":case "ArrowRight":{
          const left=ev.key==="ArrowLeft",ts=selection??end;
          const index=left?lowerBound(ts)-1:lowerBound(ts+1);
          const target=bars[index]?.ts;
          if(target===undefined){if(left)moveView(end-frame,count);break;}
          inspectionPoint=null;selection=target;
          if(viewEnd===null&&target<end)viewEnd=end;
          if(target<start||target>end)moveView(target<start?target+(count-1)*frame:target,count,true);
          else draw();
          break;
        }
        case "Escape":dismiss();break;
        default:return;
      }
      ev.preventDefault();
    });
  }
  function mount() {
    root=mountPoints?.root??document.getElementById("terminal-chart");
    head=mountPoints?.head??document.getElementById("terminal-chart-toolbar");
    const quote=mountPoints?.quote??document.getElementById("terminal-chart-quote");
    tools=mountPoints?.tools??document.getElementById("terminal-chart-tools");
    const dock=mountPoints?mountPoints.dock:document.getElementById("terminal-dock-indicator");
    if(!root||!head||!quote||!tools) return false;
    volumeCanvas=mountPoints?.volume??node("canvas","");
    if(!mountPoints)volumeCanvas.id="terminal-volume";
    canvas=node("canvas","tc-canvas"); canvas.tabIndex=0; canvas.setAttribute("role","img");
    if(!mountPoints){
      chartToggle=document.getElementById("terminal-chart-toggle");
      canvas.id="terminal-chart-candles";
    }
    ctx=canvas.getContext("2d");
    priceEl=node("b","tc-price"); infoEl=node("span","tc-indicators");
    emptyEl=node("div","tc-empty","正在读取行情…");
    markerLayer=node("div","tc-trade-markers");
    candleTip=createCandleTip(mountPoints?"tc-preview-tip":"tc-candle-tip",()=>chartQuantityUnit(symbol));
    tip=candleTip.box;
    guide=node("i","tc-price-guide");stamp=node("span","tc-guide-time");
    guide.hidden=stamp.hidden=true;
    guide.setAttribute("aria-hidden","true");stamp.setAttribute("aria-hidden","true");
    root.append(canvas,emptyEl,markerLayer,guide,stamp,tip);
    markerLayer.decision=createDecisionPopover();
    symbolEl=node("select","tc-symbol"); symbolEl.setAttribute("aria-label","图表合约");
    symbolEl.addEventListener("change",()=>{const next=symbolEl.value; setSymbol(next); if(onSymbolChange)onSymbolChange(next);});
    frameBox=node("div","tc-frames"); frameBox.setAttribute("role","group"); frameBox.setAttribute("aria-label","K 线周期");
    for(const frame of Object.keys(frames)){
      const btn=node("button","",frame.slice(0,-1)+({m:"分",h:"小时",d:"日"}[frame.slice(-1)])); btn.type="button";
      btn.dataset.frame=frame; btn.setAttribute("aria-pressed",String(frame===interval));
      btn.addEventListener("click",()=>toggleFrame(frame)); frameBox.append(btn);
    }
    timeEl=node("span","tc-bar-time");markerLegend=node("small","tc-marker-legend");markerLegend.hidden=true;
    quote.append(symbolEl,priceEl);
    if(mountPoints){
      quote.append(infoEl);
      tools.append(frameBox,timeEl,buildViewTools(),buildOptions(),markerLegend);
    }else{
      const readings=node("div","tc-readings");
      readings.append(timeEl,markerLegend,infoEl);
      tools.append(frameBox,buildViewTools(),buildOptions());
      head.append(readings);
    }
    indicatorLayers=createIndicatorChartLayers(root,draw,requestHistory,bindNavigation,paneSettings,volumeCanvas,dock,
      mountPoints?mountPoints.dockReading:document.getElementById("terminal-dock-reading"));
    bindNavigation(canvas);
    if(window.ResizeObserver){
      let previousWidth=null;
      const observer=new ResizeObserver(()=>{
        draw();
        const width=canvas.clientWidth;
        if(width!==previousWidth){previousWidth=width;requestHistory(3);}
      });
      for(const layer of [root,head,volumeCanvas])observer.observe(layer);
      if(dock)observer.observe(dock);
    }else window.addEventListener("resize",draw);
    document.addEventListener("visibilitychange",()=>{if(active&&!document.hidden){refresh();requestHistory(3);}else stopReads();});
    return true;
  }
  function bandsFor(first,end){
    return bars.slice(first,end).map((bar,index)=>{
      if(bandCache.has(bar.ts))return bandCache.get(bar.ts);
      const i=first+index;
      const n=options.period;
      if(i<n-1||bar.ts-bars[i-n+1].ts!==(n-1)*frames[interval])return null;
      let sum=0,squared=0;
      for(let j=i-n+1;j<=i;j++)sum+=bars[j].close;
      const mid=sum/n;
      for(let j=i-n+1;j<=i;j++)squared+=(bars[j].close-mid)**2;
      const delta=Math.sqrt(squared/n)*options.deviations,band=[mid+delta,mid,mid-delta];
      bandCache.set(bar.ts,band);return band;
    });
  }
  function lowerBound(ts){
    let low=0,high=bars.length;
    while(low<high){
      const mid=Math.floor((low+high)/2);
      if(bars[mid].ts<ts)low=mid+1;else high=mid;
    }
    return low;
  }
  function mergeRange(start,end){
    const merged=[];
    for(const range of [...ranges,{start,end}].sort((a,b)=>a.start-b.start)){
      const last=merged.at(-1);
      if(last&&range.start<=last.end+frames[interval])last.end=Math.max(last.end,range.end);
      else merged.push({...range});
    }
    ranges=merged;
  }
  function mergePage(data,before=null,archive=recordedTape()){
    if(data.symbol!==symbol||data.exchange!==(mountPoints?QuantDesk.venue():rt.exchange||QuantDesk.venue())||data.interval!==interval||!QuantDesk.matches(data,archive)||!Array.isArray(data.bars))throw new Error("行情不匹配");
    let start=Infinity,end=-Infinity;
    const incoming=new Map();
    for(const raw of data.bars){
      if(!raw||!["ts","open","high","low","close","volume"].every(k=>raw[k]!=null&&raw[k]!==""&&Number.isFinite(Number(raw[k]))))throw new Error("行情数据不完整");
      const bar={ts:Number(raw.ts),open:Number(raw.open),high:Number(raw.high),low:Number(raw.low),close:Number(raw.close),volume:Number(raw.volume)};
      if(!Number.isSafeInteger(bar.ts)||bar.ts<=0||bar.low<=0||bar.volume<0||bar.high<Math.max(bar.open,bar.close)||bar.low>Math.min(bar.open,bar.close))throw new Error("K 线数据异常");
      if(before!==null&&bar.ts>=before)continue;
      incoming.set(bar.ts,bar);start=Math.min(start,bar.ts);end=Math.max(end,bar.ts);
    }
    if(!incoming.size){
      if(before===null||data.bars.length||data.has_more!==false)throw new Error("未收到有效 K 线");
      oldest=bars[0].ts;
      if(before>oldest)mergeRange(oldest,before-frames[interval]);
      return;
    }
    const i=lowerBound(start),j=lowerBound(end+1);
    for(const bar of bars.slice(i,j))if(before!==null||!incoming.has(bar.ts))incoming.set(bar.ts,bar);
    bars=bars.slice(0,i).concat([...incoming.values()].sort((a,b)=>a.ts-b.ts),bars.slice(j));bandCache.clear();feedRevision++;
    mergeRange(start,before===null?end:before-frames[interval]);
    if(before!==null&&data.has_more===false){oldest=bars[0].ts;mergeRange(oldest,before-frames[interval]);}
    // Keep a long-running live tab bounded. Trimmed candles can be paged in again.
    if(before===null&&viewEnd===null&&bars.length>12000){
      bars=bars.slice(-10000);
      const first=bars[0].ts;oldest=null;
      ranges=ranges.filter(r=>r.end>=first).map(r=>({start:Math.max(first,r.start),end:r.end}));
    }
  }
  async function readPriorCandles(contract,period,end,count,signal){
    const name=Object.keys(frames).find(k=>frames[k]===period)||"1m";
    const query=new URLSearchParams({symbol:contract,interval:name,step:String(period),
      start:String(end-count*period),end:String(end),before:String(end)});
    const venue=mountPoints?QuantDesk.venue():rt.exchange||QuantDesk.venue();
    const response=await candleRequest(query,signal,null);
    if(!response.ok)return null;
    const data=await response.json();
    if(signal.aborted||data.exchange!==venue||data.symbol!==contract||data.interval!==name||
        data.step!==period||!QuantDesk.matches(data,null)||!Array.isArray(data.bars))return null;
    return data.bars.slice(-count);
  }
  async function fillCandleGap(left,right,signal){
    if(!active||document.hidden||pinned||!plot||right<=plot.start||left>plot.end)return false;
    const archive=historicalTape(right);
    const query=new URLSearchParams({symbol,interval,before:String(right)});
    const response=await candleRequest(query,signal,archive);
    if(!response.ok)return false;
    const data=await response.json();
    if(signal.aborted||!active||document.hidden||archive!==historicalTape(right))return false;
    const rows=data.bars?.filter(b=>b.ts>=left&&b.ts<right&&b.ts%frames[interval]===0&&bars[lowerBound(b.ts)]?.ts!==b.ts);
    if(!rows?.length)return false;
    // An old response can add missing bars, never replace a newer candle.
    mergePage({...data,bars:rows,has_more:true},right,archive);
    candleCandidates.stop();
    return true;
  }
  function historyCursor(prefetch=true){
    if(!plot)return null;
    const frame=frames[interval],span=ranges.find(r=>r.end>=plot.end);
    if(!span)return null;
    const desiredStart=Math.min(plot.start,(viewEnd??plot.end)-(plot.count-1)*frame)-plot.extra*frame;
    const warmup=Math.max(options.boll?options.period-1:0, indicatorLayers?.warmup??0);
    const margin=prefetch?Math.min(90,Math.max(4,Math.ceil(plot.count/2))):0;
    if(desiredStart-(warmup+margin)*frame>=span.start||oldest!==null&&span.start<=oldest)return null;
    return Math.min(span.start,plot.end+frame);
  }
  function requestHistory(budget=0){
    pageBudget=Math.max(pageBudget,budget);
    if(!active||document.hidden||historyRequest||!pageBudget)return;
    const before=historyCursor();
    if(before!==null&&before!==failedBefore)fetchHistory(before);
  }
  async function fetchHistory(before){
    const controller=new AbortController();historyRequest=controller;pageBudget--;failedBefore=null;updateViewTools();
    const timeout=setTimeout(()=>controller.abort(),15000);
    try{
      const query=new URLSearchParams({symbol,interval,before:String(before)});
      const archive=historicalTape(before);
      const response=await candleRequest(query,controller.signal,archive);
      if(!response.ok)throw new Error("历史读取失败");
      const data=await response.json();
      if(historyRequest!==controller)return;
      if(typeof data.has_more!=="boolean")throw new Error("缺少历史分页状态");
      if(archive&&!pinned){
        if(archive!==historicalTape(before))return;
        // The local archive's start is not the public market's start.
        data.has_more=true;
      }
      mergePage(data,before,archive);
    }catch{
      if(historyRequest===controller)failedBefore=before;
    }finally{
      clearTimeout(timeout);
      if(historyRequest===controller){historyRequest=null;draw();if(failedBefore===null)requestHistory();}
    }
  }
  function paintTick(){
    if(!active||!headTick||pinned)return;
    if(!snapshot||!bars.length){
      priceEl.textContent=priceFormat.format(headTick.bar.close);
      timeEl.textContent=QuantLive.label(headMode)+" · "+timeFormat.format(headTick.as_of*1000)+" (UTC+8)";
      return;
    }
    const next=headTick.bar,tail=bars.at(-1),step=frames[interval];
    if(next.ts<tail.ts||next.ts>tail.ts+step)return;
    const rolled=next.ts>tail.ts;
    if(rolled){
      bars.push(next);
      mergeRange(next.ts,next.ts);
    }else bars[bars.length-1]=next;
    snapshot={...snapshot,as_of:headTick.as_of,forming:true,stale:headMode==="stale"};
    bandCache.delete(next.ts);feedRevision++;
    if(viewEnd===null)draw();
  }
  function listen(){
    if(disconnect||pinned||QuantDesk.archive()||!active||document.hidden)return;
    const exchange=mountPoints?QuantDesk.venue():rt.exchange||QuantDesk.venue();
    disconnect=QuantLive.watch({symbol,exchange,interval},tick=>{
      const rolled=headTick&&headTick.bar.ts<tick.bar.ts;
      const gap=bars.length&&bars.at(-1).ts+frames[interval]<tick.bar.ts;
      headTick=tick;
      if(rolled||gap&&!pendingClose){
        clearTimeout(pendingClose);
        pendingClose=setTimeout(()=>{pendingClose=null;refresh();},gap?30:3800);
      }
      paintTick();
    },mode=>{
      headMode=mode;
      if(mode==="stale"&&snapshot){snapshot.stale=true;draw();}
    });
  }
  function stopReads(){
    clearTimeout(pendingClose);pendingClose=null;retryAt=0;disconnect?.();disconnect=headTick=null;headMode="";
    stopDirections();candleCandidates.stop();candleRepair.stop();
    intrabarSeries.stop();
    indicatorLayers?.resetData();
    stopReceiptReads();
    clearTimeout(timer);pending?.abort();historyRequest?.abort();pending=null;historyRequest=null;pageBudget=0;
    cancelGesture();clearInspection();activeMarker=null;markerLayer.decision.close();
  }
  function resetFeed(){
    stopReads();ranges=[];oldest=null;failedBefore=null;viewEnd=null;visibleCount=null;
    markerDetails.clear();markerLegend.hidden=true;
    bars=[];bandCache.clear();feedRevision++;snapshot=null;plot=null;selection=null;
    priceEl.textContent="—"; infoEl.textContent=""; timeEl.textContent="K 线时间 —";
    canvas.setAttribute("aria-label",symbol+" "+interval+" K 线，正在读取行情。");
    emptyEl.textContent="正在读取 "+feedVenue+" "+(recordedTape()?"回测归档":QuantDesk.label())+"…"; emptyEl.hidden=false;updateViewTools();draw();refresh();
  }
  function setSymbol(next) {if(next&&symbol!==next){symbol=next;resetFeed();}}
  async function refresh(){
    clearTimeout(timer);
    if(!active||document.hidden||pending||!symbol)return;
    listen();
    if(Date.now()<retryAt){timer=setTimeout(refresh,retryAt-Date.now());return;}
    if(viewEnd===null&&options.directions&&!a1NoTradingHistory(directionProfile)&&canvas.clientHeight>=100&&chartToggle?.getAttribute("aria-expanded")!=="false"){
      const frame=frames[interval],last=Math.floor(candleEnd()/frame)*frame;
      const count=visibleCount??chartDefaultCount(canvas.clientWidth-72,frame,options.confirmed);
      if(!bars.length&&!directionProfile?.projection||plot&&(!directionPending||directionPending.warming))
        historicalDirections([{ts:plot?.start??last-(count-1)*frame},{ts:plot?.end??last}],frame);
    }
    const controller=new AbortController();
    pending=controller;
    const timeout=setTimeout(()=>controller.abort(),15000);
    try{
      const query=new URLSearchParams({symbol,interval});
      if(!pinned&&snapshot&&bars.length&&!QuantDesk.archive()){
        query.set("after",String(Math.max(0,bars.at(-1).ts-2*frames[interval])));
      }
      const resp=await candleRequest(query,controller.signal);
      if(!resp.ok){
        if(resp.status===429&&pending===controller)retryAt=Date.now()+15000;
        throw new Error();
      }
      const data=await resp.json();
      if(pending!==controller)return;
      if(snapshot&&data.stale&&snapshot.as_of&&(!data.as_of||data.as_of<snapshot.as_of)){
        snapshot.stale=true;draw();return;
      }
      const initial=snapshot===null;
      mergePage(data);snapshot=data;
      emptyEl.hidden=true;
      if(headTick&&headTick.bar.ts+frames[interval]>data.as_of)paintTick();
      draw();
      requestHistory(initial?Math.max(3,Math.ceil((indicatorLayers.warmup+(plot?.count??0))/180)+1):0);
    }catch(err){
      if(pending!==controller)return;
      if(snapshot){snapshot.stale=true;draw();}
      else{
        emptyEl.hidden=false;
        emptyEl.textContent=feedVenue+(retryAt>Date.now()?" 历史行情限流，稍后自动重试":" 行情暂不可用，正在重试");
        if(!headTick)timeEl.textContent="K 线时间 —";
      }
    }finally{
      clearTimeout(timeout);
      if(pending===controller){
        pending=null;
        if(active&&!document.hidden&&(!pinned||!snapshot))
          timer=setTimeout(refresh,chartRefreshDelay(Date.now(),options.directions&&viewEnd===null,
            directionInterval(directionProfile,frames[interval],options.sampleSeconds)));
      }
    }
  }
  function update(view){
    if(view.active===false){active=false;if(settings?.open)settings.close();if(canvas)stopReads();return;}
    if(!canvas&&!mount())return;
    const next=view.symbol||symbol||"ETH_USDT",venueChanged=feedVenue!==chartVenueName();
    feedVenue=chartVenueName();
    const symbols=Array.from(new Set([...(view.symbols||[]).map(s=>typeof s==="string"?s:s.symbol).filter(Boolean),next]));
    const id=symbols.join("|");
    if(catalogId!==id) {
      catalogId=id;
      symbolEl.replaceChildren(...symbols.map(s=>new Option(s+" 永续",s)));
    }
    symbolEl.value=next;symbolEl.title=next+" 永续";onSymbolChange=view.onSymbolChange;
    const wasActive=active; active=view.active!==false;
    if(replayLink){
      replayLink.hidden=!view.replayUrl;
      replayState.hidden=!view.replayUrl;
      if(view.replayUrl)replayLink.href=view.replayUrl;else replayLink.removeAttribute("href");
    }
    const paneScope=JSON.stringify([view.workspaceId??null,mountPoints?"preview":"terminal",view.profileId??null]);
    const indicatorsChanged=chartIndicators(view);
    restoreDisplay(view.workspaceId);
    const nextScope=JSON.stringify([paneScope,view.taskScope??null,next]);
    chartRule=utHullChartRule(view.profile);fills=view.fills||[];fillMarket=view.fillMarket||"";
    if(running!==!!view.running){
      running=!!view.running;
      if(!running&&chartConfirmedA1(directionProfile)){
        stopDirections();
        for(const [key,page] of directionPages){
          if(validA1Page(page,directionProfile))directionPages.set(key,{...page,cached:true,refreshing:false,loadingOlder:false});
        }
        directionRevision++;
      }
      // Drain the final receipts when a task stops, even if a pre-stop
      // snapshot is still in flight.
      stopReceiptReads();
    }
    if(fillScope!==(view.fillScope??null)){
      fillRead?.abort();fillRead=null;fillRows=[];fillSince=Infinity;fillRefresh=0;fillError=false;
      fillHistory.clear();fillIncomplete=false;
      fillScope=view.fillScope??null;
    }
    readFillPage=view.readFillPage;
    if(signalScope!==(view.signalScope??null)){
      if(replayState)replayState.textContent="";
      signalRead?.abort();signalRead=null;clearTimeout(signalTimer);signalTimer=null;
      clearDecisions();
      signalRows.clear();replayRows=[];replayError=false;signalSince=Infinity;signalNewest=-Infinity;signalCursor=null;
      signalRefresh=0;signalContinueAt=0;signalError=false;
      signalScope=view.signalScope??null;
    }
    readSignalPage=view.readSignalPage;
    liveReading=running&&signalScope&&options.taskConfirmed?view.liveReading:null;
    const gap=liveReading?.gap;
    if(gap&&Number.isSafeInteger(gap.ts)&&gap.ts%10===0&&!liveGaps.has(Math.floor(gap.ts/900))){
      liveGaps.set(Math.floor(gap.ts/900),gap);
      if(liveGaps.size>512)liveGaps.delete(liveGaps.keys().next().value);
    }
    const pulse=liveReading?.pulse;
    if(pulse&&Number.isSafeInteger(pulse.ts)&&pulse.ts>0&&pulse.ts%10===0&&pulse.ts<=liveReading.ts&&
       [1,-1].includes(pulse.side)&&Math.abs(Date.now()/1000-liveReading.ts)<=25&&!livePulses.has(pulse.ts)){
      livePulses.set(pulse.ts,pulse);
      if(livePulses.size>512)livePulses.delete(livePulses.keys().next().value);
    }
    const key=JSON.stringify([chartRule,fills,fillMarket,fillScope,signalScope,running,liveReading]),markersChanged=markerKey!==key;
    markerKey=key;
    if(markersChanged)awaitingBar=null;
    const minutes=view.profile?.rules?.minutes??chartRule?.minutes;
    const horizonChanged=reportEnd!==(view.reportEnd??null)||nextScope!==chartScope;
    reportEnd=view.reportEnd??null;
    if(horizonChanged){pinned=!!reportEnd;syncDisplay();}
    const defaultFrame=nextScope!==chartScope&&minutes?Object.keys(frames).find(k=>frames[k]===minutes*60):null;
    chartScope=nextScope;
    const nextFrame=view.interval||defaultFrame,frameChanged=Object.hasOwn(frames,nextFrame)&&interval!==nextFrame;
    if(frameChanged||horizonChanged)selectFrame(frameChanged?nextFrame:interval);
    if(next!==symbol)setSymbol(next);
    else if(frameChanged||venueChanged||horizonChanged)resetFeed();
    else if(!wasActive){draw();refresh();requestHistory(3);}
    else if(indicatorsChanged){draw();requestHistory(3);}
    else if(markersChanged)draw();
    else if(signalScope&&plot&&canvas.clientHeight>=100&&Date.now()>=signalRefresh)void readSignals(plot.start);
  }
  function taskReceiptNotice(groups,triggers,markers,live){
    if(!options.receipts)return "任务标记已隐藏";
    const details=[];
    if(live)details.push(["任务",Number.isFinite(live.ts)?chartTriggerTime(live.ts,"quote").slice(-8):null,live.label].filter(Boolean).join(" "));
    if(viewEnd!==null&&running)details.push("回看中 · 点「回到最新」跟随");
    if(fillError||signalError)return details.join(" · ");
    if(viewEnd===null){
      // Do not attach a fresh receipt to the earlier candle while the new
      // candle is still in transit. Request that candle once for this bucket.
      const tail=bars.at(-1)?.ts;
      let next=tail;
      for(const ts of groups.keys())if(ts>next)next=ts;
      for(const [ts,events] of triggers)if(ts>next&&events.some(e=>!e.replay))next=ts;
      if(next>tail){
        if(!pending&&next!==awaitingBar){
          awaitingBar=next;
          void refresh();
        }
        return [...details,"已收到任务记录，等待新 K 线"].join(" · ");
      }
    }
    const fills=markers.flatMap(m=>m.tags.filter(t=>t.fill));
    if(options.taskConfirmed&&(live||fills.length)&&fillSince!==Infinity&&!fillIncomplete){
      const entries=fills.filter(t=>t.entry);
      const adds=entries.filter(t=>t.adding).length;
      details.push("成交 · 首仓 "+(entries.length-adds)+" · 加仓 "+adds+" · 平减 "+(fills.length-entries.length));
    }
    if(fills.length)return details.join("　");
    if(fillIncomplete)return details.join("　");
    if(fillSince===Infinity||signalScope&&signalSince===Infinity)return [...details,"正在读取任务记录…"].join("　");
    const triggered=markers.some(m=>m.tags.some(t=>!t.historic&&!t.replay&&!t.observation&&!t.pulse&&!t.intrabar&&!t.preview));
    if(live)return [...details,triggered?"已确认 · 核对成交中":null].filter(Boolean).join("　");
    if(options.taskConfirmed&&signalScope)
      return triggered?"任务已确认，待核对成交明细":running?"等待任务采样 · 本区间成交 0":"任务已停止 · 本区间成交 0";
    return !triggered&&signalScope?"本区间暂无任务触发或成交":"本区间暂无任务成交";
  }
  function candlePreview(rows,frame){
    const p=directionProfile;
    if(!active||document.hidden||pinned||!rows.length||!options.directions||!options.candidates||
       !p||a1NoTradingHistory(p)||!sourceView?.readDirections||QuantDesk.archive())return null;
    const contract=chartSignalContract(p),minutes=p.rules?.minutes??p.decision_rules?.minutes;
    if(contract&&contract!==symbol||minutes&&minutes*60%frame!==0)return null;
    const first=lowerBound(rows[0].ts),last=first+rows.length;
    const pages=Array.from(directionPages.values());
    const time=Math.floor(snapshot?.as_of||Date.now()/1000);
    const end=rows.at(-1).ts+frame;
    const forming=last===bars.length&&end>time&&snapshot?.forming&&!snapshot.stale&&Date.now()/1000-time<20;
    if(!forming&&chartCoverage(pages).some(([a,b])=>a<=rows[0].ts&&b>=end))return null;
    const visual=candleCandidates.read(directionKey,p,symbol,frame,bars,first,last,time,forming);
    return chartCandidateGroups(visual,pages,frame);
  }
  function collectMarkers(rows,frame){
    markerDetails=new Map();
    const receipts=mountPoints||options.receipts;
    const showReplay=!mountPoints&&!options.taskConfirmed&&!options.taskA1&&options.gapReplay;
    const indicatorHistory=options.historyHidden||options.confirmed?options.intrabar:options.directions;

    if(receipts&&fillScope&&rows.length)void readChartFills(rows[0].ts);
    const groups=chartFillGroups(receipts?(fillScope?fillRows:fills):[],symbol,frame);
    let live=options.taskConfirmed&&receipts&&running?liveReading:null;
    if(live?.ts&&(Date.now()/1000-live.ts>25||live.ts>Date.now()/1000+5))live={label:"等待最新有效采样"};
    const candidate=live?.marker?.stage==="candidate"?live.marker.pulse:null;
    const current=live?.marker&&viewEnd===null?chartSignalWindow(candidate||live.ts,"quote",frame):null;
    // A fill can reach the ledger before the next heartbeat. Do not keep a
    // stale pending badge beside an execution of the same order.
    const observedFill=current!=null&&fillRows.some(f=>f.symbol===symbol&&f.kind==="entry"&&
      f.side===(live.marker.side===1?"long":"short")&&
      (live.marker.orderId!=null&&String(f.order_id)===String(live.marker.orderId)||
       f.ts>=live.ts&&chartIsAdd(f)===!!live.marker.adding));
    if(observedFill)live={...live,label:live.marker.adding?"加仓已成交":"首仓已成交",marker:null};
    const previewRule=mountPoints?chartRule:null,signalFrame=previewRule?.minutes*60===frame;
    const recordedSignals=Boolean((receipts||showReplay)&&signalScope&&readSignalPage);
    if(recordedSignals&&rows.length)void readSignals(rows[0].ts);
    // Deduplicate replay against task records even when their markers are hidden.
    let taskSignals=recordedSignals?signalRows.values():[];
    const confirmedOrders=new Map();
    if(options.taskConfirmed&&recordedSignals){
      const adds=new Set(fillRows.filter(f=>chartIsAdd(f)&&f.order_id!=null).map(f=>String(f.order_id)));
      taskSignals=Array.from(taskSignals,r=>adds.has(r.orderId)?{...r,adding:true}:r);
      // Confirmation and exchange fill can straddle a candle boundary.
      for(const r of taskSignals)if(r.confirmed&&r.orderId)confirmedOrders.set(String(r.orderId),r);
    }
    const triggers=chartTriggerGroups(taskSignals,frame,recordedSignals&&showReplay?replayRows:[]);
    const decisions=options.taskConfirmed&&receipts&&recordedSignals?
      (decisionIndex??=chartDecisionIndex(taskTimeline,taskAttempts.values())):null;
    if(decisions){
      decisions.error=signalError;decisions.loading=signalSince===Infinity;
      if(!taskTimeline)decisions.gaps=liveGaps;
    }
    const taskPulses=options.taskConfirmed&&receipts?new Map([...livePulses,...(decisions?.pulses||[])]):null;
    const past=indicatorHistory?historicalDirections(rows,frame,taskPulses):null;
    const candidates=candlePreview(rows,frame);
    const sampled=taskPulses?chartTriggerGroups(taskPulses.values(),frame):null;
    const additions=decisions?chartTriggerGroups(decisions.adds.values(),frame):null;
    const observedWindows=sampled&&options.intrabar&&!overlayId?
      new Set(Array.from(taskPulses.keys(),t=>chartSignalWindow(t,"quote",900))):null;
    const observed=chartSignalLookup(past?.size?Array.from(triggers.values()).flat().filter(r=>receipts||r.replay):[]);
    const markers=[];
    for(const [index,b] of rows.entries()){
      const side=signalFrame&&options.directions&&options.candidates&&!directionProfile?.projection&&!past?.has(b.ts)?utHullChartSide(previewRule,indicatorLayers.valueAt(previewRule.ut,b.ts),
        indicatorLayers.valueAt(previewRule.hull,b.ts)):null;
      const records=triggers.get(b.ts)||[];
      const tags=chartSignalTags(receipts?records:records.filter(row=>row.replay),side,b,frame,b.ts===bars.at(-1)?.ts?snapshot:null);
      const currentCandidate=live?.marker?.stage==="candidate"&&live.pulse?.ts;
      for(const pulse of sampled?.get(b.ts)||[]){
        if(pulse.ts!==currentCandidate||current===null)tags.push(taskPulseTag(pulse,b.ts));
      }
      for(const add of additions?.get(b.ts)||[]){
        if(records.some(r=>r.adding&&r.ts===add.ts&&r.side===add.side)||
          live?.marker?.adding&&live.ts===add.ts&&live.marker.side===add.side)continue;
        const rows=[["任务加"+(add.side===1?"多":"空"),chartTriggerTime(add.ts,"quote")],
          ["信号时间",chartTriggerTime(add.pulse,"quote")]];
        if(add.price>0)rows.push(["触发价",chartMarkerPrice.format(add.price)]);
        tags.push({buy:add.side===1,adding:true,observedPulse:true,observation:true,at:add.ts,origin:add.pulse,
          barTs:b.ts,price:add.price,priceLabel:"任务加仓触发价",rows,note:"任务追加记录",
          detail:rows.map(pair=>pair.join(" ")).join("\n")});
      }
      if(live?.marker&&b.ts===current&&!records.some(r=>r.side===live.marker.side&&r.confirmed&&r.ts>=live.ts))
        tags.push(chartObservation(live,b.ts,taskPulses?.get(candidate)));
      for(const f of groups.get(b.ts)||[]){
        const label=chartFillLabel(f),buy=(f.side==="long")===(f.kind==="entry");
        const src={gate_fill:f.fill_count>1?chartVenueName()+" "+f.fill_count+" 笔成交汇总":chartVenueName()+" 逐笔",order_average:"订单均价",paper:"模拟成交"}[f.source]+
          (f.time_source==="ledger"?" · 任务记账时间":"");
        const unit=chartQuantityUnit(symbol);
        const clock=chartMarkerTime.format(f.ts*1000),price=chartMarkerPrice.format(f.price),qty=chartQuantity.format(f.qty)+" "+unit;
        const environment=({report:"回测成交",paper:"本地模拟",demo:"交易所模拟盘",testnet:"测试网",live:"实盘"})[f.source||fillMarket]||"交易所回执";
        const [code,exit]=f.kind==="exit"?chartExit(f.reason):[null,null];
        const receipt=[[environment+label,clock],[f.fill_count>1?"成交均价":"成交价",price],["数量",qty]];
        if(exit)receipt.push(["退出原因",exit]);
        const order=f.kind==="entry"&&f.order_id!=null?confirmedOrders.get(String(f.order_id)):null;
        const origin=order?.side===(buy?1:-1)&&!!order.adding===chartIsAdd(f)?order.origin:null;
        tags.push({buy,fill:true,entry:f.kind==="entry",origin,adding:chartIsAdd(f),code,at:f.ts,barTs:b.ts,price:f.price,priceLabel:environment+"成交价",rows:receipt,note:src,
          detail:environment+" "+clock+" "+label+" "+price+" USDT × "+qty+" · "+src+(exit?" · "+exit:"")});
      }
      // A confirmed simulation is a separate observation even if its clock
      // matches the live task exactly. Other samples can trail the first quote.
      for(const tag of past?.get(b.ts)||[]){
        if(tag.intrabar&&observedWindows?.has(tag.bucket))continue;
        if(tag.pulse&&!overlayId){
          const seen=tags.find(s=>(s.observedPulse||s.observation&&!s.adding)&&s.origin===tag.at&&s.buy===tag.buy);
          if(seen){
            seen.checks=tag.checks;seen.admitted=tag.admitted;seen.replayAdd=tag.replayAdd;
            continue;
          }
        }
        if(tag.projected||tag.confirmed||tag.pulse||!observed({ts:tag.at,timing:"close",side:tag.buy?1:-1,profileId:tag.profileId,version:tag.version},tag.span))
          tags.push(tag);
      }
      if(!tags.length&&candidates?.has(b.ts))tags.push(candidates.get(b.ts));
      if(!tags.length)continue;
      for(let i=0;i<tags.length;i++){
        const t=tags[i],linked=decisions&&!(t.historic&&overlayId);
        if((t.taskRecord||t.fill)&&t.origin&&!t.adding){
          const source=taskPulses?.get(t.origin);
          if(source?.side===(t.buy?1:-1)){
            appendA1Correction(t.rows,t.buy,source.raw_side);
            if(t.origin!==t.at)t.rows.push(["信号时间",chartTriggerTime(t.origin,"quote")]);
            if(source.price>0)t.rows.push(["采样价",chartMarkerPrice.format(source.price)]);
          }
        }
        const execution=chartDecisionRows(t,linked?decisions:null);
        tags[i]={...t,execution,detail:t.fill?t.detail:t.detail+"\n"+execution.map(pair=>pair.join(" ")).join("\n")};
      }
      markerDetails.set(b.ts,tags);
      markers.push(...chartCandleMarkers(b.ts,index,tags));
    }
    const taskLabel=fillScope?taskReceiptNotice(groups,triggers,markers,live):null;
    const replayLabel=past?.notice||(past?.sampling?past.sampling+"采样":null);
    const recordedLabel=decisions&&rows.length?chartRecordedDirectionSummary(decisions.pulses,decisions,rows[0].ts,rows.at(-1).ts+frame):"";
    const head=[taskLabel,recordedLabel,
      recordedSignals&&signalError?"触发记录读取失败，稍后重试":null,
      showReplay&&recordedSignals&&replayError?"回放读取失败":null,
      receipts&&(fillError?"成交流水暂不可用":fillScope&&fillIncomplete||rows[0]?.ts<fillSince&&fillSince!==Infinity?"更早成交未全部加载":null)
    ].filter(Boolean).join("　");
    const tail=[replayLabel,candidates&&candleCandidates.notice,markers.some(m=>m.preview)?"虚线 · K 线候选":null,
      markers.some(m=>m.tags.some(t=>t.estimated))?"金点 · "+(past?.estimateLabel||"历史估算"):null,
      signalFrame?"△/▽ 指标预览":markers.some(m=>!m.adding&&(!m.fill||m.signal))?"△ 多 · ▽ 空":null,
      markers.some(m=>m.adding&&(!m.fill||m.signal))?"△+/▽+ 加仓":null,
      previewRule&&!signalFrame?"指标预览见 "+previewRule.minutes+" 分钟图":null,
      markers.some(marker=>marker.fill)?(["paper","testnet","demo","report"].includes(fillMarket)?"B 买入 · S 卖出（模拟成交）":"B 买入 · S 卖出"):null,
      markers.some(m=>m.fill&&m.adding)?"B+/S+ 加仓成交":null].filter(Boolean).join("　");
    const caption=[head,tail].filter(Boolean).join(live&&replayLabel?"\n":"　");
    const jump=past?.latest>0&&past.latest<rows[0]?.ts?Math.floor(past.latest):0;
    if(markerLegend.dataset.caption!==caption||markerLegend.dataset.jump!==String(jump)){
      markerLegend.dataset.caption=caption;markerLegend.dataset.jump=String(jump);
      markerLegend.textContent=caption;
      markerLegend.title=caption.split("　").join("\n");
      if(jump){
        const button=node("button","tc-direction-jump","定位最近信号");
        button.type="button";button.title=chartHistoryTime.format(jump*1000);
        button.onclick=()=>jumpToSignal(jump);
        markerLegend.prepend(button);
      }
    }
    markerLegend.dataset.live=live?"true":"false";
    markerLegend.dataset.archive=past?.counts?"true":"false";
    markerLegend.hidden=!caption;
    return markers;
  }
  function drawMarkers(markers,rows,x,y,top,bottom){
    const layout=layoutChartMarkers(markers,rows,x,y,plot,top,bottom);
    markerLayer.classList.toggle("is-tight",plot.markerHeight===14);
    ctx.save();
    if(plot.obstacles)for(const marker of layout){
      plot.obstacles.push({left:marker.x-marker.half,right:marker.x+marker.half,
        top:marker.y-plot.markerHeight/2,bottom:marker.y+plot.markerHeight/2});
    }
    const key=JSON.stringify(layout);
    if(key!==drawnMarkers){
      drawnMarkers=key;
      const nodes=layout.map(marker=>{
        const tag=node("button","tc-trade-marker",marker.text);tag.type="button";
        tag.dataset.side=marker.buy?"buy":"sell";
        if(marker.tags.some(t=>t.estimated))tag.dataset.estimate="true";
        tag.dataset.kind=marker.fill?"fill":marker.observation||marker.observedPulse?"observation":marker.pulse?"pulse":
          marker.replay?"replay":marker.historic?"historical":marker.preview?"preview":"signal";
        if(marker.adding)tag.dataset.adding="true";
        if(["TP","SL"].includes(marker.text))tag.dataset.exit=marker.text;
        if(marker.signal)tag.dataset.signal=marker.signal;
        tag.style.width=marker.half*2+"px";
        if(marker.grouped)tag.dataset.grouped=marker.grouped>9?"9+":String(marker.grouped);
        tag.style.left=marker.x+"px";tag.style.top=marker.y+"px";
        tag.setAttribute("aria-label",marker.tags.map(item=>item.detail).join("；"));
        if(markerLayer.decision)tag.setAttribute("aria-controls",markerLayer.decision.id);
        tag.setAttribute("aria-expanded","false");
        tag.setAttribute("aria-haspopup","dialog");
        tag.onpointerenter=e=>{if(e.pointerType==="mouse")markerLayer.decision.show(marker,tag,"hover");};
        tag.onpointerleave=e=>{
          if(e.pointerType!=="mouse")return;
          markerLayer.decision.leave(tag);
          if(document.activeElement!==tag)leaveTradeMarker();
        };
        tag.onfocus=()=>{if(!markerLayer.decision.open)selectTradeMarker(marker);};
        tag.onclick=e=>markerLayer.decision.show(marker,tag,e?.detail===0?"keyboard":"press");
        tag.onblur=leaveTradeMarker;
        return tag;
      });
      markerLayer.replaceChildren(...nodes);
    }
    markerLayer.decision?.sync(layout);
    const focused=layout.find(m=>markerIdentity(m)===activeMarker);
    if(!focused)activeMarker=null;
    // Use the same record as the compact window, even when the marker groups
    // several events. A missing trigger price must not borrow another fill.
    const tag=focused?.tags[0];
    if(Number.isFinite(tag?.price)&&tag.price>0){
      const atY=y(tag.price),amount=chartMarkerPrice.format(tag.price);
      const width=Math.max(ctx.measureText(amount).width+12,ctx.canvas.clientWidth-plot.right);
      const left=ctx.canvas.clientWidth-width;
      ctx.globalAlpha=1;ctx.strokeStyle=ctx.fillStyle="#b7d8ff";
      ctx.setLineDash([4,3]);ctx.beginPath();ctx.moveTo(plot.left,atY);
      ctx.lineTo(left,atY);ctx.stroke();ctx.setLineDash([]);
      ctx.fillRect(left,atY-9,width,18);
      ctx.fillStyle="#102337";ctx.fillText(amount,left+6,atY);
      priceEl.textContent=amount;
      timeEl.textContent=tag.priceLabel+" · "+tag.rows[0][1]+" (UTC+8)";
    }
    ctx.restore();
    return tag;
  }
  function clearLayer(context,width,height,ratio){
    const surface=context.canvas;
    const bw=Math.round(width*ratio),bh=Math.round(height*ratio);
    if(surface.width!==bw)surface.width=bw;
    if(surface.height!==bh)surface.height=bh;
    context.setTransform(ratio,0,0,ratio,0,0);
    context.clearRect(0,0,width,height);
  }
  function showQuote(b,band,markers=[]){
    const date=b.ts*1000;
    priceEl.textContent=priceFormat.format(b.close);
    infoEl.textContent=options.boll&&options.bandReadings&&band?"BOLL ("+options.period+", "+options.deviations+")　中 "+priceFormat.format(band[1])+"　上 "+priceFormat.format(band[0])+"　下 "+priceFormat.format(band[2]):"";
    const newest=b.ts===bars.at(-1).ts;
    const phase=newest&&snapshot?.stale?"上次快照":newest&&snapshot?.forming?QuantLive.label(headMode)+" · 形成中":"已收盘";
    const sides=markers.map(marker=>marker.text).sort().join("/");
    timeEl.textContent=(pinned?"任务 K 线 ":viewEnd===null?"K 线时间 ":"历史 K 线 ")+(viewEnd===null?dateFormat:fullDate).format(date)+" "+timeFormat.format(date)+
      " (UTC+8) · "+phase+(sides?" · "+sides:"");
    canvas.setAttribute("aria-label",symbol+" "+interval+" 价格与成交量，"+timeEl.textContent+
      "，成交量 "+volumeQuantity.format(b.volume)+" "+chartQuantityUnit(symbol)+"。方向键逐根查看，PageUp 和 PageDown 翻页，加减键缩放，End 回到最新。");
  }
  function drawTimeCursor(bar,x,y,markers,trigger){
    const sides=markers.map(marker=>marker.text).sort().join("/");
    const date=bar.ts*1000,text=trigger?.rows[0][1]??(dateFormat.format(date)+" "+timeFormat.format(date)+(sides?"  "+sides:""));
    guide.hidden=stamp.hidden=false;
    guide.style.transform="translateX("+Math.round(x)+"px)";
    stamp.textContent=text;
    stamp.style.transform="translate3d("+Math.round(x)+"px,"+Math.round(y-8)+"px,0)";
    // Translate relative to the time label itself at either edge.
    const at=(x-plot.left)/(plot.right-plot.left);
    stamp.style.translate=at<.15?"0":at>.85?"-100%":"-50%";
  }
  function draw(){
    inspectView=null;
    if(!ctx||!active)return;
    if(chartToggle?.getAttribute("aria-expanded")==="false"){
      clearInspection();activeMarker=null;markerLayer.decision.close();
      chartToggle.dataset.frame=interval;
      const latest=bars.at(-1);
      priceEl.textContent=latest?chartMarkerPrice.format(latest.close)+(snapshot?.stale?" · 旧":""):"—";
      return;
    }
    const priceBox=canvas.getBoundingClientRect();
    const w=priceBox.width,h=priceBox.height;
    const ratio=Math.min(window.devicePixelRatio||1,3);
    clearLayer(ctx,w,h,ratio);
    if(w<100||h<100||!bars.length){clearChartMarkers();return;}
    // Draw older candles under the glass, outside the interactive time range.
    const inset=mountPoints?0:Math.max(0,head.getBoundingClientRect().left-priceBox.left);
    const tail=bars.at(-1),frame=frames[interval],left=8+inset;
    const count=visibleCount??chartDefaultCount(w-left-64,frame,options.confirmed);
    const earliest=bars[0].ts+(count-1)*frame;
    // Only the final slice of history honors a hard left boundary. While a page
    // is loading keep the requested time anchor instead of shifting on prepend.
    const end=viewEnd===null?tail.ts:Math.min(tail.ts,oldest!==null?Math.max(earliest,viewEnd):viewEnd);
    const start=end-(count-1)*frame,stop=lowerBound(end+1);
    const last=bars[stop-1]?.ts>=start?bars[stop-1]:null;
    const right=w-Math.max(64,priceFormat.format((last||tail).close).length*7+12),step=(right-left)/count;
    if(step<=0){clearChartMarkers();return;}
    const extra=Math.ceil(inset/step),first=lowerBound(start-extra*frame);
    const visible=bars.slice(first,stop);
    plot={left,right,start,end,count,step,extra,top:plot?.top??0,bottom:h-26};
    if(active&&!pinned&&!historyRequest&&!QuantDesk.archive())candleRepair.scan(bars,first,stop,frame);
    updateViewTools();
    if(!last){
      if(options.directions&&!a1NoTradingHistory(directionProfile))historicalDirections([{ts:start},{ts:end}],frame);
      clearChartMarkers();
      indicatorLayers.resetData();
      emptyEl.hidden=false;emptyEl.textContent="此时间段暂无 K 线";
      priceEl.textContent="—";infoEl.textContent="";
      timeEl.textContent="历史 K 线 "+fullDate.format(end*1000)+" "+timeFormat.format(end*1000)+" (UTC+8)";
      canvas.setAttribute("aria-label",symbol+" "+interval+" "+timeEl.textContent+"，此时间段暂无 K 线。");
      return;
    }
    emptyEl.hidden=true;
    const bands=options.boll?bandsFor(first,stop):[];
    if(inspectionPoint&&!inspectionPoint.pinned)selection=barAtPoint(inspectionPoint);
    const chosen=selection===null?-1:lowerBound(selection)-first;
    // A redraw can precede the first queued hover frame. Only cancel
    // inspection when a previously selected candle or point became invalid.
    if((selection!==null||inspectionPoint!==null)&&
       (chosen<0||chosen>=visible.length||visible[chosen].ts!==selection||selection<start))clearInspection();
    const selected=selection===null?visible.length-1:chosen;
    const markerRows=extra?visible.slice(lowerBound(start)-first):visible;
    indicatorLayers.request(bars,first,stop,interval,feedRevision,symbol,mountPoints?QuantDesk.venue():rt.exchange||QuantDesk.venue(),directionProfile);
    const markers=collectMarkers(markerRows,frame);
    scheduleReceipts();
    const selectionMarkers=markers.filter(marker=>marker.ts===visible[selected].ts&&marker.fill);
    showQuote(visible[selected],bands[selected],selectionMarkers);
    const headHeight=Math.ceil(head.getBoundingClientRect().height);
    const tight=h-headHeight<150;
    const markerTop=plot.top=headHeight+(tight?3:6);
    const axisY=h-(tight?10:12),markerBottom=axisY-(tight?9:12);
    const room=markerBottom-markerTop;
    if(room<=6){clearChartMarkers();return;}
    plot.markerHeight=tight?14:18;
    const hasSell=markers.some(marker=>!marker.buy),hasBuy=markers.some(marker=>marker.buy);
    const sides=Number(hasSell)+Number(hasBuy);
    // Leave a price range even when the toolbar wraps above several subcharts.
    const margin=Math.min(plot.markerHeight+5,Math.max(0,(room-16)/Math.max(1,sides)));
    const top=markerTop+(hasSell?margin:3);
    const priceBottom=markerBottom-(hasBuy?margin:2);
    const prices=visible.flatMap(b=>[b.low,b.high]);
    for(const marker of markers)for(const tag of markerPriceTags(marker))prices.push(tag.price);
    for(const band of bands)if(band)prices.push(band[0],band[2]);
    indicatorLayers.extendPrices(prices,visible);
    const lo=Math.min(...prices),hi=Math.max(...prices),pad=Math.max((hi-lo)*.09,hi*.00015);
    const high=hi+pad,low=lo-pad;
    const x=ts=>left+((ts-start)/frame+.5)*step;
    const y=price=>top+(high-price)/(high-low)*(priceBottom-top);
    const line=(x1,y1,x2,y2,color,width=1)=>{
      ctx.beginPath(); ctx.strokeStyle=color;ctx.lineWidth=width;ctx.moveTo(x1,y1);ctx.lineTo(x2,y2);ctx.stroke();
    };
    ctx.font='11px Consolas, monospace';ctx.textBaseline="middle";ctx.textAlign="left";
    const intervals=Math.max(1,Math.min(5,Math.floor((priceBottom-top)/23)));
    for(let i=0;i<=intervals;i++){
      const row=top+i*(priceBottom-top)/intervals;
      if(options.grid)line(8,row,right,row,"#212821");
      if(Math.abs(row-y(last.close))>15){
        ctx.fillStyle="#a0a69f";ctx.fillText(priceFormat.format(high-i*(high-low)/intervals),right+6,row);
      }
    }
    const showDate=interval==="1h"||count*frame>=86400;
    const ticks=Math.min(count,w<600?4:7,Math.max(2,Math.floor((right-left)/(showDate?82:52))));
    plot.guides=[];
    for(let i=0;i<ticks;i++){
      const ts=(start+Math.round(i*(count-1)/Math.max(1,ticks-1))*frame)*1000,pos=x(ts/1000);
      plot.guides.push(pos);
      if(options.grid)line(pos,top,pos,priceBottom,"#1d241e");
      ctx.fillStyle="#a0a69f";ctx.textAlign=i===0?"left":i===ticks-1?"right":"center";
      const text=showDate?dateFormat.format(ts)+" "+timeFormat.format(ts):timeFormat.format(ts);
      ctx.fillText(text,pos,axisY);
    }
    ctx.textAlign="left";
    if(options.boll){
      ctx.fillStyle="rgba(122,161,188,.065)";
      for(let i=1;i<visible.length;i++){
        const a=bands[i-1],b=bands[i];
        if(!a||!b||visible[i].ts-visible[i-1].ts!==frame)continue;
        const lx=x(visible[i-1].ts),rx=x(visible[i].ts);
        ctx.beginPath();ctx.moveTo(lx,y(a[0]));ctx.lineTo(rx,y(b[0]));
        ctx.lineTo(rx,y(b[2]));ctx.lineTo(lx,y(a[2]));ctx.fill();
      }
      ctx.setLineDash([]);
      ["#7496ae","#c4a66e","#7496ae"].forEach((color,j)=>{
        ctx.beginPath();ctx.strokeStyle=color;ctx.lineWidth=1;
        let previous=null;
        for(let i=0;i<visible.length;i++){
          if(!bands[i]){previous=null;continue;}
          const ts=visible[i].ts;
          if(previous===null||ts-previous!==frame)ctx.moveTo(x(ts),y(bands[i][j]));
          else ctx.lineTo(x(ts),y(bands[i][j]));
          previous=ts;
        }
        ctx.stroke();
      });
    }
    // Keep the OHLC bars legible where several price overlays cross.
    ctx.save();ctx.beginPath();ctx.rect(left,top,right-left,priceBottom-top);ctx.clip();
    indicatorLayers.draw(ctx,visible,x,y,frame,plot,ratio,options.grid);
    ctx.restore();
    const lastY=y(last.close);ctx.setLineDash([3,3]);line(8,lastY,right,lastY,"#7c8c58");ctx.setLineDash([]);
    const body=Math.max(1,step*.66);
    plot.obstacles=[];
    visible.forEach(b=>{
      const pos=x(b.ts),up=b.close>=b.open,color=up?"#a5d981":"#eb8580";
      const highY=y(b.high),lowY=y(b.low);
      if(plot.obstacles)plot.obstacles.push({left:pos-body/2,right:pos+body/2,top:highY-1,bottom:lowY+1});
      line(pos,highY,pos,lowY,color);ctx.fillStyle=color;
      ctx.fillRect(pos-body/2,Math.min(y(b.open),y(b.close)),body,Math.max(1,Math.abs(y(b.close)-y(b.open))));
    });
    ctx.fillStyle="#c4f75a";ctx.fillRect(right,lastY-9,w-right,18);
    ctx.fillStyle="#10140d";ctx.fillText(priceFormat.format(last.close),right+5,lastY);
    const trigger=drawMarkers(markers,markerRows,x,y,markerTop,markerBottom);
    guide.style.top=top+"px";guide.style.height=(priceBottom-top)+"px";
    // Keep the projected geometry until the data, zoom or viewport changes.
    inspectView=(initial=false)=>{
      let i=selection===null?visible.length-1:lowerBound(selection)-first;
      if(selection!==null&&visible[i]?.ts!==selection){clearInspection();i=visible.length-1;}
      const bar=visible[i],selectedX=selection===null?null:x(bar.ts);
      const fills=initial?selectionMarkers:markers.filter(m=>m.ts===bar.ts&&m.fill);
      if(!initial)showQuote(bar,bands[i],fills);
      indicatorLayers.reading(bar,selectedX);
      if(selectedX===null){guide.hidden=stamp.hidden=true;return;}
      drawTimeCursor(bar,selectedX,axisY,fills,activeMarker?trigger:null);
      if(activeMarker)tip.hidden=true;
      else showTip(bar,selectedX,y(bar.close));
    };
    inspectView(true);
  }
  return {update};
}
window.GateTerminalChart=createGateCandleChart();
