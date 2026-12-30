"use strict";

// Job clocks belong to a launch or report, never to the editable profile.
const QuantExecution=(()=>{
  const venues=Object.entries(QuantDesk.venues);
  const interest=/\b(?:OI_AT\s*\(|OPEN_INTEREST\b|OI\b)/i;
  const needsInterest=rule=>!!rule&&(rule.indicator_library?.some(row=>interest.test(row.expression))||
    (!rule.indicator_library?.length&&interest.test(rule.qxs||"")));
  const fields=[["price","信号价格"],["volume","成交量"],["open_interest","持仓量"]];
  const signalRule=p=>p?.rules||p?.decision_rules||p;
  const usesInterest=(p,rule=signalRule(p))=>needsInterest(rule)||!!p?.data_sources?.open_interest||!!p?.aggregate_exchanges?.length;
  const strategyMarkets=p=>p?.data_sources?{data_sources:p.data_sources}:
    p?.aggregate_exchanges?.length?{aggregate_exchanges:p.aggregate_exchanges}:{};
  const chosen=s=>s?.mode==="custom"||s?.mode==="priority";
  const hasCandles=plan=>chosen(plan?.data_sources?.price)||chosen(plan?.data_sources?.volume)||plan?.data_sources?.volume?.mode==="account";
  const names=xs=>[...new Set(xs)].map(v=>QuantDesk.venues[v]||v).join(" + ");
  const marketLabel=(venue,extras=[])=>names([venue,...extras]);
  const backfillLabel=order=>!Array.isArray(order)?"自动":order.length?order.map(v=>QuantDesk.platform(v)).join(" → "):"关闭";
  function describe(input,market,oi=true,account=market){
    const s=input?.data_sources||{},old=input?.aggregate_exchanges||[];
    const read=(k,d)=>s[k]?.mode==="priority"?backfillLabel(s[k].exchanges)+(s[k].exchanges.length===1?"（优先）":""):
      s[k]?.mode==="custom"?names(s[k].exchanges):s[k]?.mode==="account"?account:d;
    const price=read("price",market),volume=read("volume",price);
    const interest=old.length?"旧设置（"+market+"、"+names(old)+"）":read("open_interest",price);
    return [["信号价格",price],["成交量",volume],...(oi?[["持仓量",interest]]:[])].map(([k,v])=>k+" "+v).join(" · ");
  }
  function groupNote(row){
    if(row.data_sources)return " · "+describe(row,QuantDesk.platform(row.exchange),!!row.data_sources.open_interest||!!row.open_interest_coverage?.points);
    return row.aggregate_exchanges?.length?" · 持仓量 "+marketLabel(row.exchange,row.aggregate_exchanges):"";
  }
  function interestNote(coverage){
    if(!coverage?.points)return "";
    const parts=[];
    if(coverage.pending_at)parts.push("最新持仓量待发布");
    if(coverage.missing)parts.push("含预热缺 "+coverage.missing+" 个持仓量观测");
    return parts.join(" · ");
  }
  // Ordered fallbacks never participate in a sum or average. The same
  // keyboard-accessible list edits historical gap sources separately.
  function priorityList(list,items,locked,change){
    list.hidden=!items.length;
    list.replaceChildren();
    items.forEach((venue,i)=>{
      const item=document.createElement("li"),index=document.createElement("span"),name=document.createElement("strong");
      index.textContent=String(i+1);
      name.textContent=QuantDesk.platform(venue);
      item.append(index,name);
      for(const delta of [-1,1]){
        const at=i+delta,move=document.createElement("button");
        move.type="button";
        move.textContent=delta<0?"↑":"↓";
        move.title=(delta<0?"上移 ":"下移 ")+name.textContent;
        move.setAttribute("aria-label",move.title);
        move.disabled=locked||at<0||at>=items.length;
        move.onclick=()=>{
          const next=items.slice();
          [next[i],next[at]]=[next[at],next[i]];
          change(next);
          list.children[at]?.querySelector("button:enabled")?.focus({preventScroll:true});
        };
        item.append(move);
      }
      list.append(item);
    });
  }
  // All three editors build the same complete selection. An unchanged 0.4
  // snapshot retains its original meaning until its owner picks sources.
  function marketGroup(id,host){
    const el=tag=>document.createElement(tag);
    const box=el("details"),title=el("summary"),note=el("small");
    const editor=id==="strategy-aggregate",chart=id==="qx-source-aggregate";
    const defaultName=editor?"跟随账户":chart?"图表市场":"回测市场";
    let primary="",policy={},legacy=[],oi=true,locked=false,override=false,precise=false;
    box.id=id;box.className="qx-market-group";box.hidden=true;
    box.append(title);host.append(box);
    function update(key,choice){
      if(locked||legacy.length&&oi&&key!=="open_interest")return;
      legacy=[];override=true;
      if(choice)policy[key]=choice;else delete policy[key];
      paint();
      box.dispatchEvent(new Event("change",{bubbles:true}));
    }
    const rows=fields.map(([key,label])=>{
      const row=el("div"),name=el("strong"),mode=el("select"),order=el("ol");
      name.textContent=label;row.dataset.channel=key;
      row.setAttribute("role","group");row.setAttribute("aria-label",label+"来源");
      mode.setAttribute("aria-label",label+"多选方式");
      mode.append(new Option(key==="price"?"聚合 · 均价":"聚合 · 合计","custom"),new Option("按优先级备选","priority"));
      order.setAttribute("aria-label",label+"优先级");
      // A form-level input redraw must not reset the mode before change fires.
      mode.oninput=event=>event.stopPropagation();
      mode.onchange=event=>{
        event.stopPropagation();
        const s=policy[key];
        if(chosen(s))update(key,{mode:mode.value,exchanges:s.exchanges.slice()});
      };
      name.append(mode);
      row.append(name);box.append(row);
      const values=[["default",key==="price"?defaultName:"跟随价格"],...(key==="price"?[]:[["account",defaultName]]),...venues];
      for(const [v,text] of values){
        const b=el("button");b.type="button";b.value=v;b.textContent=text;
        b.onclick=()=>{
          if(v==="default")return update(key);
          if(v==="account")return update(key,{mode:"account"});
          const picked=new Set(policy[key]?.exchanges||[]);
          if(picked.has(v))picked.delete(v);else picked.add(v);
          const exchanges=mode.value==="priority"?[...picked]:venues.map(([code])=>code).filter(code=>picked.has(code));
          update(key,exchanges.length?{mode:mode.value,exchanges}:undefined);
        };
        row.append(b);
      }
      row.append(order);
      return {key,row,mode,order};
    });
    box.append(note);
    function value(){
      if(legacy.length&&oi)return {aggregate_exchanges:legacy};
      const selected={...policy};
      if(!oi)delete selected.open_interest;
      return Object.keys(selected).length?{data_sources:selected}:{};
    }
    function paint(){
      const old=legacy.length&&oi;
      for(const {key,row,mode,order} of rows){
        row.hidden=key==="open_interest"&&!oi;
        const s=policy[key];
        mode.disabled=locked||!!old;
        if(chosen(s))mode.value=s.mode;
        priorityList(order,s?.mode==="priority"?s.exchanges:[],mode.disabled,exchanges=>update(key,{mode:"priority",exchanges}));
        for(const b of row.querySelectorAll(":scope > button")){
          const v=b.value;
          const active=v==="default"?!s||s.mode==="follow_price":v==="account"?s?.mode==="account":s?.exchanges?.includes(v);
          b.disabled=locked||!!old&&key!=="open_interest";
          b.setAttribute("aria-pressed",String(!!active&&!(old&&key==="open_interest")));
        }
      }
      const plans=value();
      const source=editor?"账户":QuantDesk.platform(primary);
      title.textContent="数据来源 · "+describe(plans,source,oi);
      const selected=policy.open_interest?.mode==="account"?[primary]:
        policy.open_interest?.exchanges||policy.price?.exchanges||[primary];
      const limited=!oi?"":selected.includes("bitget")?" Bitget 仅保留近期持仓量。":
        selected.includes("okx")?" OKX 最多返回 1,440 个持仓量观测。":"";
      const usage=editor?"保存后用于预览、回测和新任务。":chart?"仅设置独立指标，策略在「数据输入」设置。":"只覆盖本次回测。";
      note.textContent=old?"旧设置仍包含原信号市场。请先在持仓量一行选定完整来源，再编辑其他两项。":
        usage+"各项独立多选。聚合取均价或按基础币合计。按优先级时只用首个可用来源，可用箭头调整顺序。"+
        (precise?" 保留策略采样周期和逐笔行情。":hasCandles(plans)?" 使用 1 或 5 分钟收盘数据。":"")+
        (editor&&!oi?" 引用持仓量因子后可设置其来源。":"")+" 成交与风控沿用交易账户。"+limited;
    }
    function draw(venue,enabled,initial,showInterest=oi,readOnly=false,layered=false){
      if(initial!==undefined){
        policy=structuredClone(initial.data_sources||{});legacy=initial.aggregate_exchanges||[];
        for(const {key,mode} of rows)mode.value=policy[key]?.mode==="priority"?"priority":"custom";
        override=!!initial.data_sources||!!legacy.length;box.open=false;
      }
      precise=layered;oi=showInterest;locked=readOnly;primary=venue;box.hidden=!enabled;
      if(enabled)paint();
    }
    const params=(explicit=false)=>{
      const settings=value();
      return explicit&&override&&!Object.keys(settings).length?{data_sources:{}}:settings;
    };
    return {box,draw,value,params};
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
    let paperMatch,previous,hasInterest=false,initialGroup,editable=false,custom=false,precise=false;
    function reset(p,saved,source){
      const cfg=p?.projection?.context;
      precise=!!cfg;
      editable=!p?.execution_modules?.calibrated;
      initialGroup=strategyMarkets(saved?.data_sources||saved?.aggregate_exchanges?saved:saved?.result||p);
      hasInterest=usesInterest(initialGroup,signalRule(p));
      custom=!precise&&hasCandles(initialGroup);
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
      group?.draw(signal.value,editable&&Object.hasOwn(QuantDesk.venues,signal.value),initialGroup,hasInterest,false,precise);
      if(group)custom=!precise&&!group.box.hidden&&hasCandles(group.value());
      initialGroup=undefined;
      signal.disabled=sources.length===1;
      const steps=lockedStep?[lockedStep]:custom?[60,300]:local?[10,60,300]:intervals;
      options(sample,steps.map(v=>[String(v),time(v)]),current.sample);
      sample.disabled=!!lockedStep;
      const choices=local||custom?["close"]:["trade","20ms","200ms","close"];
      options(evaluate,choices.map(k=>[code(k),evaluation[k]]),code(current.rate));
      evaluate.disabled=local||custom;
      const modes=remote?["exchange"]:local||custom?["bars"]:["trades","bars"];
      options(matching,modes.map(k=>[k,match[k]]),paperMatch);
      matching.disabled=modes.length===1;
      previous=null;
    }
    return {signal,sample,evaluate,matching,read,reset,draw,group};
  }
  return {priorityList,venues,intervals,time,backfillLabel,controls,clock,frequency,matching,evaluation,match,marketGroup,marketLabel,groupNote,needsInterest,usesInterest,interestNote,strategyMarkets,signalRule,hasCandles,describe};
})();
