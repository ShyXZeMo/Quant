"use strict";

function ruleTiming(){return factorEdit?.timing||(isBandProfile(state.draft)?"close":$("score-entry-clock").value==="close"?"close":"intrabar");}
function ruleFeedKey(){
  return JSON.stringify([state.user?.id,QuantDesk.selected(),$("paper-symbol").value,ruleModel()?.minutes,ruleTiming(),strategyInterest.value()]);
}
// Re-price the edited draft without requesting the same charts or event
// tape again. A stale response must never replace a newer sizing preview.
let estimateTimer,estimateRequest,estimateError="";
function resetEstimate(){
  clearTimeout(estimateTimer);estimateRequest?.abort();estimateRequest=null;
  ruleSpec=null;estimateError="";
}
async function previewBudget(){
  const profile=readDraft();
  if(profile?.projection||!profile?.id||!profile?.name||profile.execution_modules&&!profile.execution_modules.context)return;
  const exchange=QuantDesk.venue(),symbol=$("paper-symbol").value,key=ruleFeedKey();
  estimateRequest?.abort();
  const controller=estimateRequest=new AbortController();
  try{
    const data=await api("/api/terminal/preview",{exchange,symbol,profile},controller);
    if(controller===estimateRequest&&data.symbol===symbol&&key===ruleFeedKey()){
      ruleSpec=data;estimateError="";
    }
  }catch(error){
    if(controller===estimateRequest&&key===ruleFeedKey()){
      ruleSpec=null;estimateError=error.message;
    }
  }finally{
    if(controller===estimateRequest){
      estimateRequest=null;renderRuleFacts();
    }
  }
}
function scheduleEstimate(){
  if(!factorEdit||StrategyComponents.precise())return;
  resetEstimate();
  if($("rule-sizing"))txt("rule-sizing","正在更新开仓试算…");
  if(!ruleTimer)estimateTimer=setTimeout(previewBudget,420);
}
function scheduleRuleFeed(delay=350){
  resetEstimate();
  ruleRequest?.abort();ruleRequest=null;clearTimeout(ruleTimer);ruleTimer=null;ruleStamp=0;ruleValues={};ruleSeries={};ruleQuotes={};ruleSpec=null;ruleErrors="";
  ruleScope=ruleFeedKey();
  if(!state.draft)return;
  renderRuleFacts();ruleTimer=setTimeout(fetchRuleFeed,delay);
}
async function fetchRuleFeed(){
  const m=ruleModel();if(!state.draft)return;
  const key=ruleFeedKey(),ctrl=new AbortController();ruleRequest=ctrl;ruleTimer=null;ruleScope=key;
  const active=()=>m===ruleModel()&&key===ruleFeedKey()&&!ctrl.signal.aborted;
  const symbol=$("paper-symbol").value,interval=m?.minutes===60?"1h":m?.minutes+"m";
  const archive=QuantDesk.archive();
  if(archive&&archive.instrument.symbol!==symbol){
    ruleErrors="所选归档只包含 "+archive.instrument.symbol+"。请切换策略或行情源查看预览。";
    renderRuleFacts();
    return;
  }
  const read=(path,body)=>api(path,body,ctrl);
  const exchange=QuantDesk.venue();
  const series=async unit=>{
    const path="/api/terminal/candles?"+new URLSearchParams({exchange,symbol,interval:unit});
    const page=await read(path);
    if(page.symbol!==symbol||page.network!==QuantDesk.network()||page.stale||!page.bars?.length||!page.as_of||Math.abs((QuantDesk.archive()?.to??Date.now()/1000)-page.as_of)>45)
      throw Error(QuantDesk.label()+" · "+unit+" K 线缺失或过期");
    let bars=page.bars;
    if(bars.length<340&&bars[0]?.ts){
      try{
        const older=await read(path+"&before="+bars[0].ts);
        if(older.symbol===symbol&&older.network===QuantDesk.network()&&older.bars?.at(-1)?.ts<bars[0].ts)bars=[...older.bars,...bars];
      }catch(e){if(!active())return;}
    }
    const res=await read("/api/indicator-series",{indicator_library:m.indicator_library,interval:unit,symbol,exchange,prime:true,...strategyInterest.params(),
      bars:bars.map(b=>[b.ts,b.open,b.high,b.low,b.close,b.volume]),offset:Math.max(0,bars.length-3)});
    if(!active())return;
    const val=i=>Object.fromEntries(m.indicator_library.map(d=>[d.id,res.series[d.id]?.at(i)??null]));
    const forming=page.forming&&res.timestamps.at(-1)===bars.at(-1).ts;
    const closed=val(forming?-2:-1);
    if(unit===interval){
      ruleSeries.prev=ruleSeries.bar=closed;
      ruleSeries.cur=ruleTiming()!=="close"&&forming?val(-1):closed;
      if(ruleTiming()==="close"||!forming)ruleSeries.prev=val(forming?-3:-2);
      ruleStamp=page.as_of;
      ruleSeries.interestNote=QuantExecution.interestNote(res.open_interest_coverage);
    }
    if(unit==="1h")ruleSeries.hour=closed;
    for(const [minutes,u] of Object.entries(minuteUnits))if(u===unit)ruleSeries["m"+minutes]=closed;
  };
  const quote=read("/api/overview?"+new URLSearchParams({exchange,symbol})).then(({market})=>{
    if(active()&&market?.network===QuantDesk.network()&&market.symbol===symbol&&!market.stale)ruleQuotes={...market.quote,instrument:market.instrument,step:market.interval_secs};
  });
  const requests=[quote];
  if(m?.events&&state.eventFeatures&&!m.events.archive){
    const config=m.events,key=JSON.stringify(config);
    requests.push(read("/api/event-study",{events:config,preview:true}).then(r=>{
      if(active()&&config===m.events&&key===JSON.stringify(config))eventSnapshot={...r,config,key};
    }));
  }
  if(m?.indicator_library.length){
    const units=new Set([interval]);
    if(factorEdit){
      if(ruleTerms(m).some(([,formula])=>/\bhour\./i.test(formula)))units.add("1h");
      for(const clock of Object.keys(ruleClocks(m))){
        const unit=minuteUnits[clock.slice(1)];
        if(unit&&units.size<6)units.add(unit);
      }
    }
    for(const unit of units)requests.push(series(unit));
  }
  if(factorEdit||decisionEdit)requests.push(previewBudget());
  const results=await Promise.allSettled(requests);
  if(!active()){if(ruleRequest===ctrl)ruleRequest=null;return;}
  ruleErrors=results.filter(r=>r.status==="rejected").map(r=>r.reason.message).join(" · ");
  ruleRequest=null;renderRuleFacts();
}
// Read-only expression preview. This parser never invokes JavaScript in user formulas.
function ruleEvaluate(source,values){
  if(typeof source!=="string"||source.length>512)throw Error("公式长度须为 1–512 个字符");
  const tokens=source.match(/(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?|[a-zA-Z_]\w*(?:\.\w+)?|<=|>=|==|!=|&&|\|\||[^\s]/g)||[];
  let pos=0,budget=96;
  const prec={"||":1,"&&":2,"==":3,"!=":3,">":3,"<":3,">=":3,"<=":3,"+":4,"-":4,"*":5,"/":5,"%":5,"^":6};
  const mod=(a,b)=>((a%b)+b)%b;
  const fns={
    MIN:Math.min,MAX:Math.max,ABS:Math.abs,NEG:a=>-a,IF:(a,b,c)=>a?b:c,
    SQRT:Math.sqrt,LN:Math.log,EXP:Math.exp,FLOOR:Math.floor,CEIL:Math.ceil,
    SIGN:Math.sign,ROUND:a=>Math.sign(a)*Math.round(Math.abs(a)),POW:Math.pow,MOD:(a,b)=>a%b,
    TANH:Math.tanh,SOFTSIGN:a=>a/(1+Math.abs(a)),CLAMP:(a,b,c)=>b>c?NaN:Math.max(b,Math.min(c,a)),
    AND:(a,b)=>+(!!a&&!!b),OR:(a,b)=>+(!!a||!!b),NOT:a=>+!a,ISNA:a=>+!Number.isFinite(a),
    NZ:(a,b)=>Number.isFinite(a)?a:b,COALESCE:(a,b)=>Number.isFinite(a)?a:b,
    HOUR:a=>mod(Math.floor(a/3600),24),MINUTE:a=>mod(Math.floor(a/60),60),WEEKDAY:a=>mod(Math.floor(a/86400)+3,7)+1
  };
  function need(t){if(tokens[pos++]!==t)throw Error("请检查括号或参数");}
  function parse(min=1,depth=0){
    if(depth>=24||--budget<0)throw Error("公式层级或长度超限");
    const t=tokens[pos++],fn=t?.toUpperCase(),next=p=>parse(p,depth+1);
    let v;
    if(t==="("){v=next(1);need(")");}
    else if(["+","-","!"].includes(t)){
      const n=next(6);
      v=!Number.isFinite(n)?NaN:t==="!"?+!n:t==="-"?-n:n;
    }else if(tokens[pos]==="("&&Object.hasOwn(fns,fn)){
      const args=[];
      need("(");
      for(let i=0;i<fns[fn].length;i++){if(i)need(",");args.push(next(1));}
      need(")");
      const ok=["ISNA","NZ","COALESCE"].includes(fn)||(fn==="IF"?Number.isFinite(args[0]):args.every(Number.isFinite));
      v=ok?fns[fn](...args):NaN;
    }else if(numeric(t))v=Number(t);
    else{
      const field=Object.keys(values).find(k=>k.toUpperCase()===fn);
      if(field!==undefined)v=numeric(values[field])?Number(values[field]):NaN;
      else if(typeof t==="string"&&/^m[0-9]+\.\w+$/i.test(t)&&Number(t.split(".")[0].slice(1))>=1&&Number(t.split(".")[0].slice(1))<=10080&&
        ruleModel()?.indicator_library.some(d=>d.id.toLowerCase()===t.split(".")[1].toLowerCase()))v=NaN;
      else throw Error("未知引用 "+(t||"或缺少参数"));
    }
    let comparison=false;
    while(Object.hasOwn(prec,tokens[pos])&&prec[tokens[pos]]>=min){
      const op=tokens[pos++];
      if(comparison&&prec[op]===3)throw Error("请将连续比较拆成多个条件");
      comparison=prec[op]===3;
      const b=next(prec[op]+(op==="^"?0:1));
      if(!Number.isFinite(v)||!Number.isFinite(b)){v=NaN;continue;}
      v=({"+":v+b,"-":v-b,"*":v*b,"/":v/b,"%":v%b,"^":v**b,"&&":+(!!v&&!!b),"||":+(!!v||!!b),"<":+(v<b),">":+(v>b),"<=":+(v<=b),">=":+(v>=b),"==":+(v===b),"!=":+(v!==b)})[op];
    }
    return Number.isFinite(v)?v:NaN;
  }
  const value=parse();if(pos!==tokens.length)throw Error("请检查运算符");
  return Number.isFinite(value)?value:null;
}
function renderRuleFacts(){
  const m=factorEdit||{...decisionEdit,contract:$("paper-symbol").value};
  if(!$("rule-gate"))return;
  const now=QuantDesk.archive()?.to??Date.now()/1000;
  const fresh=(stamp,age=45)=>numeric(stamp)&&Math.abs(now-stamp)<=age;
  const match=ruleScope===ruleFeedKey();
  const q=match&&fresh(ruleQuotes.ts,(ruleQuotes.step||300)+45)?ruleQuotes:{};
  const limit=match&&fresh(ruleSpec?.ts,(QuantDesk.archive()?.interval_secs||60)+45)?ruleSpec:null;
  const contract=limit?.instrument||q.instrument;
  const gate=$("rule-gate");gate.replaceChildren();
  function line(k,v){const wrap=el("div");wrap.append(el("dt",k),el("dd",v));gate.append(wrap);}
  line(QuantDesk.label()+" · "+QuantDesk.platform(contract?.exchange||QuantDesk.venue()),q.ts?checkedTime(q.ts):"等待报价");
  line("最新价 / 标记价",quoteFmt(q.last)+" / "+quoteFmt(q.mark_price));
  line("合约步长",contract?quoteFmt(contract.lot_size*contract.contract_size)+" "+m.contract.split("_")[0]+" / 手":"—");
  line("最小价差",contract?quoteFmt(contract.tick_size)+" USDT":"—");
  if(numeric(q.funding_rate))line("当前资金费率",fmt(100*q.funding_rate,5)+"%");
  if(!ruleModel()){
    txt("rule-feed-state",ruleErrors||(q.ts?"行情已更新":ruleRequest?"正在读取行情…":"等待行情"));
    return;
  }
  if(limit){
    line("期初权益 / 杠杆",fmt(limit.capital,6)+" USDT / "+limit.leverage+"×");
    line("单边手续费",fmt(100*limit.fee,5)+"%");
    line("试算基准价",quoteFmt(limit.price)+" · "+checkedTime(limit.ts));
  }
  const ready=match&&fresh(ruleStamp);
  const updated=["已收盘行情",checkedTime(ruleStamp),ruleSeries.interestNote].filter(Boolean).join(" · ");
  txt("rule-feed-state",ruleErrors||(ready?updated:ruleRequest||ruleTimer?"正在读取行情…":limit?"收盘试算 · "+checkedTime(limit.ts):"等待行情"));
  ruleValues=Object.fromEntries(Object.keys(stateNames).map(k=>[k,null]));
  ruleValues.price=limit?.price??q.last;ruleValues.mark=q.mark_price??ruleValues.price;ruleValues.equity=limit?.capital;
  ruleValues.principal=limit?.capital;ruleValues.leverage=limit?.leverage;
  ruleValues.lot_size=contract?contract.lot_size*contract.contract_size:null;
  if(m.events){
    const observation=eventVerdict(m.events);
    for(const key of Object.keys(eventLabels))ruleValues[key]=observation[key]??null;
    if($("event-current"))$("event-current").dataset.blocked=String(observation.blocked);
    txt("event-current",m.events.archive?"历史文件 · 仅限回测":observation.status==="unavailable"?"此时点无完整事件覆盖，仅支持覆盖区间内的固定回测":
      observation.status==="incomplete"?"事件缺少必要数据 · 暂停新增仓位":
      "方向 "+quoteFmt(observation.event_score)+"　风险 "+quoteFmt(observation.event_risk)+"　可信度 "+quoteFmt(observation.event_confidence)+"%　有效 "+observation.event_count+" 条"+(observation.blocked?" · 暂停新增仓位":""));
  }
  if(decisionEdit||m.scores){
    for(const k of Object.keys(scoreVariables))if(decisionEdit||SignalLayers.active(m,k))ruleValues[k]=limit?.[k]??null;
  }
  for(const clock of Object.keys(ruleClocks(m)))for(const d of m.indicator_library)
    ruleValues[clock+"."+d.id]=ready?ruleSeries[clock]?.[d.id]??null:null;
  for(const meta of all("[data-factor-meta]")){
    const id=meta.dataset.factorMeta;
    meta.textContent="采样 "+quoteFmt(ruleValues["cur."+id])+" · 收盘 "+quoteFmt(ruleValues["prev."+id])+" · 引用 "+(factorRefs(id).join("、")||"暂无");
  }
  for(const node of all("[data-rule-value]")){
    try{
      const form=node._source(),v=ruleEvaluate(form,ruleValues);
      const refs=[...new Set(form.match(/\b(?:cur|prev|bar|hour|m[0-9]+)\.\w+/g)||[])];
      node.textContent=[...refs.map(id=>id+" "+quoteFmt(ruleValues[id])),v===null?"等待行情或持仓数据":"当前值 "+quoteFmt(v)].join(" · ");
    }catch(e){node.textContent=e.message;}
  }
  for(const term of all(".signal-item"))term._refresh(ruleValues);
  for(const sub of all(".signal-group.subgroup"))sub._summary();
  updateEntryPreview();
  for(const node of all("[data-verdict]")){
    const g=node._group;
    const summarize=ctx=>{
      if(!g.rows.length)return "";
      const v=previewGroup(g,ctx);
      if(v.missing)return "待取得完整数据";
      return (v.ok?"通过":"未通过")+(g.mode==="score"?" · 加权平均 "+fmt(v.score,4):" · 满足 "+v.matched+" / "+g.rows.length+" 项");
    };
    const split=node.dataset.verdict==="market"&&groupLeaves(g).some(t=>/\bside\b/.test(t.formula));
    const outcome=split?"做多 "+summarize({...ruleValues,side:1})+" · 做空 "+summarize({...ruleValues,side:-1}):summarize(ruleValues);
    node.textContent=outcome;
    node.dataset.fact=outcome.startsWith("通过")?"pass":outcome.startsWith("未通过")?"fail":"pending";
  }
  if(factorEdit&&$("rule-sizing"))txt("rule-sizing",openingEstimate(limit,estimateError||ruleErrors));
}

function renderFactorSummary(){
  const m=factorEdit;if(!m)return;
  const draft=readFactorDraft(),sizing=activeSizing(),staged=!!draft.execution_modules;
  const r=m.risk,history=m.replay,review=$("strategy-review"),issues=ruleIssues(draft.rules,draft.execution_modules);
  renderPositionWorkspace(draft);
  renderStrategyProgress($("p-name").value.trim()||"未命名策略",[
    m.contract+" · "+m.minutes+" 分钟",m.indicator_library.length+" 个因子 · "+m.groups.market.rows.length+" 项过滤",
    "多 "+m.groups.long.rows.length+" 项 · 空 "+m.groups.short.rows.length+" 项",
    draft.projection?"分批预算 · "+draft.projection.context.leverage+"×":sizing.method.title+" · "+(m.leverage||"—")+"×","复核与运行"],new Set(issues.length?["strategy-step-5"]:[]));
  review.replaceChildren();review.dataset.factorSummary="true";
  const lines=[
    ["数据输入",QuantDesk.platform(QuantDesk.venue())+" · "+m.contract+" · "+m.minutes+" 分钟 · "+(m.timing==="close"?"收盘":"盘中采样")],
    ["市场状态",m.indicator_library.length+" 个因子 · "+(groupSummary(m.groups.market))],
    ["开仓信号",Object.entries(groupNames).slice(1,3).map(([k,name])=>name+" "+groupSummary(m.groups[k])).join(" · ")],
    ["仓位与退出",PositionSizing.routeTitle(state.sizing)+" · "+(sizing.shared?"":sizing.method.title+" · ")+(staged?positionDescription(positionFor(draft)):m.leverage+"× 目标 · "+(m.hedge?"双向":"单向")+" · 加仓上限 "+m.max_adds+" · "+(draft.rules.sizing?PositionSizing.describe(draft.rules.sizing):"可开数量的 "+r.size+"%")+" · "+r.tighten.length+" 个收紧阶段"+
      (r.trailing?" · 净浮盈 "+r.activation+"% 激活，回吐 "+r.giveback+"%":" · 跟踪关闭")+" · 多仓止损 "+r.stop_long+"% · 空仓止损 "+r.stop_short+"% · 平多 "+groupSummary(m.groups.exit_long)+" · 平空 "+groupSummary(m.groups.exit_short))],
    ["历史假设","单边费 "+history.fee_per_side_pct+"% · 单边滑点 "+
      history.slippage_per_side_pct+"% · 点差 "+history.spread_full_pct+"% · 维持保证金率 "+history.maintenance_pct+"% · 历史资金费"],
    ["版本","策略库 v"+state.profiles.revision+" · "+(state.dirty?"当前修改未保存":"已保存")+" · 运行任务保持原版本"]
  ];
  if(staged){
    if(draft.execution_modules.context?.scene)lines[1][1]+=" · "+$("formula-scene").value+" · "+sceneDirectionSummary({directions:readScoreDirections()});
  }else if(m.execution)lines.splice(-1,0,["执行选项",Object.keys(m.execution).map(k=>k==="wick_cooldown_bars"?
    "异常影线后额外禁入 "+m.execution[k]+" 根 5 分钟线":executionLabels[k]).join(" · ")]);
  if(draft.projection){
    const {context:x,allocation:a,risk:r,costs}=draft.projection;
    lines[0][1]=x.contract+" · 成交跟随账户 · "+m.minutes+" 分钟 · "+x.interval+" 秒";
    lines[3][1]=(m.hedge?"双向共享预算":"单向持仓")+" · "+x.leverage+"× · "+QuantPrincipal.label(draft.projection)+" · 首仓 "+a.pilot+"% · "+(a.deep_pullback?"两次":"一次")+"追加 · 止损 "+r.stop_atr+" ATR";
    lines[4][1]=QuantDesk.platform(x.venue)+" · "+draft.projection.dataset+" · 单边费 "+costs.simulation.fee_bps+" bp · 逐笔撮合";
    lines.splice(4,0,["日内限制",r.daily_losses?"亏损 "+r.daily_losses+" 次":"关闭"]);
  }else lines.splice(4,0,["暂停与预警",performanceSummary(draft)]);
  if(draft.data_sources)lines[0][1]+=" · "+QuantExecution.describe(draft,"账户",QuantExecution.usesInterest(draft));
  lines.forEach(([title,text],index)=>{
    const row=el("div"),dt=el("dt",title);
    if(index<4)dt.append(ruleButton("修改",()=>setStrategyStep(index+1,true)));
    row.append(dt,el("dd",text));review.append(row);
  });
  if(staged)appendExecutionReview(review);
  txt("factor-replay-note",issues[0]||"按所选月份打开回测，使用策略成本参数。可在回测页核对和修改采样周期。盘中采样频率会影响信号时点。");
  if(ruleScope!==ruleFeedKey())scheduleRuleFeed();
  renderRuleFacts();
}
function syncFormulaScenes(model,selected=$("formula-scene").value){
  const node=$("formula-scene"),items=model.indicator_library;
  const key=JSON.stringify(items.map(x=>[x.id,x.name]));
  if(key!==node.dataset.options){
    node.dataset.options=key;
    node.replaceChildren(new Option("不区分场景",""),...items.map(x=>new Option(x.name+" · "+x.id,x.id)));
  }
  if(selected&&!items.some(x=>x.id===selected)&&!Array.from(node.options).some(x=>x.value===selected))
    node.append(new Option("已移除 · "+selected,selected));
  node.value=selected;
  $("scene-direction-rows").hidden=!selected;
  txt("scene-direction-note","选用带正负号的指标。正数为上涨，负数为下跌，零为震荡。数据缺失时暂停开仓和追加。");
}
function factorControls(){
  const locked=state.readOnly||!!state.profileBusy||!state.csrf;
  strategyInterest.draw("strategy",true,undefined,QuantExecution.usesInterest(state.draft,factorEdit),locked,StrategyComponents.precise());
  $("scene-directions").hidden=!modulesOn();
  if(modulesOn()){
    syncFormulaScenes(factorEdit);
    updateSceneForms(locked,false);
  }
  $("p-id").readOnly=!state.isNew;$("p-id").disabled=$("p-name").disabled=locked;
  for(const field of all("[data-factor-step]"))field.disabled=locked;
  strategyLaunchControls(false,locked);
  $("save-profile").disabled=locked||!state.dirty||!!state.profileConflict;
  $("strategy-backtest").disabled=locked||!state.researchPortal||!state.user?.id;
  txt("save-profile","保存到策略库");
  txt("strategy-backtest","回测当前参数 ↗");
  $("new-profile").disabled=$("copy-profile").disabled=locked;
  $("factor-revert").hidden=!state.dirty||state.isNew;$("factor-revert").disabled=locked;
  txt("edit-state",state.profileConflict?"版本已变更":state.isNew?"新策略 · 未保存":state.dirty?"有未保存修改":"已保存");
  if(state.profileConflict)a3Message("此策略已被其他页面更新。请复制保留修改，或重新选择已保存版本。",true);
  renderDeleteControl();window.refreshStrategyExchange?.();renderStrategySummary();
  renderModules(locked);
  dateReplayControl(locked);
  if(modulesOn()){
    const draft=readDraft();txt("strategy-backtest","回测当前参数");
    $("strategy-backtest").disabled=locked||!!moduleIssue(draft);
  }
}
function selectFactorEditor(rules){
  const on=!!rules;
  $("scene-directions").hidden=false;
  $("factor-news-note").hidden=!on;
  eventSnapshot=null;$("event-validation").hidden=true;$("event-validation").open=false;$("event-validation").replaceChildren();
  factorEdit=on?cloneRules(rules):null;
  if(on&&["ratio","expression"].includes(rules.sizing?.method)){
    const s=rules.sizing;
    factorEdit.risk.size=s.method==="expression"?s.expression:String(s.pct);
    state.sizing[s.method]=factorEdit.risk.size;
  }
  const p=state.draft;
  decisionEdit=!on&&p&&p.id!=="baseline"&&!p.demo_atr?cloneRules(p.decision_rules||defaultDecisions(p)):null;
  for(const group of all("#strategy-config-panel .standard-fields"))group.disabled=group.hidden=on;
  for(const group of all("[data-factor-step]")){group.hidden=!on;if(!on)group.replaceChildren();}
  $("factor-tools").hidden=$("factor-replay-note").hidden=!on;
  if(!ruleModel())for(const field of all("[data-factor-step]")){field.hidden=true;field.replaceChildren();}
  $("profile-message").removeAttribute("data-error");$("strategy-review").removeAttribute("data-factor-summary");
  if(on){
    for(const id of ["score-legacy-migration","strategy-review-overlap",
                     "duplicate-filter-actions","combo-bt-note","open-strategy-overlaps"])$(id).hidden=true;
  }
  StrategyComponents.load(p);
  if(ruleModel())renderRules();
  syncWorkTabs();scheduleRuleFeed(0);
}
