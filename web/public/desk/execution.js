"use strict";

// Job clocks belong to a launch or report, never to the editable profile.
const QuantExecution=(()=>{
  const venues=Object.entries(QuantDesk.venues);
  const interest=/\b(?:OI_AT\s*\(|OPEN_INTEREST\b|OI\b)/i;
  const needsInterest=rule=>!!rule&&(rule.indicator_library?.some(row=>interest.test(row.expression))||
    (!rule.indicator_library?.length&&interest.test(rule.qxs||"")));
  const marketLabel=(venue,extras=[])=>[...new Set([venue,...extras])].map(QuantDesk.platform).join(" + ");
  const strategyMarkets=p=>needsInterest(p?.rules)&&!p.projection?p.aggregate_exchanges||[]:[];
  const groupNote=row=>row.aggregate_exchanges?.length?" · 持仓量 "+marketLabel(row.exchange,row.aggregate_exchanges):"";
  function interestNote(coverage){
    if(!coverage?.points)return "";
    const parts=[];
    if(coverage.pending_at)parts.push("最新持仓量待发布");
    if(coverage.missing)parts.push("含预热缺 "+coverage.missing+" 个持仓量观测");
    return parts.join(" · ");
  }
  function marketGroup(id,host){
    const box=document.createElement("details"),title=document.createElement("summary");
    const choices=document.createElement("div"),note=document.createElement("small");
    box.id=id;box.className="qx-market-group";box.hidden=true;
    choices.setAttribute("role","group");choices.setAttribute("aria-label","附加交易所");
    box.append(title,choices,note);host.append(box);
    let primary="",picked=new Set();
    const value=()=>box.hidden?[]:venues.map(([v])=>v).filter(v=>v!==primary&&picked.has(v));
    function draw(venue,enabled,initial){
      if(initial!==undefined){picked=new Set(initial);box.open=false;}
      primary=venue;box.hidden=!enabled;
      if(!enabled)return;
      for(const b of choices.children){
        b.disabled=b.value===primary;
        b.setAttribute("aria-pressed",String(b.disabled||picked.has(b.value)));
        b.title=b.disabled?"已包含主行情":b.textContent;
      }
      const extra=value();
      title.textContent="持仓量 · "+(extra.length?(primary==="strategy"?"主行情 + "+extra.map(QuantDesk.platform).join(" + "):marketLabel(primary,extra)):"跟随主行情");
      const limited=extra.includes("bitget")||primary==="bitget"?" Bitget 仅返回最近一小段历史。":
        extra.includes("okx")||primary==="okx"?" OKX 最多返回 1,440 个观测。":"";
      note.textContent=(primary==="strategy"?"保存后用于此策略的预览、回测和新启动的任务。主行情始终计入，重复的交易所只计算一次。":
        id==="qx-source-aggregate"?"仅用于独立指标图表。策略的持仓量在「策略配置 → 数据输入」设置。":"仅用于本次回测，主行情始终计入。")+
        "按基础币合计单边持仓量，价格和成交不变。"+limited;
    }
    for(const [v,name] of venues){
      const b=document.createElement("button");b.type="button";b.value=v;b.textContent=name;
      b.onclick=()=>{
        if(picked.has(v))picked.delete(v);else picked.add(v);
        draw(primary,true);
        box.dispatchEvent(new Event("change",{bubbles:true}));
      };
      choices.append(b);
    }
    return {box,draw,value,params:()=>QuantDesk.groupParams(value())};
  }
  const intervals=[1,5,10,30,60,300];
  const time=n=>n>=60&&n%60===0?n/60+" 分钟":n+" 秒";
  const evaluation={trade:"逐笔", "20ms":"20 毫秒","200ms":"200 毫秒", close:"采样收盘"};
  const match={trades:"逐笔撮合",bars:"K 线撮合",exchange:"交易所回执"};
  const options=(node,values,preferred)=>{
    const value=values.some(([k])=>k===String(preferred))?String(preferred):values[0][0];
    if(values.length!==node.options.length||values.some(([k,v],i)=>node.options[i].value!==k||node.options[i].text!==v))
      node.replaceChildren(...values.map(([k,v])=>new Option(v,k)));
    node.value=value;
    node.title=node.selectedOptions[0]?.text||"";
  };
  const rate=value=>({"20":"20ms","200":"200ms"}[value]||value);
  const code=value=>({"20ms":"20","200ms":"200"}[value]||value);
  const clock=r=>r?.runtime?.evaluation||r?.playback?.runtime?.evaluation||
    (r?.evaluation_ms===0?"trade":r?.evaluation_ms?rate(String(r.evaluation_ms)):"close");
  const frequency=r=>evaluation[clock(r)]||"采样收盘";
  const matching=(r,remote)=>remote?match.exchange:match[r?.runtime?.matching||r?.playback?.runtime?.matching]||
    (r?.result?.realtime?match.trades:match.bars);
  function controls(prefix){
    const field=id=>document.getElementById(prefix+"-"+id);
    const signal=field("signal"),sample=field(prefix==="bt"?"sampling":"sample");
    const evaluate=field("evaluation"),matching=field("matching");
    // Only the independent research form offers a temporary override.
    const group=prefix==="bt"?marketGroup("bt-aggregate",signal.parentElement.parentElement):null;
    const read=()=>({evaluation:rate(evaluate.value),matching:matching.value==="exchange"?"auto":matching.value});
    let paperMatch,previous,hasInterest=false,initialGroup;
    function reset(p,saved,source){
      const cfg=p?.projection?.context;
      hasInterest=!cfg&&needsInterest(p?.rules);
      initialGroup=saved?.aggregate_exchanges??saved?.result?.aggregate_exchanges??(saved?.result?[]:strategyMarkets(p));
      const ordinary=p?.rules?.timing||p?.score_timing;
      const base=prefix==="bt"||cfg||ordinary==="close"?"close":"200ms";
      previous={source:source||saved?.result?.signal_source||"account",
        sample:saved?.sample_seconds??cfg?.interval??60,
        rate:saved?clock(saved):base};
      paperMatch=saved?.runtime?.matching|| (cfg?"trades":"bars");
    }
    function draw(sources,remote=false,lockedStep){
      const current=previous||{source:signal.value,sample:sample.value,rate:rate(evaluate.value)};
      const local=prefix!=="bt"&&current.source==="sample"&&sources.some(([k])=>k==="sample");
      if(!previous&&!matching.disabled&&match[matching.value])paperMatch=matching.value;
      options(signal,sources,current.source);
      group?.draw(signal.value,hasInterest&&Object.hasOwn(QuantDesk.venues,signal.value),initialGroup);
      initialGroup=undefined;
      signal.disabled=sources.length===1;
      const steps=lockedStep?[lockedStep]:local?[10,60,300]:intervals;
      options(sample,steps.map(v=>[String(v),time(v)]),current.sample);
      sample.disabled=!!lockedStep;
      const choices=local?["close"]:["trade","20ms","200ms","close"];
      options(evaluate,choices.map(k=>[code(k),evaluation[k]]),code(current.rate));
      evaluate.disabled=local;
      const modes=remote?["exchange"]:local?["bars"]:["trades","bars"];
      options(matching,modes.map(k=>[k,match[k]]),paperMatch);
      matching.disabled=modes.length===1;
      previous=null;
    }
    return {signal,sample,evaluate,matching,read,reset,draw,group};
  }
  return {venues,intervals,time,controls,clock,frequency,matching,evaluation,match,marketGroup,marketLabel,groupNote,needsInterest,interestNote,strategyMarkets};
})();
