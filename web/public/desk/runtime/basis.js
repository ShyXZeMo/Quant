"use strict";

// Existing reports remain selectable even when their original profile has
// changed. New reports always pin the current saved library revision.
const QuantBasis = (()=>{
  const get=id=>$("batch-"+id);
  const selector=get("strategy"), reports=get("profile"), symbol=get("symbol");
  const platform=get("platform"), days=get("days"), create=get("create");
  let model, initial, onChange;
  const execution=QuantExecution.controls("batch");
  const usesInterest=()=>QuantExecution.usesInterest(profile());
  const publicOnly=()=>usesInterest()||!!profile()?.data_sources;
  const useSample=p=>get("mode").value==="paper"&&!p?.projection&&!p?.data_sources&&!QuantExecution.needsInterest(QuantExecution.signalRule(p))&&QuantDesk.selected()==="sample";
  function defaults(saved){
    const p=profile();
    execution.reset(p,saved,saved?.source==="sample"||!saved&&useSample(p)?"sample":undefined);
  }
  function runtime(p){
    const configured=!!p?.data_sources?.price||QuantExecution.hasCandles(p);
    const choices=[["account",configured?"使用策略行情配置":"跟随执行账户"],...(configured?[]:QuantExecution.venues)];
    if(useSample(p))choices.unshift(["sample","示例行情"]);
    if(p?.projection&&!configured)choices.push(["strategy","模型原始行情 · "+QuantDesk.platform(p.projection.context.venue)]);
    execution.draw(choices,get("mode").value!=="paper");
  }
  const profile=()=>model.profiles.find(p=>p.id===selector.value);
  const stamp=t=>new Date(t*1000).toISOString().slice(0,16);
  function populate(id,preferCurrent=false){
    const rows=model.reports.filter(r=>r.profile_id===selector.value);
    reports.replaceChildren();
    const p=profile(),saved=rows.find(r=>r.id===id);
    if(p)reports.add(new Option("直接运行 · 当前策略","direct"));
    if(id&&model.directRuns?.some(r=>r.id===id))reports.add(new Option("继续运行 · 原任务参数",id));
    for(const r of rows){
      const title=[QuantDesk.platform(r.exchange)+QuantExecution.groupNote(r),r.symbol,QuantEvidence.source(r.source),r.end.slice(0,10),r.id.slice(0,6)].join(" · ");
      reports.add(new Option((r.matches_current?"回测 · ":"历史快照 · ")+title,r.id));
    }
    if(p&&!p.projection)reports.add(new Option("＋ 另做一次回测",""));
    reports.value=preferCurrent&&p?"direct":saved?.id||Array.from(reports.options).find(o=>o.value===id)?.value||(p?"direct":rows[0]?.id||"");
    onChange();
  }
  function setup(m,account,jobId,changed){
    model=m;initial=account;onChange=changed;
    symbol.dataset.strategy="";
    get("signal").value="account";
    const all=new Map(model.profiles.map(p=>[p.id,p.name]));
    for(const r of [...model.reports,...model.directRuns])if(!all.has(r.profile_id))all.set(r.profile_id,r.name+" · 历史版本");
    selector.replaceChildren();
    for(const [id,name] of all)selector.add(new Option(name,id));
    const r=[...model.reports,...(model.directRuns||[])].find(r=>r.id===jobId);
    const id=r?.profile_id||m.profile?.id;
    if(all.has(id)&&(r||model.profiles.some(p=>p.id===id)))selector.value=id;
    // Remote retries get a new task. Let edits to the saved strategy take
    // effect, leaving the old snapshot available for explicit selection.
    const retry=r?.direct&&m.task?.remote&&m.task.state==="failed"&&m.task.job_id===jobId;
    defaults(retry?r:null);
    populate(jobId,retry);
  }
  function describe(row,preview){
    const archive=publicOnly()?null:QuantDesk.archive(),p=profile();
    const direct=reports.value==="direct",resume=!direct&&!!row?.direct;
    const fresh=reports.value===""&&!!p;
    const precise=direct&&p?.projection?.context;
    get("clock").hidden=!direct;
    if(direct)runtime(p);
    get("follow-row").hidden=direct||resume||fresh||get("mode").value!=="paper";
    get("links").hidden=direct||resume;
    create.hidden=!fresh;
    get("submit").hidden=fresh;
    get("accounts-heading").parentNode.hidden=fresh;
    get("risk").hidden=fresh;
    get("add-account").hidden=fresh||resume;
    get("days-row").hidden=get("platform-row").hidden=!fresh;
    platform.disabled=!!archive;
    platform.value=archive?.instrument.exchange||row?.exchange||initial?.exchange||QuantDesk.venue();
    const contract=p?.projection?.context?.contract||p?.rules?.contract||p?.execution_modules?.context?.contract;
    const preset=contract||(model.profile?.id===selector.value?model.symbol:null)||state.profiles?.paper_symbol||"ETH_USDT";
    if(!direct||symbol.dataset.strategy!==selector.value||contract)symbol.value=row?.symbol||(!direct&&archive?.instrument.symbol)||preset;
    symbol.dataset.strategy=direct?selector.value:"";
    symbol.readOnly=!(fresh||direct)||(!direct&&!!archive)||!!contract;
    if(row&&!direct&&!resume&&!row.matches_current){
      get("description").textContent+=" · 历史快照";
    }
    if(direct){
      const clock=execution.read(),region=execution.signal.value;
      const market=region==="account"?(p?.data_sources?"策略行情":"公开行情 · 跟随账户"):region==="sample"?"示例行情":
        region==="strategy"?"原始信号 · "+QuantDesk.platform(precise.venue):"信号 · "+QuantDesk.platform(region);
      const title=clock.evaluation==="close"?"采样收盘评估":clock.evaluation==="trade"?"每笔行情评估":"新成交最快每 "+QuantExecution.evaluation[clock.evaluation]+"评估";
      const mode=get("mode").value!=="paper"?"交易所回执":clock.matching==="trades"?"逐笔模拟成交":"K 线模拟成交";
      const timing=preview?.timing==="close"&&clock.evaluation!=="close"?"入场仍按策略收盘确认":"";
      const source=region==="account"?"账户":QuantDesk.platform(region==="strategy"?precise.venue:region);
      const interest=usesInterest()||p?.data_sources?QuantExecution.describe(p,source,usesInterest(),"账户"):"";
      get("description").textContent=[market,interest,p?.rules?.hedge?"双向共享预算":"",title,mode,timing].filter(Boolean).join(" · ");
    }
    if(resume)get("description").textContent=row.symbol+" · "+QuantDesk.platform(row.exchange)+" · 沿用原任务参数";
    link();
  }
  function link(){
    if(reports.value===""&&profile()){
      const oi=publicOnly(),step=oi?60:QuantDesk.archive()?.interval_secs||60;
      const feed=oi?"公开行情 · "+QuantExecution.describe(profile(),QuantDesk.platform(platform.value),usesInterest()):QuantDesk.label();
      get("description").textContent=feed+" · "+step+" 秒采样 · "+(state.profiles.revision?"策略库版本 v"+state.profiles.revision:"内置策略")+"。先生成回测，再为每户设置资金和杠杆。";
    }
    const params=new URLSearchParams({profile:selector.value,symbol:symbol.value,exchange:platform.value});
    const original=model.reports.some(r=>r.id===reports.value);
    get("study").href=original?"/research/#job="+reports.value:"/research/#"+params;
    get("study").textContent=original?"打开回测报告 ↗":"自定义回测区间 ↗";
  }
  function period(days,step,a=QuantDesk.archive()){
    const unit=Math.max(60,step);
    const end=Math.floor((a?.to??(Date.now()/1000-10))/unit)*unit;
    const from=Math.max(end-days*86400,a?Math.ceil((a.from-step)/unit)*unit:0);
    if(from>=end)throw Error("当前归档不足一个完整的回测区间。");
    return {start:stamp(from),end:stamp(end),sample_seconds:step,prefer_existing:true};
  }
  function request(){
    const oi=publicOnly(),archive=oi?null:QuantDesk.archive();
    return {symbol:symbol.value,exchange:platform.value,strategy_id:selector.value,
      ...(oi?{signal_source:platform.value}:{}),
      revision:state.profiles.revision,...period(Number(days.value),archive?.interval_secs||60,archive)};
  }
  async function recent(job){
    const {exchange,symbol,source,profile,research_settings,sample_seconds,runtime}=job;
    if(source!==QuantDesk.selected())throw Error("请先切换为该报告的行情源。");
    // The saved library may have changed since the account started. Always
    // replay its immutable profile and account overrides, never the active tab.
    const selection=QuantExecution.strategyMarkets(job.data_sources||job.aggregate_exchanges?job:job.result);
    return QuantDesk.read("backtest",{exchange,symbol,profile,research_settings,runtime,...(Object.keys(selection).length?selection:{data_sources:{}}),...period(1,sample_seconds)});
  }
  function direct(){
    const selected=execution.signal.value;
    return {strategy_id:selector.value,revision:state.profiles.revision,symbol:symbol.value,
      source:selected==="sample"?"sample":"public",signal_source:selected==="sample"?"account":selected,
      sample_seconds:Number(execution.sample.value),runtime:execution.read()};
  }
  selector.onchange=()=>{defaults();populate();};
  for(const id of ["signal","sample","evaluation","matching"])get(id).onchange=()=>onChange(true);
  reports.onchange=()=>onChange();
  symbol.oninput=()=>{symbol.value=symbol.value.toUpperCase();link();};
  symbol.onchange=()=>{if(reports.value==="direct")onChange();};
  platform.onchange=link;
  return {setup,describe,request,populate,recent,profile,direct};
})();
