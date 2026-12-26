"use strict";

// Existing reports remain selectable even when their original profile has
// changed. New reports always pin the current saved library revision.
const QuantBasis = (()=>{
  const get=id=>$("batch-"+id);
  const selector=get("strategy"), reports=get("profile"), symbol=get("symbol");
  const platform=get("platform"), days=get("days"), create=get("create");
  let model, initial, onChange;
  const profile=()=>model.profiles.find(p=>p.id===selector.value);
  const stamp=t=>new Date(t*1000).toISOString().slice(0,16);
  function populate(id,preferCurrent=false){
    const rows=model.reports.filter(r=>r.profile_id===selector.value);
    reports.replaceChildren();
    const p=profile(),saved=rows.find(r=>r.id===id);
    if(p)reports.add(new Option("直接运行 · 当前策略","direct"));
    if(id&&model.directRuns?.some(r=>r.id===id))reports.add(new Option("继续运行 · 原任务参数",id));
    for(const r of rows){
      const title=[QuantDesk.platform(r.exchange),r.symbol,QuantEvidence.source(r.source),r.end.slice(0,10),r.id.slice(0,6)].join(" · ");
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
    if(retry){
      get("signal").value=r.result?.signal_source||"account";
      for(const [key,value] of [["sample",r.sample_seconds],["evaluation",r.evaluation_ms]]){
        const input=get(key);
        if(Array.from(input.options).some(o=>o.value===String(value)))input.value=String(value);
      }
    }
    populate(jobId,retry);
  }
  function describe(row,preview){
    const archive=QuantDesk.archive(),p=profile();
    const direct=reports.value==="direct",resume=!direct&&!!row?.direct;
    const fresh=reports.value===""&&!!p;
    const precise=direct&&p?.projection?.context;
    get("sample-row").hidden=!direct;
    const step=get("sample");
    if(precise){step.dataset.fixed="true";step.value=String(precise.interval);}
    else if(step.dataset.fixed){delete step.dataset.fixed;step.value="60";}
    step.disabled=!!precise;
    step.querySelector('[value="10"]').textContent=precise?"10 秒 · 逐笔":"10 秒 · Gate";
    get("signal-row").hidden=!precise;
    if(precise)get("signal").options[1].textContent="策略原始行情 · "+QuantDesk.platform(precise.venue);
    get("evaluation-row").hidden=!direct||!preview?.evaluation_ms;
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
    if(direct)get("description").textContent=(get("mode").value!=="paper"||QuantDesk.selected()!=="sample"?"公开行情":"示例行情")+" · 从启动时刻跟随各账户平台的新行情";
    if(precise)get("description").textContent=[get("signal").value==="account"?"按各账户平台取价":"原始信号 · "+QuantDesk.platform(precise.venue),p.rules.hedge?"双向共享预算":"单向持仓",precise.interval+" 秒实时信号",get("mode").value==="paper"?"逐笔模拟成交":"以交易所回执结算"].join(" · ");
    if(direct&&preview?.evaluation_ms)get("description").textContent+=get("evaluation").value==="20"?" · 高频仅在有新成交时评估，历史 K 线无法复现逐笔信号":" · 有新成交时评估";
    if(resume)get("description").textContent=row.symbol+" · "+QuantDesk.platform(row.exchange)+" · 沿用原任务参数";
    if(fresh){
      const step=archive?.interval_secs||60;
      get("description").textContent=QuantDesk.label()+" · "+step+" 秒采样 · "+(state.profiles.revision?"策略库版本 v"+state.profiles.revision:"内置策略")+"。先生成回测，再为每户设置资金和杠杆。";
    }
    link();
  }
  function link(){
    const params=new URLSearchParams({profile:selector.value,symbol:symbol.value,exchange:platform.value});
    const original=model.reports.some(r=>r.id===reports.value);
    get("study").href=original?"/research/#job="+reports.value:"/research/#"+params;
    get("study").textContent=original?"打开回测报告 ↗":"自定义回测区间 ↗";
  }
  function period(days,step){
    const a=QuantDesk.archive(),unit=Math.max(60,step);
    const end=Math.floor((a?.to??(Date.now()/1000-10))/unit)*unit;
    const from=Math.max(end-days*86400,a?Math.ceil((a.from-step)/unit)*unit:0);
    if(from>=end)throw Error("当前归档不足一个完整的回测区间。");
    return {start:stamp(from),end:stamp(end),sample_seconds:step,prefer_existing:true};
  }
  function request(){
    return {symbol:symbol.value,exchange:platform.value,strategy_id:selector.value,
      revision:state.profiles.revision,...period(Number(days.value),QuantDesk.archive()?.interval_secs||60)};
  }
  async function recent(job){
    const {exchange,symbol,source,profile,research_settings,sample_seconds}=job;
    if(source!==QuantDesk.selected())throw Error("请先切换为该报告的行情源。");
    // The saved library may have changed since the account started. Always
    // replay its immutable profile and account overrides, never the active tab.
    return QuantDesk.read("backtest",{exchange,symbol,profile,research_settings,...period(1,sample_seconds)});
  }
  function direct(){
    const m=profile()?.projection?.context;
    if(m)return {strategy_id:selector.value,revision:state.profiles.revision,symbol:m.contract,
      sample_seconds:m.interval,source:"public",signal_source:get("signal").value};
    return {strategy_id:selector.value,revision:state.profiles.revision,symbol:symbol.value,
      evaluation_ms:Number(get("evaluation").value),
      sample_seconds:Number(get("sample").value),source:get("mode").value==="paper"&&QuantDesk.selected()==="sample"?"sample":"public"};
  }
  selector.onchange=()=>{get("signal").value="account";populate();};
  get("signal").onchange=()=>onChange();
  get("sample").onchange=()=>onChange();
  get("evaluation").onchange=()=>onChange();
  reports.onchange=()=>onChange();
  symbol.oninput=()=>{symbol.value=symbol.value.toUpperCase();link();};
  symbol.onchange=()=>{if(reports.value==="direct")onChange();};
  platform.onchange=link;
  return {setup,describe,request,populate,recent,profile,direct};
})();
