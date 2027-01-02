"use strict";

function newRules(){
  const group=(...items)=>({mode:"all",threshold:1,rows:items.map(formula=>({formula,weight:1}))});
  return {
    format:"gatequant.factors.v1",contract:state.symbol||"ETH_USDT",minutes:15,timing:"close",first:true,
    hedge:false,max_adds:0,leverage:1,warmup:0,clean_warmup:0,
    indicator_library:[{id:"trend",name:"均线方向",expression:"close - EMA(close, 20)",pane:"separate"}],
    groups:{market:group(),long:group("cur.trend > 0"),short:group("cur.trend < 0"),exit_long:group(),exit_short:group()},
    risk:{size:"0.5",stop_long:"2",stop_short:"2",tighten:[],trailing:false,activation:"2",giveback:"50",wick:"0"},
    replay:{capital_usdt:10,fee_per_side_pct:0.075,slippage_per_side_pct:0.02,spread_full_pct:0.02,maintenance_pct:0.3}
  };
}
function normalizedLibrary(registry){
  const current=registry.factor_profiles||[];
  const earlier=(registry.a3_profiles||[]).filter(x=>!current.some(y=>y.id===x.id));
  return [...current,...earlier.map(({id,name,a3})=>({id,name,rules:fromA3(a3)}))];
}
const groupNames={market:"市场过滤",long:"做多入场",short:"做空入场",exit_long:"多仓退出",exit_short:"空仓退出"};
const clockNames={cur:"信号时点",prev:"上根收盘",bar:"过滤后收盘",hour:"已收盘 1 小时"};
const minuteUnits={1:"1m",3:"3m",5:"5m",15:"15m",30:"30m",60:"1h",120:"2h",240:"4h",360:"6h",480:"8h",720:"12h",1440:"1d",10080:"1w"};
function ruleClocks(m){
  const names={...clockNames};
  if(!m?.risk)return names;
  for(const [,formula] of ruleTerms(m)){
    for(const [,value] of formula.matchAll(/\bm(\d{1,5})\.\w+/gi)){
      if(Number(value)>0&&Number(value)<=10080)names["m"+value]="已收盘 "+value+" 分钟";
    }
  }
  return names;
}
const stateNames={price:"成交价",mark:"标记价",entry:"入场价",gain:"有利价差 %",age:"持仓小时",net:"净浮盈 USDT",peak:"峰值 USDT",
  side:"方向 ±1",equity:"权益 USDT",principal:"初始分配本金",leverage:"杠杆",lot_size:"每手数量",capacity:"可开数量 · 币",adds:"已加仓次数",deviation:"影线偏离 %"};
const cloneRules=o=>JSON.parse(JSON.stringify(o));
let factorEdit=null,ruleRequest=null,ruleTimer=null,ruleQuotes={},ruleSeries={},ruleValues={},ruleStamp=0,ruleErrors="",ruleScope="",ruleSpec=null;
function readFactorDraft(){
  const p={id:$("p-id").value.trim(),name:$("p-name").value.trim(),rules:cloneRules(factorEdit),...strategyInterest.params(),...strategyBackfill.params()};
  if(state.sizing){
    delete p.rules.sizing;
    if(!modulesOn()){
      const method=activeSizing();
      if(method.shared)p.rules.sizing=readSharedSizing();
      else if(factorEdit.sizing?.method===method.key){
        // Preserve the sizing variant on saved profiles. Ratio and expression
        // use a single editor even when a file supplies an explicit policy.
        const size=p.rules.risk.size;
        p.rules.sizing=method.key==="ratio"?{method:"ratio",pct:Number(size)}:{method:"expression",expression:size};
        p.rules.risk.size=state.draft.rules.risk.size;
      }
    }
  }
  if(modulesOn()){
    p.rules.leverage=$("stage-leverage").valueAsNumber;
    p.execution_modules=readModules();
    p.rules.hedge=$("stage-hedge").value==="dual";
  }
  return StrategyComponents.apply(state.performanceForm?applyProfileSettings(p):p);
}
function validatedFactor(options){
  StrategyComponents.validate(options);
  const row=readFactorDraft();
  if(row.execution_modules){const issue=moduleIssue(row);if(issue)throw Error(issue.message);}
  if(!row.name||row.name.length>64||!/^[-A-Za-z0-9_]{1,48}$/.test(row.id)||row.id==="baseline")throw Error("请填写策略名称和有效 ID。");
  if(state.isNew&&getLibraryProfile(row.id))throw Error("策略 ID 已被占用。");
  if(!row.projection&&state.symbols.size&&!state.symbols.has(row.rules.contract))throw Error("第 1 步请选择当前行情源提供的合约。");
  const issues=ruleIssues(row.rules,row.execution_modules);
  for(const field of all("[data-factor-step] input,[data-factor-step] select,[data-factor-step] textarea,#performance-panel input,#sizing-settings input,#stage-controls input,#stage-controls select,#stage-reference")){
    if(field.willValidate&&!field.validity.valid){
      const step=Number(field.closest("[data-factor-step]")?.dataset.factorStep||4);setStrategyStep(step,true);
      revealWorkField(field);field.focus();throw Error("请检查第 "+step+" 步的输入。"+field.validationMessage);
    }
  }
  if(issues.length)throw Error(issues[0]);
  return row;
}
const groupModes={all:"全部满足",any:"任一满足",count:"至少 N 项",score:"加权平均 ≥ 门槛"};
const scoreVariables={direction:"评分方向 ±1 / 0",direction_score:"方向综合分",trend:"市场方向 ±1 / 0",regime_score:"市场综合分",atr_pct:"5 分钟 ATR 占比 %"};
let decisionEdit=null;
function ruleModel(){return factorEdit||decisionEdit;}
function isBandProfile(profile){
  return !!profile?.boll_combo&&!profile.direction_score&&!!profile.custom_position;
}
function defaultDecisions(profile){
  const single=profile?.direction_score?.factors?.[0]?.sample_minutes?.[0];
  const group=(...formulas)=>({mode:"all",threshold:1,rows:formulas.map(formula=>({formula,weight:1}))});
  return {minutes:[5,15,30,60].includes(single)?single:5,indicator_library:cloneRules(profile?.indicator_library||[]),
    groups:{market:group(),long:group("direction > 0"),short:group("direction < 0"),exit_long:group(),exit_short:group()}};
}
function groupLeaves(g){
  return g.rows.flatMap(t=>t.group?groupLeaves(t.group):[t]);
}
function groupSummary(g){
  if(!g.rows.length)return "未设置";
  const label=g.mode==="count"?"至少 "+g.threshold+" 项":g.mode==="score"?"加权 ≥ "+g.threshold:groupModes[g.mode];
  return label+"（"+g.rows.map(t=>(t.group?groupSummary(t.group):t.formula)+(g.mode==="score"?" × 权重 "+t.weight:"")).join("，")+"）";
}
function checkRuleGroups(groups){
  let budget=160;
  function check(g,depth){
    if(!g||!Object.hasOwn(groupModes,g.mode)||!Array.isArray(g.rows)||!Number.isFinite(g.threshold)||Math.abs(g.threshold)>1e8)throw Error("无效的条件组或门槛。");
    if(depth>5||g.rows.length>12||(budget-=g.rows.length)<0)throw Error("每组最多 12 项，最多 5 层，每份策略共 160 项。");
    if(depth>1&&!g.rows.length)throw Error("请添加子组条件或移除空子组。");
    if(g.mode==="count"&&(!Number.isInteger(g.threshold)||g.threshold<1||g.threshold>g.rows.length))throw Error("至少满足项数需要在 1 和该组项数之间。");
    for(const t of g.rows){
      if(!t||!Number.isFinite(t.weight)||t.weight<.00001||t.weight>1e6)throw Error("请填写有效的正权重。");
      if(t.group&&t.formula===undefined)check(t.group,depth+1);
      else if(t.group!==undefined||typeof t.formula!=="string")throw Error("每一项只能是公式或一个子组。");
    }
  }
  if(!groups||Object.keys(groups).length!==5)throw Error("缺少市场、开仓或退出条件组。");
  for(const k of Object.keys(groupNames))check(groups[k],1);
}
function previewGroup(g,ctx){
  const vs=g.rows.map(t=>{
    if(t.group){
      const sub=previewGroup(t.group,ctx);
      return sub.missing?null:Number(sub.ok);
    }
    try{return ruleEvaluate(t.formula,ctx);}catch{return null;}
  });
  const matched=vs.filter(Boolean).length;
  const partial=vs.includes(null);
  const score=partial||!vs.length?null:vs.reduce((n,v,i)=>n+v*g.rows[i].weight,0)/g.rows.reduce((n,r)=>n+r.weight,0);
  const ok=g.mode==="score"?Number.isFinite(score)&&score>=g.threshold:g.mode==="count"?matched>=g.threshold:
    g.mode==="all"?matched===vs.length:matched>0;
  return {ok,score,matched,missing:partial&&!ok};
}
function withMoveFilter(model,up,down){
  if(!(Number.isFinite(up)&&up>0&&up<=10000&&Number.isFinite(down)&&down>0&&down<=100))throw Error("请填写有效的正数涨跌幅。");
  const next=cloneRules(model);
  const expression="100 * (close / REF(close, 1) - 1)";
  const defs=next.indicator_library;
  let id=defs.find(d=>d.expression===expression)?.id;
  if(!id){
    if(defs.length>=128)throw Error("当前策略因子已满，请先移除未引用的因子。");
    id="move_pct";
    for(let n=2;defs.some(d=>d.id.toLowerCase()===id.toLowerCase());n++)id="move_pct_"+n;
    defs.push({id,name:"本周期涨跌幅 %",expression,pane:"separate"});
  }
  const before=next.groups.market;
  const guard={mode:"all",threshold:1,rows:[{formula:"cur."+id+" < "+up,weight:1},{formula:"cur."+id+" > -"+down,weight:1}]};
  const rows=before.rows.length?[{group:before,weight:1}]:[];
  if(before.mode==="all"&&before.rows.length<12)before.rows.push({group:guard,weight:1});
  else next.groups.market={mode:"all",threshold:1,rows:[...rows,{group:guard,weight:1}]};
  checkRuleGroups(next.groups);
  return next;
}
function updateEntryPreview(){
  const node=$("entry-preview");if(!node)return;
  const groups=ruleModel().groups;
  const vote=(key,ctx)=>groups[key].rows.length?previewGroup(groups[key],ctx):{ok:key==="market",missing:false};
  const long=vote("long",ruleValues),short=vote("short",ruleValues);
  const side=Number(long.ok)-Number(short.ok);
  const market=vote("market",{...ruleValues,side});
  let text="";
  const event=eventVerdict(ruleModel().events);
  if(event?.blocked)text=event.status==="risk"?"观望 · 事件风险达到暂停阈值":"待验证 · 事件数据不足，暂停开仓";
  else if(long.ok&&short.ok)text="观望 · 多空条件同时通过";
  else if(long.missing||short.missing)text="待验证 · 缺少行情或评分数据";
  else if(!side)text="观望 · 多空均未通过";
  else if(market.missing)text="待验证 · 市场过滤数据不足";
  else if(!market.ok)text="观望 · 市场过滤未通过";
  else text=(side===1?"做多":"做空")+"条件通过 · 市场过滤通过";
  const execution=ruleModel().execution;
  if(!event?.blocked&&(execution?.setup||execution?.confirmation)){
    text="待验证 · "+(execution.setup?"多周期条件":"回调确认")+"由运行任务判断。基础信号预览为"+text;
  }
  if(node.textContent!==text)node.textContent=text;
  node.dataset.state=text.startsWith("观望")?"hold":text.startsWith("待验证")?"pending":"pass";
}
function ruleIssues(m,linked){
  const issues=[],ids=new Set();
  if(Object.hasOwn(m,"execution")){
    if(!m.execution||typeof m.execution!=="object"||Array.isArray(m.execution)||
      Object.keys(m.execution).some(k=>k!=="wick_cooldown_bars"&&!Object.hasOwn(executionDefaults,k)))return ["未知的执行选项"];
    if(Object.hasOwn(m.execution,"wick_cooldown_bars")){
      const bars=m.execution.wick_cooldown_bars;
      if(!Number.isInteger(bars)||bars<0||bars>288||!m.execution.setup&&!m.execution.confirmation)
        issues.push("影线后额外禁入须启用多周期条件或回调确认，填写 0 至 288 根 5 分钟线。");
    }
    for(const [key,defaults] of Object.entries(executionDefaults)){
      if(!Object.hasOwn(m.execution,key))continue;
      const opt=m.execution[key];
      if(!opt||typeof opt!=="object"||Object.keys(opt).length!==Object.keys(defaults).length)issues.push(executionLabels[key]+" 字段不完整");
      for(const [k,v] of Object.entries(defaults)){
        const x=opt?.[k],bounds=executionLabels[k];
        if(typeof v==="string"){
          if(typeof x!=="string"||!x.trim()||x.length>300){issues.push("请检查多周期公式 "+k);continue;}
          try{ruleEvaluate(x,setupVariables);}catch(e){issues.push("多周期公式 "+k+" "+e.message);}
        }else if(!Number.isFinite(x)||x<bounds[1]||x>bounds[2]||executionIntegers.has(k)&&!Number.isInteger(x)){
          issues.push(bounds[0]+" 参数无效");
        }
      }
    }
    if(m.execution.setup&&m.max_adds&&!m.execution.lots)issues.push("多周期加仓需要启用分仓管理");
  }
  if(m.events&&eventIssues(m.events))return [eventIssues(m.events)];
  try{checkRuleGroups(m.groups);}catch(e){return [e.message];}
  if(!m.risk&&![5,15,30,60].includes(m.minutes))issues.push("条件因子周期应为 5、15、30 或 60 分钟。");
  if(!Array.isArray(m.indicator_library)||m.indicator_library.length>128)return ["请检查因子列表（最多 128 项）。"];
  for(const d of m.indicator_library){
    if(!/^[A-Za-z_][A-Za-z_0-9]*$/.test(d.id)||ids.has(d.id.toLowerCase())||!d.expression.trim()||!d.name.trim())issues.push("请检查因子名称、唯一 ID 和公式。");
    ids.add(d.id.toLowerCase());
  }
  if(m.risk)issues.push(...SignalLayers.issues(m,linked),...RiskComponents.issues(m,linked));
  if(m.replay?.start_month>m.replay?.end_month)issues.push("第 5 步开始月不能晚于结束月。");
  if(!m.groups.long.rows.length&&!m.groups.short.rows.length)issues.push("第 3 步至少需要一个方向的信号。");
  for(const [key,formula] of ruleTerms(m,linked)){
    if(key!=="wick"&&!formula.trim())issues.push(key+" 需要填写表达式。");
    for(const [_,id] of formula.matchAll(/\b(?:cur|prev|bar|hour|m[0-9]+)\.(\w+)/g))if(!m.indicator_library.some(d=>d.id.toLowerCase()===id.toLowerCase()))issues.push(key+" 缺少 "+id);
  }
  return issues;
}
function ruleTerms(m,linked){
  const conditions=Object.entries(m.groups).flatMap(([key,g])=>groupLeaves(g).map(t=>[groupNames[key],t.formula]));
  if(linked)return [...conditions,["wick",m.risk.wick],...(linked.sizing?.expression?[["仓位公式",linked.sizing.expression]]:[])];
  return [...conditions,
    ...(m.reductions||[]).map((r,i)=>["减仓 "+(i+1),r.when]),
    ...(m.sizing?.expression?[["仓位公式",m.sizing.expression]]:[]),
    ...Object.entries(m.risk||{}).filter(([,v])=>typeof v==="string"),...(m.risk?.tighten||[]).flatMap((r,i)=>[["收紧 "+(i+1),r.when],["限制 "+(i+1),r.limit]])];
}
function ruleButton(text,fn,cls="text-link"){
  const b=el("button",text,cls);b.type="button";b.onclick=fn;return b;
}
function ruleSelect(title,items,value,fn){
  const select=el("select");select.setAttribute("aria-label",title);
  for(const [id,label] of items){const opt=el("option",label);opt.value=id;select.append(opt);}
  select.value=String(value);
  select.oninput=()=>fn(select.value);
  return select;
}
function ruleField(title,control){
  const label=el("label",title);label.append(control);return label;
}
function ruleBox(title,note){
  const box=el("section",undefined,"combo-regimes rule-box");
  box.append(el("h4",title));if(note)box.append(el("p",note,"field-hint"));return box;
}
function numberField(obj,key,label,min,max,step="1"){
  const box=el("input");Object.assign(box,{type:"number",required:true,min,max,step,value:obj[key]});box.dataset.ruleField=key;
  box.oninput=()=>{obj[key]=box.valueAsNumber;if(key==="leverage")scheduleRuleFeed(650);};
  return ruleField(label,box);
}
function ruleChanged(redraw=true,fetch=false){
  state.dirty=true;if(redraw)renderRules();
  if(fetch)scheduleRuleFeed();a3Message("");formControls();
}
function attachFactor(id){
  const defs=ruleModel().indicator_library;
  const subset=indicatorSubset(savedIndicatorCatalog(),[id.toLowerCase()]);
  if(!subset.length)throw Error("请先保存该因子。");
  const additions=[];
  for(const d of subset){
    const old=defs.find(x=>x.id.toLowerCase()===d.id.toLowerCase());
    if(old&&old.expression!==d.expression)throw Error(d.id+" 与本策略里的公式不同。请先重命名本地因子，再加入共享版本。");
    if(!old)additions.push(cloneRules(d));
  }
  if(defs.length+additions.length>128)throw Error("每份策略最多 128 个因子。");
  if(additions.length){defs.push(...additions);ruleChanged(true,true);}
}
function factorRefs(id){
  const test=new RegExp("\\b"+id+"\\b","i"),token=new RegExp("\\b(?:cur|prev|bar|hour|m[0-9]+)\\."+id+"\\b","i");
  return [...new Set([...ruleModel().indicator_library.filter(d=>d.id!==id&&test.test(d.expression)).map(d=>d.name),
    ...SignalLayers.refs(ruleModel()).filter(([d,k])=>d[k]===id).map(([, ,label])=>label),
    ...ruleTerms(ruleModel(),modulesOn()).filter(([,f])=>token.test(f)).map(([k])=>k),
    ...(modulesOn()&&$("formula-scene").value===id?["场景方向"]:[]),
    ...(activeSizing().shared&&PositionSizing.parameters[activeSizing().key]?.includes("expression")&&token.test($("sizing-expression").value)?["仓位公式"]:[])])];
}
function renameFactor(d,input){
  const name=input.value.trim(),old=d.id;
  if(old===name)return;
  if(!/^[a-z][a-z0-9_]{0,31}$/.test(name)||ruleModel().indicator_library.some(x=>x!==d&&x.id.toLowerCase()===name)){
    input.value=old;a3Message("因子 ID 使用小写字母开头，限 32 位字母、数字和下划线，且不可重复。",true);return;
  }
  const replace=v=>v.replace(new RegExp("(\\b(?:cur|prev|bar|hour|m[0-9]+)\\.)"+old+"\\b","g"),"$1"+name);
  for(const other of ruleModel().indicator_library)other.expression=replaceIndicatorNames(other.expression,new Map([[old.toLowerCase(),name]]));
  for(const g of Object.values(ruleModel().groups))for(const t of groupLeaves(g))t.formula=replace(t.formula);
  for(const [k,v] of Object.entries(factorEdit?.risk||{}))if(typeof v==="string")factorEdit.risk[k]=replace(v);
  for(const stage of factorEdit?.risk.tighten||[])for(const k of ["when","limit"])stage[k]=replace(stage[k]);
  for(const row of factorEdit?.reductions||[])row.when=replace(row.when);
  if(factorEdit?.sizing?.expression)factorEdit.sizing.expression=replace(factorEdit.sizing.expression);
  if(activeSizing().shared&&PositionSizing.parameters[activeSizing().key]?.includes("expression"))$("sizing-expression").value=replace($("sizing-expression").value);
  for(const [item,key] of SignalLayers.refs(ruleModel()))if(item[key]===old)item[key]=name;
  if($("formula-scene").value===old){
    $("formula-scene").add(new Option(name,name));$("formula-scene").value=name;
  }
  d.id=name;ruleChanged(true,true);
}
function rulePalette(){
  const defs=ruleModel().indicator_library;
  const box=ruleBox("策略因子 · "+defs.length+" / 128","从因子库加入时一并复制依赖。这里的公式仅影响当前策略，修改 ID 会同步更新引用。");
  const bar=el("div",undefined,"rule-toolbar");
  const pick=ruleSelect("从因子库加入",[["","从因子库加入…"],...savedIndicatorCatalog().map(d=>[d.id,d.name+" · "+d.id])],"",id=>{
    try{if(id)attachFactor(id);}catch(e){a3Message(e.message,true);}pick.value="";
  });
  bar.append(pick,ruleButton("＋ 新建因子",()=>{
    if(defs.length>=128)return a3Message("因子已达上限。",true);
    let n=1;while(defs.some(d=>d.id==="factor_"+n))n++;
    defs.push({id:"factor_"+n,name:"新因子 "+n,expression:"close",pane:"separate"});ruleChanged(true,true);
    all(".rule-def input").at(-1)?.select();
  }),ruleButton("管理共享因子",()=>setStrategyStep(0)));
  box.append(bar);
  for(const d of defs){
    const row=el("div",undefined,"rule-def");
    for(const [key,title] of [["name","名称"],["id","引用 ID"],["expression","行情公式"]]){
      const input=el("input");input.value=d[key];input.required=true;input.dataset.factorKey=key;input.autocomplete="off";
      input.setAttribute("aria-label",title+" · "+d.id);input.spellcheck=false;
      if(key==="id")input.onchange=()=>renameFactor(d,input);
      else input.oninput=()=>{d[key]=input.value;if(key==="expression")scheduleRuleFeed();};
      row.append(ruleField(title,input));
    }
    const meta=el("small",undefined,"field-hint");meta.dataset.factorMeta=d.id;
    row.append(ruleButton("移除",()=>{
      const refs=factorRefs(d.id);if(refs.length)return a3Message("仍被 "+refs.join("、")+" 引用，请先替换对应公式。",true);
      defs.splice(defs.indexOf(d),1);ruleChanged(true,true);
    }),meta);box.append(row);
  }
  return box;
}
function ruleFormula(obj,key,title,scope){
  const host=el("div",undefined,"rule-formula"),line=el("div",undefined,"rule-line"),input=el("textarea");
  input.rows=1;
  input.value=obj[key];input.required=true;input.dataset.ruleField=key;input.maxLength=300;
  input.setAttribute("aria-label",title);input.autocomplete="off";input.spellcheck=false;input.oninput=()=>{input.value=input.value.replace(/[\r\n]+/g," ");obj[key]=input.value;};
  const options=[["","插入因子…"]];
  {
    for(const [clock,caption] of Object.entries(ruleClocks(ruleModel())))if((factorEdit||scope!=="held"&&["cur","prev"].includes(clock))&&(clock!=="cur"||scope!=="wick"))for(const d of ruleModel().indicator_library)
      options.push([clock+"."+d.id,caption+" · "+d.name+" ("+d.id+")"]);
  }
  if(decisionEdit?scope!=="held":scope!=="wick")for(const [k,name] of Object.entries(scoreVariables)){
    if(!decisionEdit&&!SignalLayers.active(factorEdit,k))continue;
    if(isBandProfile(state.draft)&&k.endsWith("_score"))continue;
    options.push([k,(isBandProfile(state.draft)&&k==="direction"?"原布林方向 ±1":name)+" · "+k]);
  }
  if(ruleModel().events&&["signal","market"].includes(scope))for(const [key,name] of Object.entries(eventLabels))options.push([key,name+" · "+key]);
  const extra=decisionEdit?(scope==="held"?["price","entry","side","gain","age"]:scope==="market"?["price","side"]:["price"]):scope==="wick"?["deviation"]:scope==="market"?["price","mark","side"]:scope==="signal"?["price","mark"]:scope==="entry"?
    ["price","mark","entry","side","equity","principal","leverage","lot_size","capacity","adds"]:Object.keys(stateNames).filter(k=>!["deviation","capacity","principal","leverage","lot_size"].includes(k));
  for(const id of extra)options.push([id,stateNames[id]+" · "+id]);
  const picker=ruleSelect("插入因子 · "+title,options,"",token=>{
    if(!token)return;
    let start=input.selectionStart,end=input.selectionEnd;
    if(start===end){
      const found=[...input.value.matchAll(/\b(cur|prev|bar|hour|m[0-9]+)\.\w+\b/g)].find(m=>m.index<=start&&m.index+m[0].length>=start);
      if(found){start=found.index;end=start+found[0].length;}
      else if(numeric(input.value)){start=0;end=input.value.length;}
    }
    input.setRangeText(token,start,end,"end");obj[key]=input.value;picker.value="";input.focus();ruleChanged(false);
  });
  const result=el("small",undefined,"field-hint");result._source=()=>obj[key];result.dataset.ruleValue=scope;
  line.append(input,picker);host.append(el("span",title),line,result);return host;
}
function workDisclosure(item,caption,cls){
  const details=el("details",undefined,cls);
  details.open=work.open.get(item)===true;
  details.ontoggle=()=>{if(details.isConnected)work.open.set(item,details.open);};
  details.append(caption);
  return details;
}
function simpleCondition(formula){
  const match=/^\s*([a-zA-Z_]\w*(?:\.\w+)?)\s*(>=|<=|==|!=|>|<)\s*(-?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?)\s*$/i.exec(formula);
  return match?match.slice(1):null;
}
const comparisons={">":"大于","<":"小于",">=":"大于等于","<=":"小于等于","==":"等于","!=":"不等于"};
function describeSignal(token){
  const [clock,id]=token.split(".");
  const def=ruleModel()?.indicator_library.find(d=>d.id===id);
  if(def)return [def.name,(ruleClocks(ruleModel())[clock]||clock)+" · "+def.id];
  return [token==="direction"&&isBandProfile(state.draft)?"布林触发方向":scoreVariables[token]||eventLabels[token]||stateNames[token]||token,token];
}
function ruleItem(term,scope,score,index,remove){
  const title=(score?"评分项 ":"条件 ")+(index+1);
  const caption=el("summary",undefined,"signal-row");
  const head=el("span"),label=el("strong"),source=el("small"),condition=el("span"),actual=el("span"),result=el("span");
  head.append(label,source);caption.append(head,condition,actual);
  const share=el("span");if(score)caption.append(share);
  caption.append(result,el("span","编辑","edit-hint"));
  const item=workDisclosure(term,caption,"signal-item");
  const form=ruleFormula(term,"formula",title+" · 公式",scope);
  const raw=form.querySelector("textarea"),tokens=form.querySelector("select");
  const fields=el("div",undefined,"field-grid three"),actions=el("div",undefined,"signal-actions");
  const token=tokens.cloneNode(true);
  token.setAttribute("aria-label",title+" · 因子");token.options[0].textContent="选择因子…";
  const operator=ruleSelect(title+" · 比较",Object.entries(comparisons),">",compose);
  const cutoff=el("input");cutoff.type="number";cutoff.step="any";cutoff.required=true;
  cutoff.setAttribute("aria-label",title+" · 门槛");token.required=true;
  fields.append(ruleField("因子 / 取值时点",token),ruleField("比较方式",operator),ruleField("门槛",cutoff));
  function compose(){
    raw.value=term.formula=token.value&&cutoff.value!==""?token.value+" "+operator.value+" "+cutoff.value:"";
    raw.setCustomValidity("");
  }
  token.oninput=cutoff.oninput=compose;
  const toggle=ruleButton("",()=>{setMode(!form.hidden);if(form.hidden)work.formulas.delete(term);else work.formulas.add(term);});
  function setMode(simple){
    const parts=simpleCondition(term.formula);
    if(simple&&term.formula.trim()&&(!parts||!Array.from(token.options).some(o=>o.value===parts[0]))){
      a3Message("此表达式使用了运算或多项引用，请在公式中编辑。",true);return;
    }
    if(simple){
      token.value=parts?.[0]||"";operator.value=parts?.[1]||">";cutoff.value=parts?.[2]??"0";
    }
    fields.hidden=!simple;form.hidden=simple;
    for(const n of [token,operator,cutoff])n.disabled=!simple;
    raw.disabled=tokens.disabled=simple;
    toggle.textContent=simple?"编辑公式":"使用条件编辑";
  }
  const parts=simpleCondition(term.formula);
  setMode(!term.formula&&!work.formulas.has(term)||!!parts&&!work.formulas.has(term)&&Array.from(token.options).some(o=>o.value===parts[0]));
  const body=el("div",undefined,"signal-body");
  const done=ruleButton("完成",()=>{
    const bad=Array.from(body.querySelectorAll("input,select,textarea")).find(n=>n.willValidate&&!n.validity.valid);
    if(bad){bad.reportValidity();return;}
    item.open=false;work.open.set(term,false);caption.focus();
  },"button secondary");
  actions.append(ruleButton("移除",remove),toggle);
  if(score)actions.append(numberField(term,"weight","权重",.00001,1e6,"any"));
  actions.append(done);body.append(fields,form,actions);item.append(body);
  item._refresh=(ctx)=>{
    const p=simpleCondition(term.formula),[name,note]=p?describeSignal(p[0]):["自定义公式",title];
    label.textContent=name;source.textContent=note;
    condition.textContent=p?comparisons[p[1]]+" "+p[2]:term.formula||"待填写";
    let v=null,error="";
    try{if(term.formula)v=ruleEvaluate(term.formula,ctx);}catch(e){error=e.message;}
    raw.setCustomValidity(error);
    actual.textContent=quoteFmt(p?ctx[p[0]]:v);
    if(score)share.textContent=String(term.weight);
    result.textContent=error?"需检查":v==null?"待数据":score?"得分 "+fmt(v,3):v?"通过":"未通过";
    result.dataset.fact=error?"error":v==null?"pending":v?"pass":"fail";
    result.title=error;
  };
  return item;
}
function ruleGroup(key,group=ruleModel().groups[key],path=[],owner=null){
  const exit=key.startsWith("exit"),score=group.mode==="score",sub=path.length>0;
  const title=groupNames[key]+(sub?" · 子组 "+path.join("."):"");
  const verdict=el("span",undefined,"rule-verdict");verdict.dataset.verdict=key;verdict._group=group;
  let box;
  if(sub){
    const cap=el("summary",undefined,"subgroup-head"),name=el("strong","子组 "+path.join("."));
    cap.append(name,el("span",groupModes[group.mode]+" · "+group.rows.length+" 项"),verdict);
    box=workDisclosure(group,cap,"rule-box signal-group subgroup");
    box._summary=()=>{
      const tokens=group.rows.map(t=>simpleCondition(t.formula)?.[0]).filter(Boolean);
      const names=[...new Set(tokens.map(token=>describeSignal(token)[0]))];
      name.textContent="子组 "+path.join(".")+(names.length?" · "+names.slice(0,2).join("、")+(names.length>2?" 等":""):"");
      const descr=group.mode==="score"?"加权 ≥ "+group.threshold:group.mode==="count"?"至少 "+group.threshold+" 项":groupModes[group.mode];
      cap.children[1].textContent=descr+" · "+group.rows.length+" 项"+(owner.parent.mode==="score"?" · 权重 "+owner.term.weight:"");
    };
  }else box=el("section",undefined,"rule-box signal-group");
  box.dataset.ruleGroup=key;box.dataset.depth=path.length;
  box.classList.toggle("scored",score);
  const tools=el("div",undefined,"rule-toolbar");
  const mode=ruleSelect(title+"组合",Object.entries(groupModes),group.mode,v=>{
    group.mode=v;
    if(v==="count")group.threshold=1;
    if(v==="score"&&group.rows.every(t=>t.group||/[><=]/.test(t.formula)))group.threshold=1;
    work.open.set(group,true);ruleChanged();
  });
  if(sub&&!group.rows.length)mode.setCustomValidity("请添加条件或移除空子组。");
  tools.append(el("span","组合方式"),mode);
  if(score)tools.append(numberField(group,"threshold","评分门槛",-1e8,1e8,"any"));
  if(group.mode==="count")tools.append(numberField(group,"threshold","至少满足",1,Math.max(1,group.rows.length)));
  if(!sub)tools.append(verdict);
  if(owner&&owner.parent.mode==="score")tools.append(numberField(owner.term,"weight","子组权重",.00001,1e6,"any"));
  box.append(tools);
  if(score)box.append(el("p","比较和子组通过计 1 分，未通过计 0 分。数值公式取原值，再按权重求平均。","signal-note"));
  if(!group.rows.length)box.append(el("p",sub?"请添加条件或移除空子组。":key==="market"?"不额外过滤市场。":exit?"仅沿用原有止盈止损。":"本方向不开仓。","signal-note"));
  if(group.rows.some(t=>!t.group)){
    const columns=el("div",undefined,"signal-row signal-labels");
    for(const name of ["因子","判断条件","行情值",...(score?["权重"]:[]),"结果",""])columns.append(el("span",name));
    box.append(columns);
  }
  function remove(g,i){
    g.rows.splice(i,1);
    if(g.mode==="count")g.threshold=Math.max(1,Math.min(g.threshold,g.rows.length));
    ruleChanged();
  }
  group.rows.forEach((term,i)=>{
    if(term.group)box.append(ruleGroup(key,term.group,[...path,i+1],{parent:group,term,index:i}));
    else box.append(ruleItem(term,exit?"held":key==="market"?"market":"signal",score,i,()=>remove(group,i)));
  });
  const actions=el("div",undefined,"rule-toolbar rule-actions");
  function append(kind){
    if(group.rows.length>=12)return a3Message("每组最多 12 条。",true);
    const blank={formula:"",weight:1};
    work.open.set(blank,true);
    if(kind==="formula")work.formulas.add(blank);
    if(kind==="group"){
      const child={mode:"all",threshold:1,rows:[blank]};
      work.open.set(child,true);group.rows.push({weight:1,group:child});
    }else group.rows.push(blank);
    ruleChanged();
  }
  actions.append(ruleButton("＋ 添加条件",()=>append("term")),ruleButton("自定义公式",()=>append("formula")));
  if(path.length<4)actions.append(ruleButton("＋ 添加子组",()=>append("group")));
  if(owner)actions.append(ruleButton("移除子组",()=>remove(owner.parent,owner.index)));
  if(!sub&&group.rows.some(t=>t.group)){
    const fold=ruleButton("",()=>{
      const expand=Array.from(box.querySelectorAll("details.subgroup")).some(d=>!d.open);
      for(const d of box.querySelectorAll("details.subgroup")){d.open=expand;work.open.set(d._model,expand);}
      update();
    });
    const update=()=>fold.textContent=box.querySelector("details.subgroup:not([open])")?"展开全部":"收起全部";
    box.addEventListener("toggle",update,true);update();actions.append(fold);
  }
  box._model=group;box.append(actions);return box;
}
function riskPart(name,...items){
  const host=el("div");host.dataset.riskPage=name;host.append(...items);return host;
}
