"use strict";

// Mixing a recipe is a pure operation on a detached draft. Identity, contract,
// margin, leverage and live account settings never come from the donor.
const RecipeLibrary=(()=>{
  const groups={market:["market"],entry:["long","short"],long:["long"],short:["short"],exit:["exit_long","exit_short"],exit_long:["exit_long"],exit_short:["exit_short"]};
  const parts={
    clock:["minutes","timing","first","confirm_samples"],
    warmup:["warmup","clean_warmup","risk.wick"],
    events:["events"],
    setup:["execution.setup"],retest:["execution.confirmation"],
    lots:["execution.lots","max_adds"],
    quantity:["sizing","risk.size","risk.max_notional_usdt","percentage_budget"],
    allocation:["allocation","max_adds"],
    stop:["risk.stop_long","risk.stop_short"],
    tighten:["risk.tighten","risk.breakeven_pct"],
    target:["risk.take_long","risk.take_short","risk.take_roe_pct"],
    trail:["risk.trailing","risk.activation","risk.giveback","risk.trailing_points_pct"],
    reductions:["reductions"],
    expiry:["risk.max_holding_secs","risk.exit_on_opposite"],
    pause:["risk.cooldown_secs","risk.daily_loss_pct","risk.loss_limit"],
    costs:["replay.fee_per_side_pct","replay.slippage_per_side_pct","replay.spread_full_pct","replay.maintenance_pct"]
  };
  const names={
    clock:"数据 · 周期、采样与连续确认",warmup:"数据 · 预热与影线过滤",
    indicators:"行情 · 合并指标库",events:"行情 · 事件因子",regime:"行情 · 市场评分",atr:"行情 · 波动率输入",market:"行情 · 市场过滤条件",
    direction:"入场 · 方向评分",entry:"入场 · 多空条件",long:"入场 · 仅做多",short:"入场 · 仅做空",
    setup:"入场 · 多周期条件",retest:"入场 · 回调确认",
    quantity:"仓位 · 算法与额度上限",lots:"追加 · 逐笔分仓管理",allocation:"追加 · 预留回踩",
    stop:"止损 · 多空距离",tighten:"止损 · 收紧与保本",target:"止盈 · 目标距离",trail:"止盈 · 跟踪",
    exit:"退出 · 多空条件",exit_long:"退出 · 仅多仓",exit_short:"退出 · 仅空仓",
    reductions:"退出 · 条件减仓",expiry:"退出 · 持仓时限与反向退出",
    pause:"风控 · 暂停与冷却",performance:"风控 · 绩效规则",costs:"回测 · 手续费、滑点与点差",
    linked:"联动分仓 · 完整执行设置",linked_market:"联动分仓 · 方向修正",linked_entry:"联动分仓 · 信号确认",
    linked_allocation:"联动分仓 · 预留与追加",linked_protection:"联动分仓 · 分级保护",linked_sizing:"联动分仓 · 仓位算法与上限",linked_exits:"联动分仓 · 止损和目标"
  };
  const riskPages={quantity:"size",lots:"allocation",allocation:"allocation",stop:"stop",tighten:"stop",target:"take",trail:"take",
    exit:"exit",exit_long:"exit",exit_short:"exit",reductions:"exit",expiry:"exit",pause:"performance",performance:"performance",
    linked:"size",linked_allocation:"allocation",linked_protection:"take",linked_sizing:"size",linked_exits:"stop"};
  const scoreKeys=["direction","regime","atr"];
  const has=(a,k)=>a!=null&&Object.hasOwn(a,k);
  const variables=rows=>rows.flatMap(g=>groupLeaves(g).map(t=>t.formula));
  function entries(p){
    const m=p?.rules;
    if(!m)return [];
    const r=m.risk;
    const staged=!!p.execution_modules;
    const allow=key=>{
      if(groups[key])return groups[key].some(k=>m.groups[k].rows.length);
      if(scoreKeys.includes(key))return m.scores?.[key];
      if(key.startsWith("linked"))return staged;
      if(key==="performance")return p.performance_risk;
      if(key==="events")return m.events;
      if(key==="setup"||key==="retest"||key==="lots")return m.execution?.[key==="retest"?"confirmation":key];
      if(key==="indicators")return m.indicator_library.length;
      if(key==="pause")return r.cooldown_secs||r.daily_loss_pct||r.loss_limit;
      if(key==="expiry")return r.max_holding_secs||r.exit_on_opposite;
      if(riskPages[key]&&(p.projection||staged))return false;
      if(key==="tighten")return r.tighten.length||r.breakeven_pct;
      if(key==="trail")return r.trailing||r.trailing_points_pct;
      if(key==="target")return r.take_long||r.take_short||r.take_roe_pct;
      if(key==="reductions")return m.reductions?.length;
      if(key==="allocation")return m.allocation;
      return !p.projection||key!=="costs";
    };
    return Object.keys(names).filter(allow).map(k=>["part-"+k,names[k]]);
  }
  function get(data,path){
    return path.split(".").reduce((value,key)=>value?.[key],data);
  }
  function set(data,path,value){
    const keys=path.split("."),last=keys.pop();
    let d=data;
    for(const k of keys){
      if(!d[k]&&value===undefined)return;
      d=d[k]??={};
    }
    if(value===undefined)delete d[last];else d[last]=structuredClone(value);
  }
  function comparable(x){
    if(Array.isArray(x))return x.map(comparable);
    if(x&&typeof x==="object")return Object.fromEntries(Object.keys(x).sort().map(k=>[k,comparable(x[k])]));
    return x;
  }
  const same=(a,b)=>JSON.stringify(comparable(a))===JSON.stringify(comparable(b));
  function combine(a,b,op){
    if(op==="replace"||!a.rows.length)return b;
    if(!b.rows.length||same(a,b))return a;
    const rows=[];
    for(const group of [a,b]){
      // Flatten only associative modes. Keep threshold/count/weighted groups intact.
      const children=group.mode===op?group.rows:[{group,weight:1}];
      for(const child of children){
        if(!rows.some(t=>child.group?same(child.group,t.group):!t.group&&formulaTokens(child.formula)===formulaTokens(t.formula)))rows.push(child);
      }
    }
    return {mode:op,threshold:1,rows};
  }
  function bindIndicators(target,donor,formulas,scores,all=false,scene){
    const roots=new Set();
    for(const f of formulas)for(const [,id] of f.matchAll(/\b(?:cur|prev|bar|hour|m[0-9]+)\.(\w+)/gi))roots.add(id.toLowerCase());
    for(const [d,k] of SignalLayers.refs({scores}))roots.add(d[k].toLowerCase());
    if(scene)roots.add(scene.metric.toLowerCase());
    const defs=donor.indicator_library;
    for(const id of roots)if(!defs.some(d=>d.id.toLowerCase()===id))throw Error("模板缺少指标 "+id);
    const template=all?defs:indicatorSubset(defs,roots);
    const {additions,resolvedIds:ids}=resolveIndicatorTemplate(template,target.indicator_library);
    if(target.indicator_library.length+additions.length>128)throw Error("合并后超过 128 个指标，请先移除未使用项。");
    target.indicator_library.push(...additions);
    const map=id=>ids.get(id.toLowerCase())||id;
    for(const [obj,k] of SignalLayers.refs({scores}))obj[k]=map(obj[k]);
    if(scene)scene.metric=map(scene.metric);
    const rewrite=f=>f.replace(/\b(cur|prev|bar|hour|m[0-9]+)\.(\w+)/gi,(_,prefix,id)=>prefix+"."+map(id));
    return {rewrite,added:additions.length};
  }
  const conflictAt=(message,part)=>Object.assign(Error(message),{part});
  function adoptLinked(out,donor,part){
    const other=donor.execution_modules;
    if(out.projection)throw Error("请先关闭精细分仓，再复用联动分仓。");
    if(part==="linked"){
      const conflict=RiskComponents.stageConflict(out.rules);
      if(conflict)throw conflictAt(conflict,out.rules.allocation?"allocation":out.rules.reductions?.length?"reductions":"lots");
      out.execution_modules=structuredClone(other);
      out.execution_modules.context.contract=out.rules.contract;
      delete out.rules.sizing;
    }else{
      if(!out.execution_modules)throw conflictAt("请先在仓位预算中选用联动分仓，或先复用完整执行设置。","linked");
      const a=out.execution_modules,b=other;
      const key=part.slice(7);
      if(key==="exits"){
        for(const k of ["atr_multiple","reward_risk","atr_exits","stop_mode","take_mode","stop_pct","take_pct","breakeven_pct","trailing_pct","opposite"])
          set(a.context,k,b.context[k]);
      }else if(key==="sizing"){
        for(const k of ["margin","sizing"])set(a,k,b[k]);
        a.context.cap=b.context.cap;
      }else{
        set(a,key,b[key]);
        if(key==="market")set(a.context,"scene",b.context.scene);
      }
    }
    out.rules.hedge=!!out.execution_modules.context.hedge||out.execution_modules.context.long_pct!=null;
  }
  function mix(profile,source,key,mode="replace"){
    if(!entries(source).some(([k])=>k==="part-"+key))throw Error("模板未配置这一阶段。");
    const out=structuredClone(profile),s=structuredClone(source),m=out.rules,other=s.rules;
    if(!m)throw Error("只读历史版本请先复制为可编辑策略。");
    if(!["replace","all","any"].includes(mode))throw Error("请选择组合方式。");
    const linked=key.startsWith("linked");
    if(riskPages[key]&&out.projection)throw Error("精细分仓使用独立的分批和保护规则，请先关闭精细分仓。");
    if(out.execution_modules&&!linked&&riskPages[key]&&!["exit","exit_long","exit_short","pause","expiry","performance"].includes(key))
      throw conflictAt("基础执行模块与当前联动分仓重复，请先切换到基础执行。","linked");
    if(linked)adoptLinked(out,s,key);
    const scene=key==="linked"||key==="linked_market"?out.execution_modules.context.scene:null;
    const conditions=groups[key]||[],paths=parts[key]||[];
    const fields=paths.flatMap(k=>{
      const v=get(other,k);
      if(typeof v==="string")return [[k,v]];
      if(k==="risk.tighten"||k==="reductions")return (v||[]).flatMap((d,i)=>Object.entries(d).filter(([,x])=>typeof x==="string").map(([f,x])=>[k+"."+i+"."+f,x]));
      if(k==="sizing"&&v?.expression)return [[k+".expression",v.expression]];
      return [];
    });
    const formulas=[...variables(conditions.map(k=>other.groups[k])),...fields.map(([,f])=>f)];
    const policy=key==="linked"||key==="linked_sizing"?out.execution_modules.sizing:null;
    if(policy?.expression)formulas.push(policy.expression);
    const required=SignalLayers.dependencies(formulas),scores={};
    if(scoreKeys.includes(key))required.push(key);
    for(const k of required){
      const layer=other.scores?.[k];
      if(!layer)throw Error("模板缺少"+SignalLayers.names[k]);
      scores[k]=structuredClone(layer);
    }
    const {rewrite,added}=bindIndicators(m,other,formulas,scores,key==="indicators",scene);
    if(policy?.expression)policy.expression=rewrite(policy.expression);
    for(const [k,layer] of Object.entries(scores)){
      if(key!==k&&m.scores?.[k]&&!same(m.scores[k],layer))
        throw conflictAt("当前"+SignalLayers.names[k]+"与模板不同。请先明确复用该评分层，避免改变其他条件。",k);
      m.scores??={};m.scores[k]=layer;
    }
    if(formulas.some(x=>/\bevent_(?:risk|score|age|confidence|surprise|count)\b/i.test(x))){
      if(!other.events)throw Error("模板缺少事件配置。");
      if(m.events&&!same(m.events,other.events))throw Error("请先应用模板中的事件因子，再复制相关条件。");
      m.events=other.events;
    }
    for(const k of conditions){
      const g=other.groups[k];
      for(const row of groupLeaves(g))row.formula=rewrite(row.formula);
      m.groups[k]=combine(m.groups[k],g,mode);
    }
    for(const [path,v] of fields)set(other,path,rewrite(v));
    for(const path of paths)set(m,path,get(other,path));
    if(["setup","retest"].includes(key)&&has(other.execution,"wick_cooldown_bars"))m.execution.wick_cooldown_bars=other.execution.wick_cooldown_bars;
    if(key==="performance")out.performance_risk=s.performance_risk;
    checkRuleGroups(m.groups);
    const problems=RiskComponents.issues(m,out.execution_modules);
    if(problems.length)throw Error(problems[0]);
    // Validate the proposed composition before handing the detached draft
    // to the editor. A linked allocation can add even when rules.max_adds is 0.
    const issue=moduleIssue(out,m.contract);
    if(issue)throw conflictAt(issue.message,["execution-family","stage-reference"].includes(issue.id)?"linked":null);
    if(m.execution?.setup&&m.max_adds&&!m.execution.lots)
      throw conflictAt("多周期加仓需要逐笔分仓，请先移除独立追加或启用分仓管理。",m.allocation?"allocation":"lots");
    return {out,added};
  }
  function show(key){
    const risk=riskPages[key];
    const step=risk?4:key==="costs"?5:["clock","warmup"].includes(key)?1:
      ["market","regime","atr","events","indicators"].includes(key)?2:3;
    if(risk)work.risk=risk;
    const group=groups[key]?.find(k=>factorEdit.groups[k].rows.length)||groups[key]?.[0];
    if(group)work.side=group.endsWith("short")?"short":"long";
    setStrategyStep(step);syncWorkTabs();
    const section={warmup:"warmup",indicators:"factors",events:"events",setup:"setup",retest:"confirmation",lots:"lots"}[key];
    const card={direction:"direction-scores",regime:"regime-scores",atr:"score-volatility",target:"take-target",
      allocation:"pullback",costs:"cost",pause:"pause",reductions:"reductions",
      expiry:factorEdit.risk.max_holding_secs?"max_holding_secs":"opposite",
      tighten:!factorEdit.risk.tighten.length?"breakeven_pct":null,
      trail:!factorEdit.risk.trailing?"trailing_points_pct":null}[key];
    const pick={clock:"[data-rule-field=timing]",quantity:"#sizing-method",stop:"[data-rule-field=stop_long]",
      tighten:"[data-risk-page=stop] .rule-stage",trail:"[data-rule-field=trailing]",performance:"#performance-source",
      linked:"#execution-family",linked_sizing:"#sizing-method",linked_allocation:"#module-size",linked_exits:"#stage-exit-method",
      linked_entry:"#module-entry",linked_market:"#module-market",linked_protection:"#module-take"}[key];
    const selector=group?'[data-rule-group="'+group+'"]':section?'[data-section="'+section+'"]':card?"#cmp-"+card:pick;
    const node=selector&&$("strategy-step-"+step).querySelector(selector);
    if(!node){$("strategy-heading").focus();return;}
    revealWorkField(node);
    const toggle=card&&node.querySelector(".cmp-top .cmp-open");
    if(toggle&&toggle.getAttribute("aria-expanded")==="false")toggle.click();
    const field=toggle||(node.matches("input,select,textarea,button")?node:
      node.querySelector("summary,select,input,textarea,button"));
    field?.focus({preventScroll:true});
    node.scrollIntoView({block:"start"});
  }
  return {entries,mix,show,names,same,group:key=>!!groups[key]};
})();
