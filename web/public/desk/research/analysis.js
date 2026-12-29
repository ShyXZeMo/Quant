"use strict";

function metric(container,label,value){
  const part=node("div");part.append(node("small",label),node("b",value));container.append(part);
}
function exportCSV(text,filename){
  downloadBlob(new Blob(["\uFEFF",text.replace(/^\uFEFF/,"")],{type:"text/csv;charset=utf-8"}),filename);
}
function downloadBlob(blob,filename){
  const link=node("a"),url=URL.createObjectURL(blob);
  link.href=url;link.download=filename;link.click();
  setTimeout(()=>URL.revokeObjectURL(url),5000);
}
// Both replay engines export machine-generated, comma-free fields. Ignore
// stress-test scenarios, and settle simultaneous exits together.
function closedEquity(result,start,end){
  if(result.state!=="complete"||!result.trades||typeof result.detail_csv!=="string")return null;
  const [header,...lines]=result.detail_csv.replace(/^\uFEFF/,"").trimEnd().split(/\r?\n/);
  const fields=header.split(","),legacy=fields.includes("平仓北京时间");
  const exit=fields.indexOf(legacy?"平仓北京时间":"exit_utc"),net=fields.indexOf(legacy?"净盈亏U":"net");
  const scenario=fields.indexOf("case");
  if(exit<0||net<0||(!legacy&&scenario<0))return null;
  const pnl=new Map();
  let count=0;
  for(const line of lines){
    const cells=line.split(",");
    if(!legacy&&cells[scenario]!=="full")continue;
    const time=cells[exit],amount=cells[net];
    if(!/^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d$/.test(time)||!amount?.trim()||!Number.isFinite(Number(amount)))return null;
    const ts=Date.parse(time.replace(" ","T")+(legacy?"+08:00":"Z"))/1000;
    if(!(start<=ts&&ts<=end))return null;
    pnl.set(ts,(pnl.get(ts)||0)+Number(amount));
    count++;
  }
  if(count!==result.trades||!Number.isFinite(result.ending))return null;
  let balance=result.capital;
  const curve=[...pnl].sort((a,b)=>a[0]-b[0]).map(([ts,net])=>[ts,balance+=net]);
  // Missing rows or an incompatible export must not become a plausible curve.
  return Math.abs(balance-result.ending)<=1e-7*Math.max(1,Math.abs(result.ending))?curve:null;
}
function equitySamples(job){
  const r=job.result,closed=r.engine==="factor";
  const start=r.oos_start??r.start_ts??r.start??utcSeconds(job.start);
  const end=r.oos_end??r.end_ts??r.end??utcSeconds(job.end);
  const initial=r.initial_equity??r.capital;
  if(!Number.isSafeInteger(start)||!Number.isSafeInteger(end)||!(0<start&&start<end&&end<=8640000000000)
    ||!Number.isFinite(initial)||initial<=0)return null;
  const curve=closed?closedEquity(r,start,end):r.daily_equity;
  if(!Array.isArray(curve)||!curve.length)return null;
  const samples=[{ts:start,equity:initial}];
  for(const point of curve){
    if(!Array.isArray(point))return null;
    const [ts,equity]=point;
    if(!Number.isSafeInteger(ts)||ts<=samples.at(-1).ts||ts>end||!Number.isFinite(equity))return null;
    samples.push({ts,equity});
  }
  return samples;
}
function drawdownStudy(samples){
  const runs=[],points=[];
  let peak=null,active=null,longest=0;
  for(const {ts,equity} of samples){
    const point={ts,equity,depth:0};
    if(!peak||equity>=peak.equity){
      if(active)active.recovered=point;
      active=null;
      peak=point;
    }else{
      point.depth=100*(peak.equity-equity)/peak.equity;
      if(!active){
        active={peak,trough:point,recovered:null};
        runs.push(active);
      }else if(point.equity<active.trough.equity)active.trough=point;
    }
    points.push(point);
  }
  for(const run of runs){
    run.duration=(run.recovered??points.at(-1)).ts-run.peak.ts;
    longest=Math.max(longest,run.duration);
  }
  runs.sort((a,b)=>b.trough.depth-a.trough.depth);
  return {points,runs,longest};
}
function drawdownDuration(seconds){
  const days=Math.floor(seconds/86400),hours=Math.floor(seconds%86400/3600),minutes=Math.floor(seconds%3600/60);
  if(days)return days+"天"+(hours?hours+"时":"");
  if(hours)return hours+"时"+(minutes?minutes+"分":"");
  return minutes?minutes+"分":seconds+"秒";
}
function drawdownTime(ts){
  return new Date(ts*1000).toISOString().slice(0,19).replace("T"," ").replace(/ 00:00:00$/,"");
}
function drawdownCSV(runs){
  const rows=["峰值 UTC,谷底 UTC,恢复 UTC,峰值 USDT,谷底 USDT,回撤 %,回撤 USDT,回到前峰所需涨幅 %,下跌秒数,修复秒数,水下秒数"];
  for(const {peak,trough,recovered,duration} of runs){
    const loss=peak.equity-trough.equity;
    rows.push([drawdownTime(peak.ts),drawdownTime(trough.ts),recovered?drawdownTime(recovered.ts):"",
      peak.equity,trough.equity,trough.depth,loss,trough.equity>0?100*loss/trough.equity:"",
      trough.ts-peak.ts,recovered?recovered.ts-trough.ts:"",duration].join(","));
  }
  return rows.join("\r\n");
}

function reportPlot(points,closed,title,field,onInspect){
  const first=points[0],last=points.at(-1);
  const plot=node("div",undefined,"dd-plot"),readout=node("div",undefined,"dd-reading");
  const svg=(tag,attrs)=>{
    const el=document.createElementNS("http://www.w3.org/2000/svg",tag);
    for(const [k,v] of Object.entries(attrs))el.setAttribute(k,String(v));
    return el;
  };
  const graph=svg("svg",{viewBox:"0 0 1000 140",preserveAspectRatio:"none",tabindex:0,role:"slider",
    "aria-label":title+"，左右方向键查看相邻采样","aria-valuemin":0,"aria-valuemax":points.length-1});
  const x=ts=>1000*(ts-first.ts)/(last.ts-first.ts);
  const equity=field==="equity";
  let min=first[field],max=min;
  for(const point of points){
    min=Math.min(min,point[field]);max=Math.max(max,point[field]);
  }
  const y=value=>max===min?(equity?70:6):6+128*(equity?max-value:value-min)/(max-min);
  const path=points.map((p,i)=>(i?(closed?"H":"L"):"M")+x(p.ts).toFixed(3)+(i&&closed?"V":" ")+
    y(p[field]).toFixed(3)).join("");
  const focus=svg("rect",{class:"dd-focus",height:140,width:0}),cursor=svg("line",{class:"dd-cursor",y1:0,y2:140});
  graph.append(focus,svg("path",{class:"dd-grid",d:"M0 6H1000 M0 70H1000 M0 134H1000"}),
    svg("path",{class:"dd-area",d:path+(equity?" V134 H0 Z":" V6 H0 Z")}),svg("path",{class:"dd-curve",d:path}),cursor);
  const scale=node("div",undefined,"dd-scale");
  if(equity){
    const precision=max-min<1?6:2;
    scale.append(node("span",number(max,precision)),node("span",number(min,precision)));
  }else scale.append(node("span","0%"),node("span",max?"−"+percent(max):""));
  plot.append(graph,scale);
  const dates=node("div",undefined,"dd-dates");
  dates.append(node("span",beijingTime(first.ts,true)),node("span",beijingTime(last.ts,true)));
  let index;
  function inspect(i){
    if(index===i)return;
    index=i;
    const p=points[index];
    cursor.setAttribute("x1",x(p.ts));cursor.setAttribute("x2",x(p.ts));
    const value=beijingTime(p.ts,true)+" 北京时间 · "+number(p.equity,6)+" USDT · 回撤 "+percent(p.depth);
    readout.textContent=value;
    onInspect?.(p,i);
    graph.setAttribute("aria-valuenow",i);graph.setAttribute("aria-valuetext",value);
  }
  function inspectPointer(e){
    const rect=graph.getBoundingClientRect(),ts=first.ts+(last.ts-first.ts)*(e.clientX-rect.left)/rect.width;
    let lo=0,hi=points.length-1;
    while(lo<hi){
      const mid=(lo+hi)>>1;
      if(points[mid].ts<ts)lo=mid+1;else hi=mid;
    }
    inspect(lo&&ts-points[lo-1].ts<points[lo].ts-ts?lo-1:lo);
  }
  // A click fixes the sample so moving to the replay link cannot change it.
  let pinned=false;
  graph.onpointermove=e=>{if(!pinned)inspectPointer(e);};
  graph.onpointerdown=e=>{
    inspectPointer(e);
    if(equity){pinned=true;cursor.setAttribute("class","dd-cursor pinned");}
  };
  graph.onkeydown=e=>{
    if(e.key==="Escape"){pinned=false;cursor.setAttribute("class","dd-cursor");return;}
    const target=({ArrowLeft:index-1,ArrowRight:index+1,Home:0,End:points.length-1})[e.key];
    if(typeof target==="number"){e.preventDefault();inspect(Math.min(points.length-1,Math.max(0,target)));}
  };
  return {plot,readout,dates,focus,inspect,x};
}

// An archived report still owns its equity samples even without the tape.
// Use those exact samples for both curves and keep their cursors in sync.
function restoredOverview(box,job){
  box.replaceChildren();
  box.hidden=!job?.result?.archive_omitted;
  if(box.hidden)return;
  const title=node("div",undefined,"dd-head");
  title.append(node("strong",job.symbol+" · 回测结果"),node("small",QuantDesk.platform(job.exchange)+" · 北京时间"));
  box.append(title,node("p","精简备份保留了原始报告。逐根回放需重新导入对应行情归档。","dd-note"));
  const samples=equitySamples(job);
  if(!samples)return;
  const {points,runs}=drawdownStudy(samples),closed=job.result.engine==="factor";
  const equity=reportPlot(points,closed,"策略权益","equity",(_,i)=>depth.inspect(i));
  const depth=reportPlot(points,closed,"权益回撤","depth",(_,i)=>equity.inspect(i));
  const first=node("div",undefined,"equity-chart");
  first.append(node("strong","策略权益 · USDT"),equity.plot);
  const second=node("div"),head=node("div",undefined,"dd-head");
  head.append(node("strong","权益回撤"));
  if(runs.length){
    const worst=runs[0].trough;
    const show=node("button","定位采样最大回撤 "+percent(worst.depth),"text-link");
    show.type="button";show.onclick=()=>depth.inspect(points.indexOf(worst));
    head.append(show);
  }
  second.append(head,depth.plot,depth.dates);
  box.append(equity.readout,first,second);
  equity.inspect(points.length-1);
}
function appendEquity(container,job,points,closed){
  const r=job.result;
  const title=closed?"平仓净值 · USDT":"策略权益 · USDT";
  const block=node("section",undefined,"dd-study equity-chart"),head=node("div",undefined,"dd-head");
  const replay=node("a","回放所选时刻 →","text-link");
  block.setAttribute("aria-label",title);
  head.append(node("strong",title),node("small",closed?"按平仓时刻 · 不含浮盈亏":job.preview?"5 分钟及末次估值":r.sample_seconds?"每 "+r.sample_seconds+" 秒估值 · 北京时间":"每日估值 · 北京时间"),replay);
  const {plot,readout,dates,inspect}=reportPlot(points,closed,title,"equity",p=>{
    const target="#replay/"+encodeURIComponent(job.exchange||"gate")+"/"+encodeURIComponent(job.result.symbol||job.symbol)+"/"+p.ts;
    replay.hidden=!!r.archive_omitted||!replayEntry(target);
    if(!replay.hidden)replay.href=target;
    if(job.preview){
      replay.textContent="定位图表 →";
      replay.onclick=e=>{e.preventDefault();window.GateIntraday.focusPreview(p.ts);};
    }
  });
  inspect(points.length-1);
  block.append(head,readout,plot,dates,node("p","点选曲线固定时刻，按 ← → 切换采样点，Esc 取消固定。","dd-note"));
  const actions=node("div",undefined,"replay-exports");
  const button=node("button","导出权益曲线","button secondary");
  button.type="button";
  button.onclick=()=>{
    const lines=points.map(p=>[drawdownTime(p.ts),p.equity,p.depth].join(","));
    exportCSV(["时间 UTC,权益 USDT,回撤 %",...lines].join("\r\n"),(job.exchange||"gate")+"-"+job.symbol+"-"+job.start+"-"+job.end+"-equity.csv");
  };
  actions.append(button);
  container.append(block,actions);
}

function appendDrawdown(container,job){
  const samples=equitySamples(job),r=job.result,closed=r.engine==="factor";
  if(!samples){
    const why=closed?(r.state==="complete"&&!r.trades?"没有已平仓交易":"缺少可与期末权益核对的完整成交明细"):
      "报告未提供有效的每日权益序列";
    container.append(node("p","回撤研究 · "+why+"，无法分解峰谷与恢复时间。","form-note dd-missing"));
    return;
  }
  const {points,runs,longest}=drawdownStudy(samples),last=points.at(-1);
  const block=node("section",undefined,"dd-study"),head=node("div",undefined,"dd-head");
  const title=closed?"平仓净值回撤":"策略权益回撤";
  block.setAttribute("aria-label",title);
  head.append(node("strong",title),node("small",closed?"按平仓时刻 · 北京时间":job.preview?"5 分钟及末次估值 · 北京时间":r.sample_seconds?"每 "+r.sample_seconds+" 秒估值 · 北京时间":"每日估值 · 北京时间"));
  const metrics=node("div",undefined,"dd-stats");
  metric(metrics,"采样最大回撤",percent(runs[0]?.trough.depth??0));
  metric(metrics,"末次回撤",percent(last.depth));
  metric(metrics,"最长水下时间",drawdownDuration(longest));
  metric(metrics,"已恢复 / 总次数",runs.filter(x=>x.recovered).length+" / "+runs.length);
  const {plot,readout,dates,focus,inspect,x}=reportPlot(points,closed,title,"depth");
  block.append(head,metrics,readout,plot,dates);
  if(runs.length){
    const controls=node("div",undefined,"dd-runs"),detail=node("div",undefined,"dd-detail");
    const picker=node("select");
    picker.setAttribute("aria-label","按回撤深度选择区间");
    runs.forEach(({trough},i)=>option(picker,String(i),(i+1)+" · "+percent(trough.depth)+" · "+beijingTime(trough.ts,true)));
    const download=node("button","导出回撤明细","text-link");
    download.type="button";
    download.onclick=()=>exportCSV(drawdownCSV(runs),(job.exchange||"gate")+"-"+job.symbol+"-"+job.start+"-"+job.end+"-drawdowns.csv");
    controls.append(picker,download);
    const symbol=r.symbol||job.symbol;
    const replay=node("a","回放谷底时刻 · "+QuantDesk.platform(job.exchange)+" 5 分钟 K 线 →","text-link");
    picker.onchange=()=>{
      const {peak,trough,recovered,duration}=runs[Number(picker.value)];
      focus.setAttribute("x",x(peak.ts));focus.setAttribute("width",x((recovered??last).ts)-x(peak.ts));
      const loss=peak.equity-trough.equity;
      detail.replaceChildren(node("div","回撤 "+number(loss,6)+" USDT"+
        (trough.equity>0?" · 从谷底回到峰值需上涨 "+percent(100*loss/trough.equity):""),"dd-loss"));
      for(const [name,p,caption] of [["峰值",peak,"水下 "+drawdownDuration(duration)],
        ["谷底",trough,"下跌 "+drawdownDuration(trough.ts-peak.ts)],
        ["恢复",recovered,recovered?"修复 "+drawdownDuration(recovered.ts-trough.ts):"截至末次采样"]]){
        const item=node("div");
        item.append(node("small",name+" · "+caption),node("b",p?number(p.equity,6)+" USDT":"尚未恢复"),
          node("time",beijingTime((p??last).ts,true)));
        detail.append(item);
      }
      const target="#replay/"+encodeURIComponent(job.exchange||"gate")+"/"+encodeURIComponent(symbol)+"/"+trough.ts;
      if(!r.archive_omitted&&replayEntry(target)){
        replay.href=target;
        if(job.preview){
          replay.textContent="定位图表谷底 →";
          replay.onclick=e=>{e.preventDefault();window.GateIntraday.focusPreview(trough.ts);};
        }
        detail.append(replay);
      }
      inspect(points.indexOf(trough));
    };
    block.append(controls,detail);picker.onchange();
  }else inspect(points.length-1);
  block.append(node("p",job.preview?"按 5 分钟和末次有效估值绘图。绩效中的最大回撤按更细的 10 秒采样统计。":
    closed?"按期初权益与累计平仓净盈亏计算，同秒平仓合并，不含持仓浮盈亏。":
    "按期初和每天最后一次有效估值重算，水下时间从峰值到恢复或末次采样。日内波动可能使报告最大回撤更大。","dd-note"));
  container.append(block);
  appendEquity(container,job,points,closed);
}
function renderScenarios(rows){
  const wrap=node("div",undefined,"replay-scenarios"),table=node("table"),head=node("thead"),body=node("tbody");
  const labels=node("tr");
  for(const s of ["场景","状态","净收益率","最大回撤","净盈亏 / USDT","平仓笔数"])labels.append(node("th",s));
  head.append(labels);
  const states={complete:"已完成",cross_breach:"触及保证金限制",halted:"已暂停"};
  for(const s of rows){
    const tr=node("tr");
    for(const value of [s.name||"—",states[s.state]||s.state||"—",percent(s.return_pct),
      percent(s.max_drawdown_pct),number(s.net_pnl,5),number(s.trades,0)])tr.append(node("td",value));
    body.append(tr);
  }
  table.append(head,body);wrap.append(table);
  return wrap;
}
function riskEventLabel(key,p){
  const rolling="最近 "+(p?.decay_window??"—")+" 笔合计净亏",streak="日内连续亏损 "+(p?.loss_streak??"—")+" 笔";
  const percent=value=>Number.isFinite(value)?Number((value*50).toPrecision(12))+"%":"";
  return ({negative_rolling_net_pnl:rolling+"，跨日暂停",decay:rolling+"，跨日暂停",loss_streak:streak+"，暂停至北京时间 08:00",
    rolling_loss_warning:rolling+"，仅提醒",loss_streak_warning:streak+"，仅提醒",
    daily_loss_warning:"日亏达到 "+percent(p?.daily_loss_fraction)+"，仅提醒",drawdown_warning:"峰值回撤达到 "+percent(p?.drawdown_fraction)+"，仅提醒",
    nonpositive_equity:"权益耗尽，暂停"})[key]||"风控事件";
}
function appendRiskEvents(box,result){
  const p=result.performance_risk;if(!p)return;
  const events=result.risk_events||[],panel=node("details",undefined,"work-details");
  const action=name=>name==="warn"?"提醒":"暂停";
  panel.append(node("summary","暂停与预警 · "+(result.risk_events_count??events.length)+" 次触发"+
    (result.halt_reason?" · "+riskEventLabel(result.halt_reason,p):"")));
  panel.append(node("p","滚动 "+p.decay_window+" 笔净亏"+action(p.decay_action)+" · 日内连亏 "+p.loss_streak+" 笔"+action(p.streak_action)+
    " · 日亏 "+Number((p.daily_loss_fraction*50).toPrecision(12))+"% / 回撤 "+Number((p.drawdown_fraction*50).toPrecision(12))+"% 预警","form-note"));
  for(const event of events.slice(-20).reverse())panel.append(node("p",beijingTime(event.ts)+"　"+riskEventLabel(event.reason,p),"form-note"));
  if(events.length>20)panel.append(node("small","仅展示最近 20 次，时间为北京时间。"));
  box.append(panel);
}
function replacementLedger(spans){
  const info=node("details",undefined,"market-replacements");
  const venues=[...new Set(spans.map(x=>QuantDesk.platform(x.exchange)))];
  const count=spans.reduce((n,x)=>n+x.rows,0);
  const summary=node("summary","跨平台补齐 · "+venues.join("、")+" · "+count.toLocaleString("zh-CN")+" 根 K 线");
  info.append(summary,node("p","价格和成交量可能与原平台不同。含预热和训练所用行情。北京时间，不含结束时刻。"));
  const list=node("ul");
  let legacy=false;
  for(const x of spans){
    const item=node("li");
    const venue=node("b",QuantDesk.platform(x.exchange)+" · "+x.symbol+(x.spot?" 现货":" 永续"));
    item.append(venue,node("span",x.step+" 秒 · "+x.rows+" 根"));
    if(x.step===10&&!x.spot){
      if(x.exchange==="binance"){
        const raw=x.aggregation==="trades";
        legacy ||= !raw;
        item.append(node("small",raw?"逐笔合成 · 已核对分钟线":"旧版聚合成交",raw?"verified":"legacy"));
      }else if(x.exchange==="okx"){
        const current=x.aggregation==="active_seconds";
        legacy ||= !current;
        item.append(node("small",current?"1 秒线合成 · 跳过无成交秒":"旧版 1 秒线合成",current?"verified":"legacy"));
      }
    }
    item.append(node("time",beijingTime(x.from)+" 至 "+beijingTime(x.to)));
    list.append(item);
  }
  if(legacy){
    summary.append(node("small","含旧版合成行情","legacy"));
    info.append(node("p","旧版合成时，聚合成交可能跨过收盘时刻，无成交秒也可能改变开盘价。重新回测可按新规则补齐，原报告保留。","legacy-note"));
  }
  info.append(list);
  return info;
}

function renderStrategyResult(job,heading){
  const box=$("result"),r=job.result,metrics=node("div",undefined,"result-metrics");
  const label=r.engine_label||(r.engine==="modules"?"分仓模块":"因子策略");
  const period=label+" · "+displayTime(job.start)+" 至 "+displayTime(job.end)+" 北京时间，不含结束时刻。";
  box.replaceChildren(heading,node("p",period,"replay-range"));
  const play=r.playback||job.playback;
  if(play){
    const badge=node("div",undefined,"bt-resolution");
    const pct=100*play.covered_windows/Math.max(1,play.total_windows);
    const label=play.estimated?play.covered_windows&&play.runtime.matching==="trades"?"含 K 线估算":"K 线估算":"逐笔覆盖";
    badge.dataset.estimated=String(play.estimated);
    const time=QuantExecution.time;
    const sample=play.effective_seconds===play.requested_seconds?time(play.effective_seconds)+"采样":
      "请求 "+time(play.requested_seconds)+" · 实际 "+time(play.effective_seconds);
    const partial=play.covered_windows>0&&play.covered_windows<play.total_windows;
    const rate=play.covered_windows?QuantExecution.evaluation[play.runtime.evaluation]+"评估":"收盘评估";
    badge.append(node("strong",label),node("span","逐笔覆盖 "+pct.toFixed(2)+"%"),
      node("span",sample),node("span",rate));
    if(partial)badge.append(node("span","缺口按 "+time(play.coverage_seconds)+"收盘估算"));
    if(play.marks){
      const index=play.marks.older?.findIndex(at=>at!=null);
      const width=index>=0?[14400,3600,1800,900][index]:play.marks.five_until?300:60;
      badge.append(node("span","较早标记价最长 "+time(width)));
    }
    if(play.historical_fit_until)badge.append(node("span",beijingTime(play.historical_fit_until)+" 前按周训练估算"));
    badge.title=r.notes?.[0]||"";
    box.append(badge);
  }
  if(r.replacements?.length)box.append(replacementLedger(r.replacements));
  if(r.modules?.length)box.append(node("p","执行模块　"+r.modules.join(" · "),"form-note"));
  metric(metrics,"净收益率",percent(r.return_pct));metric(metrics,"最大回撤",percent(r.max_drawdown_pct));
  metric(metrics,"已平笔数",number(r.trades,0));metric(metrics,"已平胜率",percent(r.win_rate_pct));
  for(const [label,value] of [["期初权益",r.capital],["期末权益",r.ending],["扣费后净盈亏",r.net_pnl],
    ["已实现净盈亏",r.realized_net_pnl],["手续费",r.fees],["资金费",r.funding]]){
    metric(metrics,label+" / USDT",number(value,5));
  }
  metric(metrics,"候选信号",number(r.raw_candidates,0));metric(metrics,"期末未平",number(r.open_at_end,0));
  metric(metrics,"估计强平",number(r.liquidations,0));
  box.append(metrics);
  if(job.summary_only){
    for(const note of r.notes||[])box.insertBefore(node("p",note,"form-note summary-note"),metrics);
    return;
  }
  if(r.scenarios?.length)box.append(renderScenarios(r.scenarios));
  appendRiskEvents(box,r);
  appendDrawdown(box,job);
  for(const note of r.notes||[])box.append(node("p",displayNote(note),"form-note"));
  if(r.note)box.append(node("p",displayNote(r.note),"form-note"));
  const {detail_csv,summary_csv,order_fills,daily_equity,signals,...report}=r;
  const actions=node("div",undefined,"replay-exports");
  for(const [csv,caption,file] of [[detail_csv,"导出逐笔","detail"],[summary_csv,"导出汇总","summary"]]){
    if(!csv)continue;
    const b=node("button",caption,"button secondary");b.type="button";
    b.onclick=()=>exportCSV(csv,(job.exchange||"gate")+"-"+job.symbol+"-"+job.start+"-"+job.end+"-"+job.id+(r.mark_estimate?"-estimate":"")+"-"+file+".csv");
    actions.append(b);
  }
  if(r.engine==="quantxzemo")QuantReport.actions(actions,job);
  if(actions.children.length)box.append(actions);
  const details=node("details");
  details.append(node("summary","查看报告数据"),node("pre",JSON.stringify(report,null,2)));box.append(details);
}
function renderResult(job){
  const box=$("result"),r=job.result;
  const heading=node("h3",(job.profile?.name||"策略回测")+" · "+(r.symbol||job.symbol));
  if(r.kind==="strategy_replay_v1")return renderStrategyResult(job,heading);
  if(r.kind==="intrabar_gap_v1"){
    heading.className="gap-report";
    const clock=new Intl.DateTimeFormat("zh-CN",{timeZone:"Asia/Shanghai",month:"2-digit",day:"2-digit",
      hour:"2-digit",minute:"2-digit",second:"2-digit",hourCycle:"h23"});
    const prices=new Intl.NumberFormat("zh-CN",{minimumFractionDigits:2,maximumFractionDigits:20});
    const when=ts=>clock.format(ts*1000);
    const side=n=>n===1?"多":"空";
    box.replaceChildren(heading,node("p","北京时间 · USDT。逐笔回放只重算信号条件，按固定间隔估算采样结果，未模拟风控、委托或收益。","form-note"));
    for(const w of r.windows){
      box.append(node("p",when(w.start)+" 至 "+when(w.end)+" · "+number(w.trades_checked,0)+" 笔成交 · 每 "+number(w.bucket_seconds/60)+" 分钟最多记录一次 · "+w.signals.length+" 次首触"));
      for(const note of w.notes||[])box.append(node("p",note,"form-note"));
      for(const hit of w.signals){
        const sample=hit.sample,stamp=when(hit.ts_us/1e6)+"."+String(hit.ts_us%1000000).padStart(6,"0").slice(0,3);
        const line=node("div",undefined,"gap-signal");
        line.dataset.side=String(hit.side);
        line.append(node("b","回放"+side(hit.side)+" · "+stamp+" · "+prices.format(hit.price)),
          node("small",hit.timing==="close"?"收盘确认":w.poll_seconds+" 秒采样 · "+(sample?side(sample.side)+" · "+when(sample.ts)+" · "+prices.format(sample.price):"未命中")));
        box.append(line);
      }
    }
    const link=node("a","打开交易运行查看标记 ↗","text-link");
    link.href=deskOrigin()+"/#run";box.append(link);
    return;
  }
  const metrics=node("div",undefined,"result-metrics");
  metric(metrics,"净收益率",percent(r.return_pct));metric(metrics,"最大回撤",percent(r.max_drawdown_pct));
  metric(metrics,"已平笔数",number(r.trades,0));metric(metrics,"已平胜率",percent(r.win_rate_pct));
  metric(metrics,"扣费后净盈亏",number(r.net_pnl,5)+" USDT");
  if(Number.isFinite(r.realized_net_pnl))metric(metrics,"已实现净盈亏",number(r.realized_net_pnl,5)+" USDT");
  if(Number.isFinite(r.raw_candidates))metric(metrics,"候选信号",number(r.raw_candidates,0));
  if(Number.isFinite(r.open_at_end))metric(metrics,"期末未平",number(r.open_at_end,0));
  if(r.custom_position?.sizing)metric(metrics,"仓位算法",researchSizingLabel(r,true));
  else if(r.custom_position?.fixed_notional_usdt)metric(metrics,"每笔目标名义仓位",number(r.custom_position.fixed_notional_usdt)+" USDT");
  else if(Number.isFinite(r.custom_position?.kelly?.win_rate_pct))metric(metrics,"凯利自定义净胜率",percent(r.custom_position.kelly.win_rate_pct));
  if(Number.isFinite(r.liquidations))metric(metrics,"估计强平",number(r.liquidations,0));
  const model=r.contract_model;
  if(model?.leverage_mode==="fixed"&&Number.isFinite(model.leverage))metric(metrics,"固定合约杠杆",number(model.leverage)+"×");
  else if(Number.isFinite(model?.leverage_cap))metric(metrics,"当时杠杆上限",number(model.leverage_cap)+"×");
  box.replaceChildren(heading,metrics);
  appendRiskEvents(box,r);
  if(Number.isFinite(r.oos_start)&&Number.isFinite(r.oos_end)){
    box.append(node("p","样本外 "+beijingTime(r.oos_start)+" 至 "+beijingTime(r.oos_end)+" 北京时间，结束时刻不含在内。","replay-range"));
  }
  appendDrawdown(box,job);
  if(r.regimes&&Object.keys(r.regimes).length){
    const table=node("table"),head=node("thead"),columns=node("tr"),body=node("tbody");
    const names={trend_up:"上涨趋势",trend_down:"下跌趋势",range:"震荡",unclassified:"未分类"};
    for(const name of ["市场状态","K 线数量","成交笔数","净盈亏 / USDT"])columns.append(node("th",name));
    head.append(columns);
    for(const [key,v] of Object.entries(r.regimes)){
      const tr=node("tr");
      tr.append(node("td",names[key]||key),node("td",number(v?.bars??v,0)),node("td",number(v?.trades,0)),node("td",number(v?.net_pnl,5)));
      body.append(tr);
    }
    table.append(head,body);box.append(table);
  }
  if(r.note)box.append(node("p",r.note,"form-note"));
  const details=node("details"),{order_fills,...summary}=r;
  details.append(node("summary","查看报告数据"),node("pre",JSON.stringify(summary,null,2)));box.append(details);
}
