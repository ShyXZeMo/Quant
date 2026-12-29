"use strict";

function chartDirectionReader(exchange,symbol){
  return (profile,start,end,controller,sample_seconds,visible)=>
    api("/api/terminal/signals",{exchange,symbol,profile,start,end,sample_seconds,visible,...(profile.projection?{}:QuantDesk.groupParams())},controller);
}

// A missing interval is different from an interval with zero admissions.
// Keep the confirmed clock separate from the visual OHLCV estimate.
function chartCoverage(pages){
  const intervals=[];
  for(const p of pages){
    if(!p.projection){if(!p.missing)intervals.push([p.start,p.end]);}
    else intervals.push(...p.coverage,...(p.chart?.coverage||[]));
  }
  const merged=[];
  for(const [start,end] of intervals.sort((a,b)=>a[0]-b[0])){
    const last=merged.at(-1);
    if(!Number.isSafeInteger(start)||!Number.isSafeInteger(end)||end<=start)continue;
    if(last&&start<=last[1])last[1]=Math.max(last[1],end);
    else merged.push([start,end]);
  }
  return merged;
}

// The model may be configured for 10s but part of the visible history
// may only have minute candles. Describe the evidence, not the preference.
function projectionSamples(page,from,until,samples){
  const visible=span=>span.end>from&&span.start<until;
  for(const span of page.chart?.estimated||[])if(visible(span))samples.add(span.seconds);
  const repaired=(page.replayed||[]).filter(visible);
  for(const span of repaired)samples.add(span.seconds);
  let i=0;
  for(const [start,end] of page.coverage){
    let left=Math.max(start,from);
    const right=Math.min(end,until);
    if(right<=left)continue;
    while(i<repaired.length&&repaired[i].end<=left)i++;
    while(i<repaired.length&&left<right&&repaired[i].start<=left){
      left=repaired[i].end;
      if(left<=right)i++;
    }
    if(left<right){samples.add(page.sample_seconds);break;}
  }
}

function chartBarValues({ts,open,high,low,close,volume}){
  return {ts,open,high,low,close,volume};
}

function createCandleCandidates(redraw,readPrior){
  let scope,request,timer,observed="",changedAfter=0,rows=[],latest;
  let prefix=null,tryPrior=0,notice="";
  function stop(){
    clearTimeout(timer);timer=undefined;latest=null;
    request?.abort();request=null;
    prefix=null;tryPrior=0;notice="";rows=[];observed="";scope=null;changedAfter=0;
  }
  // Use closed strategy candles for the invisible warm-up. Cache the
  // boundary as the live viewport moves instead of downloading it per tick.
  async function prepare(view,token){
    const {profile,symbol,frame,bars,first,lo}=view;
    const rules=profile.rules??profile.decision_rules;
    const period=Number(rules?.minutes)*60;
    const count=Math.min(2048,Math.max(rules?.warmup||0,rules?.clean_warmup||0));
    const plain={begin:lo,warmup:[]};
    if(!Number.isSafeInteger(period)||period<frame||period%frame||!Number.isInteger(count)||count<=0||
       bars[first].ts-bars[lo].ts>=(count+1)*period)return plain;
    let begin=lo;
    if(prefix){
      while(begin<=first&&bars[begin].ts<prefix.end)begin++;
      if(begin<=first&&bars[begin].ts===prefix.end)return {begin,warmup:prefix.rows};
    }
    if(Date.now()<tryPrior)return plain;
    begin=lo;
    while(begin<=first&&bars[begin].ts%period)begin++;
    if(begin>first||bars[begin].ts<count*period)return plain;
    const end=bars[begin].ts;
    try{
      const data=await readPrior(symbol,period,end,count,token.signal);
      if(request!==token)return plain;
      if(data?.length!==count||data.some((b,i)=>b.ts!==end-(count-i)*period))throw Error("预热缺口");
      prefix={end,rows:data.map(chartBarValues)};
      return {begin,warmup:prefix.rows};
    }catch{
      if(request===token)tryPrior=Date.now()+30000;
      return plain;
    }
  }
  async function update(){
    timer=undefined;
    if(request||!latest||document.hidden)return;
    const view=latest;
    const {profile,symbol,frame,bars,lo,hi,asOf,stamp}=view;
    const snapshot=bars.slice(lo,hi).map(chartBarValues);
    if(observed===stamp)return;
    const token=request=new AbortController();
    const timeout=setTimeout(()=>token.abort(),15000);
    try{
      const {begin,warmup}=await prepare(view,token);
      if(request!==token)return;
      if(token.signal.aborted)throw Error("预热超时");
      const input=snapshot.slice(begin-lo);
      const data=await api("/api/terminal/candidates",{profile,symbol,frame,bars:input,warmup,as_of:asOf},token);
      if(request!==token)return;
      if(data.status==="busy"){changedAfter=Date.now()+1600;return;}
      observed=stamp;
      notice=data.status==="ready"&&data.complete<data.warmup?"候选预热 "+data.complete+" / "+data.warmup:"";
      if(notice&&tryPrior>Date.now())observed="";
      rows=data.status==="ready"&&data.kind==="chart_candidates"&&data.symbol===symbol&&data.frame===frame&&
        data.profile_id===profile.id&&Array.isArray(data.rows)?data.rows:[];

      changedAfter=Math.max(Date.now()+950,notice?tryPrior:0);
    }catch{
      if(request!==token)return;
      // Local preview failure cannot affect the verified history or receipts.
      rows=[];changedAfter=Date.now()+15000;
    }finally{
      clearTimeout(timeout);
      if(request===token){request=null;redraw();}
    }
  }
  function read(key,profile,symbol,frame,bars,first,last,time,allowForming){
    if(scope!==key||latest&&latest.frame!==frame){stop();scope=key;}
    if(first>=last||document.hidden)return [];
    const lo=Math.max(0,last-2048);
    const end=bars[last-1],start=bars[first].ts;
    const asOf=Math.floor(Math.min(time,Date.now()/1000));
    const hi=last-Number(!allowForming&&end.ts+frame>asOf);
    if(hi<=lo||bars[hi-1].ts>asOf)return [];
    const bar=bars[hi-1];
    const stamp=[frame,bars[lo].ts,hi-lo,bar.ts,bar.open,bar.high,bar.low,bar.close,bar.volume,
      bar.ts+frame<=asOf||Math.floor(asOf/4)].join("/");
    latest={profile,symbol,frame,bars,first,lo,hi,asOf,stamp};
    if(!request&&timer===undefined&&observed!==stamp)
      timer=setTimeout(update,Math.max(60,changedAfter-Date.now()));
    return rows.filter(row=>row.open>=start&&row.open<=bar.ts&&
      (!row.forming||allowForming&&row.open===bar.ts&&row.ts<=asOf&&asOf-row.ts<=5&&bar.ts+frame>asOf));
  }
  return {read,stop,get notice(){return notice;}};
}

function chartCandidateGroups(visual,pages,frame){
  const covered=chartCoverage(pages);
  const map=new Map();
  for(const row of visual){
    const {open,side,ts:at,price,forming}=row;
    if(!Number.isSafeInteger(open)||open%frame||!Number.isSafeInteger(at)||
        at<=open||at>open+frame||![1,-1].includes(side)||!Number.isFinite(price)||price<=0||
        covered.some(([a,b])=>a<at&&b>=at))continue;
    const buy=side===1;
    const rows=[[(forming?"盘中预览":"K 线预览")+(buy?"多":"空"),chartTriggerTime(at,"close",chartHistoryTime)],
      ["参考价",chartMarkerPrice.format(price)],["来源","当前图表 · 原始开仓条件"]];
    const note=(forming?"尚未收盘，方向可能变化 · ":"")+"候选估算 · 未经后续过滤和校准 · 非实际成交";
    map.set(open,{buy,at,barTs:open,price,priceLabel:"预览价",rows,note,preview:true,forming,
      detail:rows.map(pair=>pair.join(" ")).join("\n")+"\n"+note});
  }
  return map;
}

// A successful page can still have a hole. Request the missing tail only
// while the gap is visible, and leave empty periods blank on failure.
function createCandleRepair(fetchGap,redraw){
  const retries=new Map();
  let pending,timer,wake=0;
  function stop(){
    clearTimeout(timer);timer=null;wake=0;
    pending?.abort();pending=null;retries.clear();
  }
  function schedule(at,fn){
    if(timer&&wake<=at)return;
    clearTimeout(timer);wake=at;
    timer=setTimeout(()=>{timer=null;wake=0;fn();},Math.max(5,at-Date.now()));
  }
  async function load(left,right){
    const request=pending=new AbortController();
    const timeout=setTimeout(()=>request.abort(),15000);
    let filled=false;
    try{
      filled=await fetchGap(left,right,request.signal);
    }catch{
      // A failed repair must not replace a good snapshot or the last trade.
    }finally{
      clearTimeout(timeout);
      if(pending===request){
        pending=null;
        if(filled)retries.delete(right);
        else{
          const ms=Math.min(120000,(retries.get(right)?.ms??3500)*2);
          retries.set(right,{ms,at:Date.now()+ms});
          if(retries.size>64)retries.delete(retries.keys().next().value);
        }
        redraw();
      }
    }
  }
  function scan(bars,first,stop,frame){
    if(pending||document.hidden)return;
    let later=Infinity;
    const now=Date.now();
    for(let i=stop-1;i>first;i--){
      const right=bars[i].ts,left=bars[i-1].ts+frame;
      if(left>=right||right%frame||left%frame)continue;
      const at=retries.get(right)?.at;
      if(at>now){later=Math.min(at,later);continue;}
      schedule(now+180,()=>load(left,right));
      return;
    }
    if(Number.isFinite(later))schedule(later,redraw);
    else if(timer){clearTimeout(timer);timer=null;wake=0;}
  }
  return {scan,stop};
}
