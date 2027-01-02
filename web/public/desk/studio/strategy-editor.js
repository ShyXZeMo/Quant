"use strict";

// Execution owns signals and exits. Sizing owns the budget. Keep legacy storage
// for existing combinations so merely opening a strategy cannot migrate it.
const PositionSizing=(()=>{
  const methods={
    kelly:{title:"预测凯利",help:"按净胜率、净盈亏比和凯利系数分配开仓预算。凯利值非正时可能尝试最小下单量。"},
    fixed:{title:"固定名义金额",help:"按每笔目标合约价值换算张数。保证金预算不足时跳过，金额不随胜率改变。"},
    ratio:{title:"固定比例",help:"按该方向可开数量的固定百分比计算。分仓风险预算和合约限额仍会限制数量。"},
    expression:{title:"比例公式",help:"公式输出可开数量的百分比。可引用权益、开仓价和指标，结果须大于 0 且不超过 100。"},
    principal:{title:"本金保证金公式",help:"输出初始分配本金的百分比，再乘杠杆。不随盈亏滚动，每次都受当前可用额度和风控约束。"},
    equity:{title:"权益保证金公式",help:"输出当前权益的百分比，再乘杠杆。权益随盈亏变化，实际张数受可用额度和风控约束。"},
    lot_formula:{title:"张数公式",help:"直接计算目标合约张数，向下取整。不足一张不下单。可用 principal、lot_size、leverage 和已配置的因子。"},
    notional_formula:{title:"名义金额公式",help:"输出合约价值，单位 USDT。按成交参考价与合约面值向下换算张数，不再乘杠杆。"},
    cap:{title:"固定名义上限",help:"首仓、追加和多空两侧共用整笔名义上限。实际数量受分配比例和可用保证金限制。"},
    margin:{title:"可用保证金比例",help:"以可用保证金和权益的较小值计算预算，整笔计划仍受名义上限约束。"},
    budget:{title:"保证金预算",help:"按可用保证金预算和合约杠杆计算开仓数量。"},
    loss:{title:"单笔亏损预算",help:"以权益的指定比例为预计亏损上限，按止损距离与费用缩减张数。实际损失可能超出预算。"},
    settled:{title:"结算凯利",help:"按已结算交易估算风险比例。仅用账户样本时，样本不足会跳过开仓。历史回测使用回放记录。"},
    template:{title:"固定模板",help:"历史模板只读，复制后可以编辑支持的参数。"}
  };
  const parameters={
    kelly:["fraction","win_rate_pct","reward_risk"],fixed:["notional_usdt"],margin:["pct"],
    principal:["expression"],equity:["expression"],lot_formula:["expression"],notional_formula:["expression"],
    ratio:["pct"],expression:["expression"],loss:["max_loss_pct"],settled:["fraction","min_trades"]
  };
  const sharedHelp={
    kelly:"按预测净胜率、净盈亏比与凯利系数分配预算。仅影响仓位，不改变止盈止损。预期优势非正时跳过。",
    fixed:"按目标合约价值计算数量，仍受可开额度及风控上限约束。",
    margin:"以可用保证金和权益中较小的一项乘以预算比例，再按合约杠杆计算仓位。",
    expression:"公式返回可开数量百分比。可用 principal、equity、leverage、lot_size、price、mark、entry、side、capacity、adds 和已配置的因子。",
    settled:"在线使用同账户、同合约、原执行策略的结算记录。回测只用区间内已平仓的参考交易。样本不足时跳过开仓。"
  };
  const families={
    score:{title:"评分策略",native:["kelly","fixed"]},
    formula:{title:"基础执行",native:["ratio","expression"]},
    stage:{title:"分仓计划",native:["cap","margin"]},
    band:{title:"布林策略",native:["budget","loss","settled"]},
    template:{title:"历史模板",native:["template"]}
  };
  const common=Object.keys(parameters);
  for(const [name,group] of Object.entries(families)){
    group.choices=name==="template"?group.native:[...new Set([...common,...group.native])];
  }
  function fields(key,source){
    return key==="kelly"&&source==="history"?["fraction","min_trades"]:parameters[key];
  }
  function config(profile){
    const modules=profile?.execution_modules||profile?.a1_full;
    return (modules||profile?.rules||profile?.custom_position)?.sizing;
  }
  function describe(sizing){
    const pct=n=>Number.isFinite(n)?Number(n.toPrecision(12))+"%":"待填写";
    const value=n=>Number.isFinite(n)?n:"待填写";
    const detail={
      kelly:()=>(sizing.min_trades!=null?"历史样本 · 至少 "+value(sizing.min_trades)+" 笔":
        "自定义净胜率 "+pct(sizing.win_rate_pct)+" · 预估净盈亏比 "+value(sizing.reward_risk))+" · 系数 "+pct(sizing.fraction*100),
      fixed:()=>"目标 "+value(sizing.notional_usdt)+" USDT",
      margin:()=>pct(sizing.pct),
      ratio:()=>"可开数量的 "+pct(sizing.pct),
      ...Object.fromEntries(["expression","principal","equity","lot_formula","notional_formula"].map(k=>[k,()=>sizing.expression||"待填写"])),
      loss:()=>"权益的 "+pct(sizing.max_loss_pct),
      settled:()=>"系数 "+pct(sizing.fraction*100)+" · 至少 "+value(sizing.min_trades)+" 笔"
    };
    if(!sizing||!Object.hasOwn(detail,sizing.method))return "";
    return methods[sizing.method].title+" · "+detail[sizing.method]();
  }
  const routes={stage:"联动分仓",calibrated:"历史校准分仓"};
  const routeTitle=edit=>routes[edit.route]||families[edit.family].title;
  const literal=value=>typeof value==="string"&&/^(?:\d+(?:\.\d*)?|\.\d+)$/.test(value.trim())&&+value>0&&+value<=100;
  function create(profile){
    const p=profile?.custom_position,formula=profile?.rules,modules=profile?.execution_modules||profile?.a1_full;
    const family=!profile||profile.demo_atr||profile.id==="baseline"?"template":
      formula?"formula":profile.boll_combo&&!profile.direction_score&&p?"band":"score";
    const size=formula?.risk?.size;
    const route=!modules?"native":profile.execution_modules?.context&&!modules.calibrated?"stage":"calibrated";
    const initial=family==="template"?"template":family==="formula"?literal(size)?"ratio":"expression":
      family==="band"?p.kelly?"settled":p.max_loss_pct!=null?"loss":"budget":
      !modules&&p?.fixed_notional_usdt!=null?"fixed":"kelly";
    const saved=config(profile);
    if(saved&&!Object.hasOwn(parameters,saved.method))throw Error("无法识别仓位算法，请核对策略版本。");
    return {family,route,originalRoute:route,stageMethod:modules?.sizing?.method||(modules?.margin?"margin":"cap"),
      nativeMethod:!modules&&saved?saved.method:initial,
      originalSize:size,ratio:literal(size)?size:"",expression:literal(size)?"":size||""};
  }
  function resolve(edit,staged){
    const family=staged?"stage":edit.family,key=staged?edit.stageMethod:edit.nativeMethod;
    const shared=!families[family].native.includes(key);
    const method=shared&&sharedHelp[key]?{...methods[key],help:sharedHelp[key]}:methods[key];
    return {...families[family],family,key,method,shared};
  }
  function select(edit,staged,key,rule){
    if(!resolve(edit,staged).choices.includes(key))throw Error("当前执行方式不支持所选仓位算法");
    if(staged){edit.stageMethod=key;return;}
    if(edit.family==="formula"&&edit.nativeMethod!==key){
      const previous=edit.nativeMethod;
      if(families.formula.native.includes(previous))edit[previous]=rule.size;
      if(families.formula.native.includes(key)){
        rule.size=edit[key]||(key==="expression"?edit.ratio:literal(edit.expression)?edit.expression:"");
      }else if(!rule.size.trim()||previous==="ratio"&&!literal(rule.size)){
        // Native execution still validates the dormant size formula.
        rule.size=edit.originalSize;
      }
    }
    edit.nativeMethod=key;
  }
  return {create,resolve,select,methods,families,routes,routeTitle,literal,parameters,fields,config,describe};
})();

// Form-only helpers. The server stores signed factor thresholds in basis points.
const entryFactorMetrics={
  target_return_bps:"策略合约涨跌幅",btc_return_bps:"BTC 涨跌幅",relative_return_bps:"相对 BTC 强弱",formula_bps:"自定义公式",market_regime:"行情场景"
};
const entryFactorSides={short:"做空",long:"做多",both:"多空"};
const entryFactorOperators={lt:"<",lte:"≤",gt:">",gte:"≥"};
const factorLayers={regime:"市场状态识别",alpha:"交易信号",execution:"风险与执行"};
function sameCustomPosition(left,right){
  if(!left||!right)return !left&&!right;
  const forecast=left.kelly?.mode==="forecast"&&right.kelly?.mode==="forecast";
  const fixed=left.fixed_take_pct!=null&&left.fixed_take_pct===right.fixed_take_pct;
  return [...new Set([...Object.keys(left),...Object.keys(right)])].every(key=>{
    if(key==="sizing"){
      const a=left[key],b=right[key];
      if(!a||!b)return !a&&!b;
      return Object.keys(a).length===Object.keys(b).length&&Object.keys(a).every(k=>a[k]===b[k]);
    }
    if(key==="kelly")return sameKellySettings(left.kelly,right.kelly,fixed);
    if(key==="fixed_take_pct")return (left[key]??null)===(right[key]??null);
    if(key==="take_roe_pct"&&fixed)return true;
    if(key==="max_loss_pct")return forecast||(left[key]??null)===(right[key]??null);
    return left[key]===right[key];
  });
}
function sameKellySettings(a,b,fixed=false){
  if(!a||!b)return !a&&!b;
  if((a.mode??"settled")!==(b.mode??"settled")||(a.fraction??.25)!==(b.fraction??.25))return false;
  if(a.mode==="forecast")return (a.win_rate_pct??null)===(b.win_rate_pct??null)&&(fixed||(a.reward_risk??1.7)===(b.reward_risk??1.7));
  return (a.min_trades??30)===(b.min_trades??30)&&!!a.use_replay===!!b.use_replay;
}
function entryScoreActive(profile){return !!profile?.direction_score&&profile.direction_score.enabled!==false;}
const sceneKeys=["trend_up","trend_down","range"];
const sceneSides=["long","short"];
const scenePrefixes={trend_up:"up",trend_down:"down",range:"range"};
const emaDefaults={timeframe_minutes:60,fast_ema:50,slow_ema:200,slope_lookback:3};
const sceneRuleNames={boll_factor:"布林因子输出",signal:"仅原生布林触发",breakout:"突破前段高低点",pullback:"回穿前段收盘均价",mean_reversion:"布林均值回归",
  ema_pullback:"触及快 EMA 后收回",ema_retest:"穿过快 EMA 后回测确认",custom:"自定义因子条件"};
const sceneAllowed=(choice,side)=>choice==="both"||choice===side;
const currentEntryKind=profile=>profile?.boll_combo?"boll_combo":profile?.boll_short?"boll_short":"regime";
const isFilteringScene=rule=>rule.metric==="market_regime"&&(rule.mode||"filter")==="filter";
function legacySceneRow(profile,key,mode){
  const prefix=scenePrefixes[key],rule=profile[prefix+"_rule"]||"off";
  let side, longRule="off",shortRule="off",longConditions=[],shortConditions=[];
  if(mode!=="regime"){
    side=mode==="boll_short"?"short":comboDirectionValues(profile.boll_combo)[prefix+"_side"];
    longRule=mode==="boll_short"?"off":"signal";shortRule="signal";
  }else if(key==="range"){
    if(rule==="custom"){
      longConditions=profile.range_long_conditions||[];shortConditions=profile.range_short_conditions||[];
      longRule=longConditions.length?"custom":"off";shortRule=shortConditions.length?"custom":"off";
      side=longConditions.length?(shortConditions.length?"both":"long"):(shortConditions.length?"short":"off");
    }else{side=rule;longRule=shortRule="mean_reversion";}
  }else{
    const trend=key==="trend_up"?"long":"short";
    side=rule==="off"?"off":trend;
    if(trend==="long"){longRule=rule;longConditions=rule==="custom"?profile.up_conditions||[]:[];}
    else{shortRule=rule;shortConditions=rule==="custom"?profile.down_conditions||[]:[];}
  }
  return {side,long_rule:longRule,short_rule:shortRule,long_conditions:longConditions,short_conditions:shortConditions};
}
function editableScenePlan(profile,mode){
  const existing=currentEntryKind(profile)===mode?resolvedSignalRows(profile):null;
  const filters=(profile.entry_factors||[]).filter(isFilteringScene);
  return Object.fromEntries(sceneKeys.map(key=>{
    const row={...(existing?.[key]||legacySceneRow(profile,key,mode))};
    const allowed=sceneSides.filter(side=>sceneAllowed(row.side,side)&&filters.every(f=>!sceneAllowed(f.side,side)||f.regimes.includes(key)));
    row.side=allowed.length===2?"both":allowed[0]||"off";
    return [key,row];
  }));
}
const bandOutputs={cross_above_upper:"上穿上轨",cross_below_upper:"下穿上轨",cross_above_middle:"上穿中轨",cross_below_middle:"下穿中轨",cross_above_lower:"上穿下轨",cross_below_lower:"下穿下轨",above_upper:"连续收在上轨上方",below_upper:"连续收在上轨下方",above_middle:"连续收在中轨上方",below_middle:"连续收在中轨下方",above_lower:"连续收在下轨上方",below_lower:"连续收在下轨下方",reentry_from_upper:"从上轨外回到带内",reentry_from_lower:"从下轨外回到带内"};
const bandConfirmations={none:"无需附加确认",ema_pullback:"快 EMA 回踩确认",ema_retest:"快 EMA 突破回测确认",custom:"自定义因子条件"};
const bandDefaults={timeframes:[5,15],period:20,deviations:2,consecutive:1,signal_timing:"close",take_mode:"strategy",take_reference:"5m",take_percent:.5,take_fraction:1};
const bandIsQuote=(factor,output)=>factor?.signal_timing==="quote"&&!!output&&!/^(above|below)_/.test(output);
function projectedBands(profile){
  const legacy=profile?.boll_combo||profile?.boll_short,kind=currentEntryKind(profile),plan=editableScenePlan(profile||{},kind);
  if(!legacy)return {factors:profile?.boll_factors||[],plan};
  const combo=!!profile.boll_combo;
  const factor={...bandDefaults,id:"boll-1",name:combo?"多周期布林带":"布林上轨",timeframes:legacy.timeframes??(combo?[5,15,30,60]:[5,15]),
    period:legacy.period??20,deviations:legacy.deviations??2,consecutive:legacy.consecutive??1,signal_timing:legacy.signal_timing??"close",
    track_inactive:combo,take_mode:legacy.take_mode??"middle",take_reference:combo?"5m":"fastest",
    take_percent:legacy.take_percent??.5,take_fraction:legacy.take_fraction??(combo?1:.25)};
  for(const row of Object.values(plan))for(const side of sceneSides){
    const original=row[side+"_rule"];
    if(!original||original==="off")continue;
    const long=side==="long",output=combo?(legacy.trigger==="reentry"?(long?"reentry_from_lower":"reentry_from_upper"):(long?"cross_below_lower":"cross_above_upper")):"above_upper";
    row[side+"_rule"]="boll_factor";row[side+"_boll"]={factor_id:factor.id,output,confirm:original==="signal"?"none":original};
  }
  return {factors:[factor],plan};
}
function resolvedSignalRows(profile){
  if(!profile?.signal_plan)return profile?.regime_plan;
  const {directions,defaults,overrides}=profile.signal_plan;
  return Object.fromEntries(sceneKeys.map(k=>{
    const row={side:directions[k]};
    for(const s of sceneSides){
      const r=overrides?.[k]?.[s]||defaults[s];
      row[s+"_rule"]=r.rule;row[s+"_conditions"]=r.conditions||[];
      if(r.boll)row[s+"_boll"]=r.boll;
      if(r.confirmation)row[s+"_confirmation"]=r.confirmation;
    }
    return [k,row];
  }));
}
function normalizedSignal(r){
  const result={rule:r.rule,conditions:r.conditions||[]};
  if(r.boll)result.boll={factor_id:r.boll.factor_id,output:r.boll.output,signal_timing:/^(above|below)_/.test(r.boll.output)?"close":r.boll.signal_timing??"close",
    consecutive:r.boll.consecutive??1,track_inactive:r.boll.track_inactive??false,retry_after_filter:r.boll.retry_after_filter??true};
  if(r.confirmation)result.confirmation={rule:r.confirmation.rule,conditions:r.confirmation.conditions||[]};
  return result;
}
function signalEditorProjection(profile){
  const {factors,plan}=projectedBands(profile);
  const exits=(profile?.band_exits??factors.filter(f=>f.take_mode&&f.take_mode!=="strategy").map(f=>({
    factor_id:f.id,take_mode:f.take_mode,take_reference:f.take_reference??"5m",take_percent:f.take_percent??.5,take_fraction:f.take_fraction??1
  })));
  if(profile?.signal_plan)return {factors,exits,layout:profile.signal_plan};
  const layout={directions:{},defaults:{},overrides:{}},rules={};
  for(const k of sceneKeys){
    const row=plan[k];layout.directions[k]=row.side;rules[k]={};
    for(const side of sceneSides){
      const rule=row[side+"_rule"],conditions=row[side+"_conditions"]||[],old=row[side+"_boll"];
      const src={rule,conditions:rule==="custom"?conditions:[]};
      if(old){
        const f=factors.find(item=>item.id===old.factor_id)||{};
        src.boll={factor_id:old.factor_id,output:old.output,signal_timing:old.signal_timing??f.signal_timing,
          consecutive:old.consecutive??f.consecutive,track_inactive:old.track_inactive??f.track_inactive,retry_after_filter:old.retry_after_filter};
        if(old.confirm&&old.confirm!=="none")src.confirmation={rule:old.confirm,conditions:old.confirm==="custom"?conditions:[]};
      }
      rules[k][side]=normalizedSignal(src);
    }
  }
  for(const side of sceneSides){
    const enabled=sceneKeys.filter(k=>sceneAllowed(layout.directions[k],side));
    const pool=(enabled.length?enabled:sceneKeys).map(k=>rules[k][side]);
    const ids=pool.map(r=>JSON.stringify(r));
    let best=0;const count=id=>ids.filter(x=>x===id).length;
    for(let n=1;n<pool.length;n++)if(count(ids[n])>count(ids[best]))best=n;
    layout.defaults[side]=pool[best];
    for(const k of sceneKeys)if(JSON.stringify(rules[k][side])!==ids[best]){
      (layout.overrides[k]||={})[side]=rules[k][side];
    }
  }
  return {factors,exits,layout};
}
function intrabarKdjScore(model){
  return model?.enabled!==false&&model?.factors?.some(f=>f.metric==="kdj"&&f.weight>0&&f.kdj_parameters?.mode==="line_gap")===true;
}
function tradeTapeScore(profile){
  return profile?.score_timing==="intrabar"||intrabarKdjScore(profile?.direction_score);
}
function currentSignalSources(profile){
  if(entryScoreActive(profile)){
    const quote=tradeTapeScore(profile);
    return {quote,close:!quote};
  }
  if(profile?.boll_combo)return {quote:profile.boll_combo.signal_timing==="quote",close:profile.boll_combo.signal_timing!=="quote"};
  const plan=resolvedSignalRows(profile);
  if(!plan)return {quote:false,close:true};
  const flags={quote:false,close:false};
  for(const row of Object.values(plan))for(const side of sceneSides){
    if(!sceneAllowed(row.side,side))continue;
    const ref=row[side+"_boll"],factor=profile?.boll_factors?.find(f=>f.id===ref?.factor_id);
    const quote=row[side+"_rule"]==="boll_factor"&&bandIsQuote({signal_timing:ref?.signal_timing??factor?.signal_timing},ref?.output);
    flags[quote?"quote":"close"]=true;
  }
  return flags;
}
function signalQuoteUsed(profile){return currentSignalSources(profile).quote;}
function closeRouteUsed(profile){return currentSignalSources(profile).close;}
function sameBandSetup(left,right){
  const ordered=profile=>{
    const bands=(profile.boll_factors||[]).map(f=>[f.id,f.name,f.timeframes,f.period,f.deviations,f.signal_timing,
      f.consecutive,f.take_mode,f.take_reference,f.take_percent,f.take_fraction,!!f.track_inactive]);
    const rows=resolvedSignalRows(profile),plan=rows?sceneKeys.map(k=>{
      const row=rows[k];
      return [row.side,...sceneSides.map(s=>{
        const ref=row[s+"_boll"];return [row[s+"_rule"],row[s+"_conditions"]||[],ref?[ref.factor_id,ref.output,ref.confirm||"none"]:null];
      })];
    }):null;
    const native=profile.signal_plan;
    const layout=native?[sceneSides.map(s=>normalizedSignal(native.defaults[s])),sceneKeys.map(k=>sceneSides.map(s=>
      native.overrides?.[k]?.[s]?normalizedSignal(native.overrides[k][s]):null))]:null;
    const exits=(profile.band_exits??[]).map(e=>[e.factor_id,e.take_mode,e.take_reference,e.take_percent,e.take_fraction]);
    const scoreDirections=profile.score_directions?sceneKeys.map(k=>profile.score_directions[k]):null;
    return JSON.stringify([bands,plan,layout,exits,scoreDirections]);
  };
  return ordered(left)===ordered(right);
}
function bandDefinitionSummary(f){
  return f.name+" · BOLL("+f.period+", "+f.deviations+") · "+f.timeframes.map(bollTime).join("、");
}
let bandFieldIndex=0;
function bandField(box,caption,input,hint){
  const label=el("label",caption),help=el("small",hint,"field-hint");
  help.id="band-input-help-"+(++bandFieldIndex);input.setAttribute("aria-label",caption);input.setAttribute("aria-describedby",help.id);
  label.append(input,help);box.append(label);return label;
}
function bandSelect(box,caption,choices,value,hint){
  const input=el("select");options(input,choices);input.value=value;bandField(box,caption,input,hint);return input;
}
let activeSceneForm=null;
function sceneForm(){return activeSceneForm;}
function implicitScoreDirection(profile){
  if(!entryScoreActive(profile)||profile.score_directions||profile.signal_plan||profile.regime_plan||profile.boll_combo)return null;
  return profile.boll_short?"short":"both";
}
function draftScoreDirections(profile){
  if(profile?.boll_combo&&!profile.direction_score){
    const {up_side,down_side,range_side}=profile.boll_combo;
    return {trend_up:up_side,trend_down:down_side,range:range_side};
  }
  if(profile?.score_directions)return {...profile.score_directions};
  const implicit=implicitScoreDirection(profile);
  const rows=editableScenePlan(profile||{},currentEntryKind(profile));
  const filters=(profile?.entry_factors||[]).filter(isFilteringScene);
  return Object.fromEntries(sceneKeys.map(key=>{
    if(!implicit)return [key,rows[key].side];
    const allowed=sceneSides.filter(side=>sceneAllowed(implicit,side)&&filters.every(f=>!sceneAllowed(f.side,side)||f.regimes.includes(key)));
    return [key,allowed.length===2?"both":allowed[0]||"off"];
  }));
}
function localScoreFactor(factor,profile){
  // Old libraries stored the measurement inputs separately from the score transformation.
  const result=JSON.parse(JSON.stringify(factor));
  if(factor.metric==="shared_return"){
    const source=profile.return_metrics.find(item=>item.id===factor.metric_id);
    result.metric=source.metric;
    if(source.metric==="formula_bps")result.formula=source.formula;
    else result.lookback_minutes=source.lookback_minutes;
    delete result.metric_id;
  }else if(factor.metric==="shared_boll"){
    const spec=factor.factor_id==="@strategy_boll"?(profile.boll_combo||profile.boll_short):
      profile.boll_factors.find(item=>item.id===factor.factor_id);
    result.metric="boll_position";
    result.timeframes=[...(spec.timeframes??(profile.boll_combo?[5,15,30,60]:[5,15]))];
    result.period=spec.period??20;result.deviations=spec.deviations??2;
    delete result.factor_id;
  }
  return result;
}
function legacyScoreLinks(profile){
  return !!profile?.regime_score?.factors.some(f=>!f.metric);
}
function editableScoreModels(profile,preset){
  if(!profile)return {};
  const entry=profile.direction_score||preset?.direction_score;
  if(!entry)return {};
  const market=profile.regime_score;
  const library=new Map(entry.factors.map(f=>[f.name,f]));
  const references=new Set((market?.factors||[]).filter(f=>!f.metric).map(f=>f.name));
  const marketFactors=market?market.factors.map(f=>localScoreFactor(f.metric?f:{...library.get(f.name),weight:f.weight},profile)):
    [{name:"高周期 EMA 趋势",metric:"ema_trend",scoring:"formula",score_formula:"100 * x",weight:100}];
  let entryFactors=entry.factors.filter(f=>!(f.weight===0&&references.has(f.name)));
  // A legacy market-only model can have no entry definitions left after the split.
  if(!entryFactors.length&&entry.enabled===false)entryFactors=preset?.direction_score?.factors||[];
  const direction={...entry,factors:entryFactors.map(f=>localScoreFactor(f,profile))};
  delete direction.enabled;
  if(entry.ema_config)direction.ema_config={...entry.ema_config};
  else if((!market||references.size)&&direction.factors.some(f=>f.metric==="ema_trend")){
    direction.ema_config={...emaDefaults,...profile.regime_config};
  }
  return {direction,regime:{up_threshold:market?.up_threshold??40,down_threshold:market?.down_threshold??-40,factors:marketFactors}};
}
function readScoreDirections(){return Object.fromEntries(sceneKeys.map(key=>[key,sceneForm().rows[key].direction.value]));}
function buildSceneForms(profile){
  const directions=$("scene-direction-rows"),grid=el("div",undefined,"field-grid three");
  directions.replaceChildren(grid);
  const values=draftScoreDirections(profile);activeSceneForm={rows:{}};
  for(const key of sceneKeys){
    const direction=bandSelect(grid,factorRegimes[key],{long:"只做多",short:"只做空",both:"双向",off:"暂停开仓"},values[key],"按本场景允许的方向筛选开仓信号。");
    direction.id="scene-"+key+"-side";activeSceneForm.rows[key]={direction};
  }
}
function updateSceneForms(locked,demo){
  $("scene-directions").disabled=locked||demo;
}
const factorModes={filter:"过滤",observe:"仅观察",off:"关闭"};
const factorRegimes={trend_up:"上涨趋势",trend_down:"下跌趋势",range:"震荡"};
const allFactorRows=()=>all("#profile-form .entry-factor-row").sort((a,b)=>Number(a.dataset.order)-Number(b.dataset.order));
const builtinModes={inherit:"沿用原策略",filter:"过滤",observe:"仅观察",off:"关闭"};
const builtinTypes={btc:"btc_shock",probability:"entry_risk_probability",shift:"price_shift"};

function sameEntryFactors(a,b){
  const left=a||[],right=b||[];
  return left.length===right.length&&left.every((r,i)=>{
    const s=right[i];
    if((r.layer||"alpha")!==(s.layer||"alpha")||(r.mode||"filter")!==(s.mode||"filter"))return false;
    if(!["name","metric","side","op","value"].every(key=>r[key]===s[key]))return false;
    if(r.metric==="market_regime")return Object.keys(factorRegimes).every(k=>r.regimes?.includes(k)===s.regimes?.includes(k));
    return r.metric==="formula_bps"?r.formula===s.formula:r.lookback_minutes===s.lookback_minutes;
  });
}
function entryFactorText(factor,includeStage=true){
  const value=Number.isFinite(factor.value)?Number((factor.value/100).toPrecision(15)):"—";
  const stage=includeStage?factorLayers[factor.layer||"alpha"]+" · ":"";
  const prefix=stage+factorModes[factor.mode||"filter"]+" · "+(factor.name||"未命名因子")+"（"+entryFactorSides[factor.side]+"） ";
  if(factor.metric==="market_regime")return prefix+(factor.regimes||[]).map(r=>factorRegimes[r]).join("、");
  const formula=factor.metric==="formula_bps",unit=formula||factor.metric==="relative_return_bps"?" 个百分点":"%";
  const expression=formula?(factor.formula||"待填写公式"):entryFactorMetrics[factor.metric]+" · "+factor.lookback_minutes+" 分钟";
  return prefix+expression+" "+entryFactorOperators[factor.op]+" "+value+unit;
}
function parseEntryFormula(formula){
  const source=formula.trim();
  if(!source||formula.length>192)return {error:"请填写不超过 192 个字符的计算式。"};
  const term=/\s*([+-]?)\s*(?:([0-9]+(?:\.[0-9]*)?|\.[0-9]+)\s*\*\s*)?(target|btc)\s*\(\s*(5|15|30|60)\s*\)\s*/y;
  const terms=[];
  while(term.lastIndex<source.length){
    const match=term.exec(source);
    if(!match||(terms.length&&!match[1]))return {error:"请用 + 或 - 连接 target(窗口) 或 btc(窗口)，例如 target(5) - 0.5 * btc(15)。"};
    const weight=Number(match[2]??1);
    if(weight>1000)return {error:"每项权重须在 0 至 1000 之间。"};
    terms.push([match[3],Number(match[4]),match[1]==="-"?-weight:weight]);
    if(terms.length>4)return {error:"一个公式最多使用四项，可移除或合并一项。"};
  }
  return {terms};
}
function entryFormulaIssue(formula){return parseEntryFormula(formula).error||"";}

// These comparisons describe the draft. They never change a field or its validity.
function factorComparison(rule,isBtc){
  if(!Number.isFinite(rule.value))return null;
  let terms;
  if(rule.metric==="formula_bps")terms=parseEntryFormula(rule.formula||"").terms;
  else{
    const n=rule.lookback_minutes;
    const metrics={target_return_bps:[["target",n,1]],btc_return_bps:[["btc",n,1]],
      relative_return_bps:[["target",n,1],["btc",n,-1]]};
    terms=metrics[rule.metric];
  }
  if(!terms)return null;
  const weights=new Map();
  for(const [source,minutes,weight] of terms){
    const key=(isBtc?"btc":source)+":"+minutes;
    weights.set(key,(weights.get(key)||0)+weight);
  }
  const active=[...weights].filter(([,weight])=>weight!==0).sort(([a],[b])=>a.localeCompare(b));
  if(!active.length)return {constant:true};
  const scale=active[0][1],value=rule.value/scale;
  if(!Number.isFinite(value))return null;
  const key=active.map(([term,weight])=>term+"="+weight/scale).join(",");
  const reversed={lt:"gt",lte:"gte",gt:"lt",gte:"lte"};
  return {key,op:scale<0?reversed[rule.op]:rule.op,value};
}
function comboDirectionValues(existing,release=false){
  if(!existing||release)return {up_side:"both",down_side:"both",range_side:"both"};
  // Old partial combinations were read using these defaults.
  return {up_side:existing.up_side??"long",down_side:existing.down_side??"short",range_side:existing.range_side??"both"};
}
function hasLegacyComboDirections(rule){
  return !!rule&&Object.values(comboDirectionValues(rule)).some(side=>side!=="both");
}
function candidateScopes(profile){
  const scopes=[];
  if(profile.score_directions)return sceneKeys.flatMap(k=>sceneSides.filter(s=>sceneAllowed(profile.score_directions[k],s)).map(s=>scenePrefixes[k]+"."+s));
  const implicit=implicitScoreDirection(profile);
  if(implicit)return sceneKeys.flatMap(k=>sceneSides.filter(s=>sceneAllowed(implicit,s)).map(s=>scenePrefixes[k]+"."+s));
  if(profile.regime_plan){
    for(const key of sceneKeys)for(const side of sceneSides){
      if(sceneAllowed(profile.regime_plan[key]?.side,side))scopes.push(scenePrefixes[key]+"."+side);
    }
    return scopes;
  }
  const direction=profile.boll_combo?comboDirectionValues(profile.boll_combo):null;
  for(const regime of ["up","down","range"]){
    let side=direction?.[regime+"_side"];
    if(profile.boll_short)side="short";
    if(!side){
      const rule=profile[regime+"_rule"];
      if(rule==="off")continue;
      if(regime!=="range")side=regime==="up"?"long":"short";
      else if(rule==="custom"){
        for(const direction of ["long","short"])if(profile["range_"+direction+"_conditions"]?.length)scopes.push(regime+"."+direction);
        continue;
      }else side=rule;
    }
    for(const direction of ["long","short"])if(side===direction||side==="both")scopes.push(regime+"."+direction);
  }
  return scopes;
}
function comparisonRelation(a,b){
  const upper=op=>op==="lt"||op==="lte",strict=op=>op==="lt"||op==="gt";
  if(upper(a.op)!==upper(b.op)){
    const high=upper(a.op)?a:b,low=upper(a.op)?b:a;
    return low.value>high.value||(low.value===high.value&&(strict(low.op)||strict(high.op)))?"两项没有共同可通过的取值":"";
  }
  if(a.value===b.value&&a.op===b.op)return "两项重复，边界也相同";
  const aTighter=a.value===b.value?strict(a.op):upper(a.op)?a.value<b.value:a.value>b.value;
  return "「"+(aTighter?a:b).name+"」更严格，已覆盖另一项"+(a.value===b.value?"，到达边界时结果不同":"");
}
function strategyOverlapNotes(profile,symbol,defaults){
  if(profile.signal_plan)profile={...profile,regime_plan:resolvedSignalRows(profile)};
  const scopes=candidateScopes(profile);
  const quoteScopes=new Set(!entryScoreActive(profile)&&profile.boll_combo?.signal_timing==="quote"?scopes:[]);
  if(!entryScoreActive(profile)&&profile.regime_plan)for(const key of sceneKeys)for(const side of sceneSides){
    const row=profile.regime_plan[key],ref=row?.[side+"_boll"];
    if(ref&&row[side+"_rule"]==="boll_factor"&&bandIsQuote({signal_timing:ref.signal_timing??profile.boll_factors?.find(f=>f.id===ref.factor_id)?.signal_timing},ref.output))quoteScopes.add(scenePrefixes[key]+"."+side);
  }
  const isBtc=symbol==="BTC_USDT",notes=new Set(),rules=[],sceneRules=[];
  const bySide=(side,allowed=scopes)=>allowed.filter(scope=>side==="both"||scope.endsWith("."+side));
  const scopeText=shared=>{
    const sides=[...new Set(shared.map(scope=>scope.split(".")[1]))];
    const regimes=[...new Set(shared.map(scope=>scope.split(".")[0]))];
    return (regimes.length===3?"":regimes.map(regime=>comboRegimes[regime]).join("、"))+sides.map(side=>entryFactorSides[side]).join("、");
  };
  for(const [i,rule] of (profile.entry_factors||[]).entries()){
    if(rule.mode==="off"||rule.mode==="observe")continue;
    const active=bySide(rule.side),name=rule.name||"因子 "+(i+1);
    if(!active.length){
      notes.add("「"+name+"」适用于"+entryFactorSides[rule.side]+"。当前信号规则不会产生这一方向的候选。");
      continue;
    }
    if(rule.metric==="market_regime"){
      if(!rule.regimes?.length)continue;
      const labels={trend_up:"up",trend_down:"down",range:"range"};
      const scenes=new Set(rule.regimes.map(key=>labels[key]));
      const allowed=active.filter(scope=>scenes.has(scope.split(".")[0]));
      if(!profile.regime_plan&&hasLegacyComboDirections(profile.boll_combo)){
        const where=scopeText(active),permitted=new Set(active.map(scope=>scope.split(".")[0]));
        if(!allowed.length)notes.add("「"+name+"」与旧版方向限制允许的"+where+"场景没有交集，这些候选会被该项拦截。");
        else if(allowed.length===active.length){
          const exact=scenes.size===permitted.size;
          notes.add("「"+name+"」"+(exact?"与旧版方向限制允许的"+where+"场景完全重合":"已包含旧版方向限制允许的所有"+where+"场景")+"，这些候选的场景均满足。");
        }
      }
      sceneRules.push({name,active,allowed});
      continue;
    }
    const comparison=factorComparison(rule,isBtc);
    if(!comparison)continue;
    if(comparison.constant){
      const pass={lt:0<rule.value,lte:0<=rule.value,gt:0>rule.value,gte:0>=rule.value}[rule.op];
      notes.add("「"+name+"」"+(isBtc?"在 BTC_USDT 上":"的")+"计算结果恒为 0。取得所需样本后，"+scopeText(active)+"候选"+(pass?"始终通过":"全部被拦截")+"。");
      continue;
    }
    for(const timing of ["quote","close"]){
      const subset=active.filter(scope=>quoteScopes.has(scope)===(timing==="quote"));
      if(subset.length)rules.push({...comparison,name,layer:rule.layer||"alpha",scopes:subset,timing});
    }
  }
  for(const [i,a] of sceneRules.entries())for(const b of sceneRules.slice(i+1)){
    const common=a.active.filter(scope=>b.active.includes(scope));
    if(!common.length)continue;
    const left=common.filter(scope=>a.allowed.includes(scope)),right=common.filter(scope=>b.allowed.includes(scope));
    const intersection=left.filter(scope=>b.allowed.includes(scope));
    const prefix=scopeText(common)+"时，「"+a.name+"」与「"+b.name+"」";
    if(!intersection.length)notes.add(prefix+"没有共同可通过的行情场景。");
    else if(intersection.length===left.length&&intersection.length===right.length)notes.add(prefix+"允许的行情场景重复。");
    else if(intersection.length===left.length||intersection.length===right.length){
      notes.add(prefix+"中，「"+(intersection.length===left.length?a.name:b.name)+"」的场景更严格，两者同时生效时只保留"+scopeText(intersection)+"。");
    }else notes.add(prefix+"的行情场景部分重合，同时生效时只保留"+scopeText(intersection)+"。");
  }
  const effective=key=>profile.score_only&&["btc_shock_fraction","max_atr_fraction"].includes(key)?null:profile.market_filters?.[key]??defaults?.[key];
  const btc=effective("btc_shock_fraction");
  const btcMode=profile.builtin_factors?.btc_shock||"inherit",btcSide=profile.builtin_factors?.btc_shock_side||"both";
  if(Number.isFinite(btc)&&btc>0&&(btcMode==="inherit"||btcMode==="filter")){
    const name="已收盘 BTC 逆向波动"+(profile.market_filters?.btc_shock_fraction==null?"（继承）":"");
    for(const side of ["short","long"]){
      const legacyRange=!entryScoreActive(profile)&&!profile.regime_plan&&!profile.boll_short&&!profile.boll_combo&&btcMode==="inherit"&&btcSide==="both";
      const active=bySide(btcSide).filter(scope=>scope.endsWith("."+side)||(legacyRange&&scope.startsWith("range.")));
      rules.push({key:"btc:5=1",name,builtInBtc:true,op:side==="short"?"lt":"gt",value:(side==="short"?1:-1)*marketFilterDisplay(btc,10000),scopes:active,timing:"close"});
    }
  }
  const atr=effective("max_atr_fraction");
  if(Number.isFinite(atr)&&atr>0)rules.push({key:"atr",op:"lt",value:marketFilterDisplay(atr,10000),name:"ATR 上限",scopes,timing:"close"});
  const checks=[];
  if(!entryScoreActive(profile)&&profile.regime_plan){
    for(const key of sceneKeys)for(const side of sceneSides){
      const row=profile.regime_plan[key];
      if(sceneAllowed(row.side,side)&&(row[side+"_rule"]==="custom"||row[side+"_boll"]?.confirm==="custom"))checks.push([scenePrefixes[key],side,factorRegimes[key]+entryFactorSides[side],row[side+"_conditions"]]);
    }
  }else if(!entryScoreActive(profile)&&!profile.boll_combo&&!profile.boll_short){
    for(const [key,title] of Object.entries({up_conditions:"上涨做多",down_conditions:"下跌做空",range_long_conditions:"震荡做多",range_short_conditions:"震荡做空"})){
      const prefix=key.split("_")[0];
      if(profile[prefix+"_rule"]==="custom")checks.push([prefix,key.startsWith("up")||key.includes("long")?"long":"short",title,profile[key]]);
    }
  }
  for(const [regime,side,title,items] of checks){
      for(const [i,rule] of (items||[]).entries()){
        const field={eth_return_bps:isBtc?"btc:5=1":"target:5=1",btc_return_bps:"btc:5=1",atr_bps:"atr",rsi14:"rsi14",volume_ratio:"volume_ratio"}[rule.field];
        if(field&&Number.isFinite(rule.value))rules.push({key:field,name:title+"条件 "+(i+1),op:rule.op,value:rule.value,scopes:[regime+"."+side],timing:"close"});
      }
  }
  for(const [i,a] of rules.entries())for(const b of rules.slice(i+1)){
    if(a.key!==b.key||(a.builtInBtc&&b.builtInBtc))continue;
    const overlap=a.scopes.filter(scope=>b.scopes.includes(scope));
    if(!overlap.length)continue;
    if(a.timing!==b.timing){
      notes.add("「"+a.name+"」与「"+b.name+"」使用不同采样时点。自定义因子取盘中滚动报价，内置规则取已收盘 5 分钟 K 线，两项可分别拦截。");
      continue;
    }
    const relation=comparisonRelation(a,b);
    if(relation){
      const crossLayer=a.layer&&b.layer&&a.layer!==b.layer;
      notes.add(scopeText(overlap)+"时，「"+a.name+"」与「"+b.name+"」"+relation+"。"+
        (crossLayer?"两项分别在「"+factorLayers[a.layer]+"」和「"+factorLayers[b.layer]+"」阶段判定。":""));
    }
  }
  return [...notes];
}
function renderStrategyOverlaps(notes){
  const key=JSON.stringify(notes);
  const panel=$("strategy-review-overlap");
  if(panel.dataset.notes===key)return;
  panel.dataset.notes=key;panel.hidden=!notes.length;panel.replaceChildren();
  if(!notes.length)return;
  const list=el("ul");
  for(const note of notes)list.append(el("li",note));
  panel.append(el("strong","条件提示 · "+notes.length+" 项"),list);
}
function sameBuiltinFactors(a={},b={}){
  for(const key of Object.values(builtinTypes)){
    if((a?.[key]||"inherit")!==(b?.[key]||"inherit")||(a?.[key+"_side"]||"both")!==(b?.[key+"_side"]||"both"))return false;
  }
  return (a?.price_shift_bps??null)===(b?.price_shift_bps??null)&&(a?.price_shift_basis||"absolute")===(b?.price_shift_basis||"absolute");
}
function sceneDirectionSummary(layout){
  const groups=new Map();
  for(const k of sceneKeys){
    const direction=layout.directions[k];
    if(!groups.has(direction))groups.set(direction,[]);
    groups.get(direction).push(factorRegimes[k]);
  }
  return [...groups].map(([direction,names])=>(names.length===sceneKeys.length?"全部场景":names.join("、"))+
    " · "+(entryFactorSides[direction]||"暂停开仓")).join("。");
}
function signalSummaryRows(layout,factors){
  const rows=[];
  function describe(branch){
    const ref=branch?.boll,parts=[];
    if(ref){
      const f=factors.find(item=>item.id===ref.factor_id);
      if(factors.length>1)parts.push(f?.name||ref.factor_id);
      parts.push(bandIsQuote(ref,ref.output)?"盘口":"收盘",bandOutputs[ref.output]);
    }else parts.push(sceneRuleNames[branch?.rule]||"停用");
    if(branch?.confirmation)parts.push("附加确认 "+(sceneRuleNames[branch.confirmation.rule]||branch.confirmation.rule));
    return parts.join(" · ");
  }
  for(const side of sceneSides){
    const allowed=sceneKeys.filter(k=>sceneAllowed(layout.directions[k],side));
    const inherits=allowed.some(k=>!layout.overrides?.[k]?.[side]),base=layout.defaults[side];
    if(inherits)rows.push("默认"+entryFactorSides[side]+" · "+describe(base));
    for(const k of allowed){
      const override=layout.overrides?.[k]?.[side];
      if(!override)continue;
      const equal=inherits&&JSON.stringify(normalizedSignal(override))===JSON.stringify(normalizedSignal(base));
      rows.push(factorRegimes[k]+entryFactorSides[side]+"覆盖 · "+(equal?"与当前默认相同":describe(override)));
    }
  }
  return rows;
}
function profileFactorSummary(profile,defaults){
  if(profile?.a1_full){
    const c=profile.a1_full;
    return "15 分钟 UT Bot ("+(c.ut_key??1)+", "+(c.ut_period??6)+")"+(c.trigger==="ut"?"":" · Hull "+(c.hull??144))+
      (c.filter==="raw"?"":" · 方向评分")+(c.filter==="basis"?"与基差":"")+" · 首仓 "+(c.pilot??20)+"%"+(c.rescue==="off"?"":" · 分级减仓");
  }
  const decisions=profile?.rules||profile?.decision_rules;
  const filters=decisions?[["market","过滤"],["long","开多"],["short","开空"],["exit_long","平多"],["exit_short","平空"]]
    .map(([key,label])=>label+" "+(typeof groupSummary==="function"?groupSummary(decisions.groups[key]):decisions.groups[key].rows.length+" 项")):[];
  if(profile?.rules){
    const m=profile.rules;
    return [m.indicator_library.length+" 个因子",m.timing==="intrabar"?"盘中采样":"收盘确认",
      ...filters].join(" · ");
  }
  profile=typeof expandSharedMetrics==="function"?expandSharedMetrics(profile):profile;
  const settings=profile.builtin_factors||{},rows=decisions?["条件周期 "+decisions.minutes+" 分钟",...filters]:[];
  if(profile.regime_score)rows.push(regimeScoreSummary(profile.regime_score,profile.direction_score));
  if(entryScoreActive(profile))rows.push(directionScoreSummary(profile.direction_score,profile.score_timing));
  else if(profile.signal_plan||profile.regime_plan||profile.boll_combo||profile.boll_short||profile.boll_factors?.length||profile.up_rule){
    const {layout,factors}=signalEditorProjection(profile);
    rows.push(...factors.map(bandDefinitionSummary),...signalSummaryRows(layout,factors));
  }
  if(profile.score_only)return rows.join(" / ");
  rows.push(...(profile.entry_factors||[]).map(rule=>entryFactorText(rule)));
  for(const [key,label] of [["btc_shock","交易信号 · BTC 逆向涨跌"],["entry_risk_probability","交易信号 · 逆向概率"],["price_shift","风险与执行 · 报价偏移"]]){
    const threshold=profile.market_filters?.btc_shock_fraction??defaults?.btc_shock_fraction;
    let mode=settings[key]||"inherit";
    if(mode==="inherit")mode=key==="btc_shock"||profile.entry_risk_mode==="forecast"?"filter":"off";
    if(key==="btc_shock"&&threshold===0)mode="off";
    const details=[builtinModes[mode]];
    if(mode!=="off"){
      details.push(entryFactorSides[settings[key+"_side"]||"both"]);
      if(key==="btc_shock")details.push(numeric(threshold)?measure(threshold,"fraction"):"继承系统门槛");
      if(key==="entry_risk_probability")details.push(riskDescription(riskConfigFor(profile)));
      if(key==="price_shift")details.push((settings.price_shift_basis==="adverse_only"?"不利方向":"绝对偏移")+" "+measure(settings.price_shift_bps??riskConfigFor(profile).adverse_bps,"bps"));
    }
    rows.push(label+" · "+details.join(" · "));
  }
  return rows.join(" / ");
}
const draftAtrRead={symbol:null,data:null,flight:null,error:"",nextRead:0,timer:null};
const atrRefreshMs=15000;
const atrFinite=value=>typeof value==="number"&&Number.isFinite(value);
function atrPreviewNumber(value,unit="usdt",compare=null){
  const size=Math.abs(value),places=unit==="percent"?4:size>=10?3:4;
  const magnitude=size>0?Math.floor(Math.log10(size))+1:1;
  let digits=Math.min(17,Math.max(unit==="percent"?4:5,magnitude+places));
  // Keep two genuinely different values on opposite sides of a boundary distinguishable.
  if(atrFinite(compare)&&value!==compare){
    while(digits<17&&Number(value.toPrecision(digits))===Number(compare.toPrecision(digits)))digits++;
  }
  return value.toLocaleString("en-US",{maximumSignificantDigits:digits,notation:size>0&&(size<1e-7||size>=1e18)?"scientific":"standard"});
}
function atrDistanceText(distance,price){
  const amount=atrPreviewNumber(distance)+" USDT";
  return atrFinite(price)&&price>0?amount+"（"+atrPreviewNumber(distance/price*100,"percent")+"%）":amount;
}
function renderDraftAtrPreview(symbol,quoteMode,now,plan,realtime=false){
  const data=draftAtrRead.data,price=realtime?data?.forming_price:quoteMode?data?.mid_price:data?.close_price;
  const atr=realtime?data?.forming_atr_usdt:data?.atr_usdt;
  const paired=atrFinite(data?.bar_close)&&atrFinite(data?.quote_ts)&&data.quote_ts>=data.bar_close&&data.quote_ts<data.bar_close+300;
  const hasPrice=atrFinite(price)&&price>0&&(realtime||!quoteMode||paired),hasAtr=atrFinite(atr)&&atr>=0;
  const multiple=$("demo-multiple").valueAsNumber;
  const forecast=plan?.kelly?.mode==="forecast",rewardRisk=plan?.kelly?.reward_risk;
  const fixed=plan?.fixed_take_pct,usesFixed=fixed!=null;
  const brackets=$("draft-bracket-table");
  brackets.hidden=true;
  if(plan?.fixed_stop_pct!=null){
    const level=plan.fixed_stop_pct;
    const stop=hasPrice?atrDistanceText(price*level/100,price):"等待参考价格";
    txt("draft-atr-title","固定百分比止盈止损");
    txt("draft-atr-values","参考止损距离 "+stop);
    txt("draft-stop-actual","成交均价逆向 "+level+"%");
    txt("draft-take-actual",usesFixed?"成交均价顺向 "+fixed+"%":"按初始风险倍数止盈");
    txt("draft-atr-result","开仓成交后绑定止盈止损价。");
    txt("draft-atr-source",symbol||"待选合约");
    return;
  }
  const venue=QuantDesk.platform(QuantDesk.venue());
  txt("draft-atr-title",forecast?"止盈止损预览 · "+venue+" "+QuantDesk.label():QuantDesk.label()+"预览 · ATR(14)");
  const basis=realtime?"盘中最新成交价":quoteMode?"盘口中间价":"5 分钟收盘价";
  const currentBars=data?.bars_current===true&&data.bar_close===Math.floor(now/300)*300;
  const currentQuote=data?.quote_current===true&&paired&&atrFinite(data.quote_max_age)&&
    now-data.quote_ts>=0&&now-data.quote_ts<=data.quote_max_age;
  const ratio=hasPrice&&hasAtr&&atrFinite(atr/price)?atr/price:null;
  const boundary=Math.floor(now/300)*300;
  const currentSnapshot=atrFinite(data?.as_of)&&data.as_of>=boundary&&data.as_of<=now+5;
  const formingCurrent=atrFinite(data?.forming_as_of)&&data.forming_as_of>=boundary&&data.forming_as_of<=now&&now-data.forming_as_of<=data.quote_max_age;
  const currentAtr=currentSnapshot&&currentBars&&(!realtime||formingCurrent);
  const current=currentSnapshot&&(realtime?formingCurrent:currentBars&&(!quoteMode||currentQuote));
  const details=[symbol||"待选合约",realtime?"盘中模式":quoteMode?"盘口模式":"收盘模式"];
  if(hasAtr)details.push("ATR(14) "+atrPreviewNumber(atr,"usdt")+" USDT");
  if(hasPrice)details.push((!current?"上次"+basis:forecast?"参考入场价（"+basis+"）":basis)+" "+atrPreviewNumber(price)+" USDT");
  if(ratio!==null&&current&&!forecast)details.push("实测占比 "+atrPreviewNumber(ratio*100,"percent")+"%");
  txt("draft-atr-values",details.join(" · "));
  const source=[venue+" "+QuantDesk.label()];
  if(atrFinite(data?.bar_close))source.push("5 分钟 K 线收盘 "+marketClock(data.bar_close));
  if(realtime&&atrFinite(data?.forming_as_of))source.push("当前 K 线观测 "+marketClock(data.forming_as_of));
  else if(quoteMode&&atrFinite(data?.quote_ts))source.push("盘口报价 "+marketClock(data.quote_ts));
  if(atrFinite(data?.as_of))source.push("行情快照 "+marketClock(data.as_of));
  const usable=symbol&&!draftAtrRead.error&&currentAtr&&hasAtr&&atr>0;
  const referencePrice=symbol&&!draftAtrRead.error&&hasPrice&&current?price:null;
  const validStop=atrFinite(multiple)&&multiple>=0.05&&multiple<=100;
  const validTake=usesFixed?atrFinite(fixed)&&fixed>0&&fixed<100:atrFinite(rewardRisk)&&rewardRisk>=0.1&&rewardRisk<=20;
  const stop=usable&&validStop?atr*multiple:null;
  const take=!validTake?null:usesFixed?(referencePrice!==null?referencePrice*fixed/100:null):forecast&&stop!==null?stop*rewardRisk:null;
  const waiting=usable?"等待有效倍数":"等待有效行情";
  txt("draft-stop-actual","预计止损距离 · "+(stop===null?waiting:atrDistanceText(stop,referencePrice)));
  txt("draft-take-actual","预计止盈距离 · "+(take!==null?atrDistanceText(take,referencePrice):usesFixed?(validTake?"等待有效价格":"等待有效百分比"):waiting));
  if(referencePrice!==null&&take!==null){
    const level=value=>atrFinite(value)&&value>0?atrPreviewNumber(value,"usdt",price):"超出有效价格范围";
    txt("draft-stop-heading","止损 · "+(validStop?atrPreviewNumber(multiple)+" × ATR":"等待有效倍数"));
    txt("draft-take-heading","止盈 · "+(usesFixed?"成交价的 "+atrPreviewNumber(fixed,"percent")+"%":atrPreviewNumber(multiple*rewardRisk)+" × ATR"));
    txt("draft-stop-distance",stop===null?waiting:atrDistanceText(stop,price));
    txt("draft-long-stop",stop===null?"—":level(price-stop));txt("draft-short-stop",stop===null?"—":level(price+stop));
    txt("draft-take-distance",atrDistanceText(take,price));
    txt("draft-long-take",level(price+take));txt("draft-short-take",level(price-take));
    brackets.hidden=false;
  }
  let verdict;
  if(!symbol)verdict="请在数据输入中选择有效的任务合约。";
  else if(draftAtrRead.error)verdict="行情读取失败，暂不判定本项。"+draftAtrRead.error;
  else if(!data)verdict=draftAtrRead.flight?"正在读取所选合约行情。":"等待所选合约行情。";
  else if(usable&&(!hasPrice||!current))verdict="等待有效的"+basis+"，取得后显示价格占比和多空参考价。";
  else if(usesFixed&&take!==null&&!usable)verdict="固定止盈已按当前参考入场价测算，止损距离等待有效的 ATR。";
  else if(!hasAtr||!hasPrice)verdict="缺少"+[!hasAtr?"连续 5 分钟 K 线的 ATR":null,!hasPrice?basis:null].filter(Boolean).join("和")+"，暂不判定本项。";
  else if(!current)verdict="行情已过期，所示为历史测量，本次 ATR 尚待判断。";
  else if(forecast||usesFixed){
    if(!validStop)verdict="请填写 0.05–100 之间的 ATR 止损倍数。";
    else if(!validTake)verdict=usesFixed?"固定止盈须大于 0% 且小于 100%。":"请填写 0.1–20 之间的止盈距离倍数。";
    else if(atr===0)verdict="ATR(14) 为 0，等待有效的止损距离。";
    else verdict=usesFixed?"固定止盈按实际成交均价和设置的百分比计算。":"按每单位标的测算，实际止盈止损以入场成交价和信号时的 ATR 为基准。";
  }
  else verdict=atrFinite(multiple)&&multiple>0?"按草稿的 "+multiple+" × ATR，当前预计止损距离 "+atrPreviewNumber(atr*multiple)+" USDT。":"请填写有效的 ATR 止损倍数。";
  const status=verdict;
  if($("draft-atr-result").textContent!==status)txt("draft-atr-result",status);
  txt("draft-atr-source",source.join(" · "));
  const inputState=!symbol?"待选合约":draftAtrRead.error?"行情暂不可用":!data?"等待读取":!hasPrice||!hasAtr?"缺少行情样本":current?"数据有效":"数据已过期";
  txt("strategy-data-status",details[0]+" · "+inputState+"。"+source.join(" · "));
}
async function fetchDraftAtr(symbol){
  const read=draftAtrRead,controller=new AbortController();
  read.flight=controller;
  try{
    const response=await api("/api/overview?"+new URLSearchParams({symbol,exchange:QuantDesk.venue()}),undefined,controller);
    if(read.flight!==controller)return;
    const market=response?.market,data=market?.atr14;
    if(market?.symbol!==symbol||market.network!==QuantDesk.network()||(data&&(data.symbol!==symbol||data.network!==QuantDesk.network())))throw new Error("返回的合约或行情来源不匹配。");
    read.data=data||null;read.error=data?"":"行情源尚未提供 ATR 数据。";
  }catch(error){if(read.flight===controller)read.error=error.message;}
  finally{
    if(read.flight===controller){
      read.flight=null;read.nextRead=Date.now()+atrRefreshMs;
      updateDraftAtrPreview();
    }
  }
}
function updateDraftAtrPreview(){
  const read=draftAtrRead,now=Date.now(),raw=$("paper-symbol").value.trim();
  const symbol=state.symbols.has(raw)?raw:state.symbols.has(raw.toUpperCase())?raw.toUpperCase():null;
  const visible=!!state.draft&&!state.draft.rules&&!(typeof modulesOn==="function"&&modulesOn())&&location.hash==="#strategies"&&(strategyStep===1||strategyStep===4&&!$("draft-atr-preview").hidden)&&!document.hidden;
  clearTimeout(read.timer);read.timer=null;
  const venueChanged=read.exchange!==state.exchange;
  if(read.symbol!==symbol||venueChanged||!visible){
    read.flight?.abort();read.flight=null;
    if(read.symbol!==symbol||venueChanged)Object.assign(read,{symbol,exchange:state.exchange,data:null,error:"",nextRead:0});
  }
  if(!visible)return;
  const draft=readDraft(),quotes=signalQuoteUsed(draft),mixed=quotes&&closeRouteUsed(draft),route=$("draft-atr-route");
  route.closest("label").hidden=!mixed;
  const quoteMode=quotes&&(!mixed||route.value==="quote");
  const cached=state.overview?.market,shared=cached?.atr14;
  const age=now/1000-shared?.as_of;
  if(symbol&&cached?.symbol===symbol&&cached.network===QuantDesk.network()&&shared?.symbol===symbol&&shared.network===QuantDesk.network()&&
      age>=-5&&age<atrRefreshMs/1000&&(!read.data||shared.as_of>read.data.as_of)){
    read.data=shared;read.error="";read.nextRead=shared.as_of*1000+atrRefreshMs;
  }
  if(symbol&&!read.flight&&now>=read.nextRead&&!(state.marketFlight&&state.symbol===symbol))fetchDraftAtr(symbol);
  renderDraftAtrPreview(symbol,quoteMode,now/1000,positionFor(draft),draft.score_timing==="intrabar");
  if(!symbol)return;
  const next=[now+atrRefreshMs,(Math.floor(now/300000)+1)*300000];
  if(read.nextRead>now)next.push(read.nextRead);
  const data=read.data;
  if(quoteMode&&atrFinite(data?.quote_ts)&&atrFinite(data?.quote_max_age)){
    const observed=draft.score_timing==="intrabar"?data.forming_as_of:data.quote_ts;
    const staleAt=(observed+data.quote_max_age)*1000+1;
    if(staleAt>now)next.push(staleAt);
  }
  read.timer=setTimeout(updateDraftAtrPreview,Math.max(20,Math.min(...next)-now));
}

function openingEstimate(limit,warning=""){
  if(!limit)return warning||"等待已收盘行情和完整策略。";
  if(limit.needs_basis)return "请在回测设置中选定历史样本，仓位会按当时可见的已平仓记录计算。";
  const side=(label,budget)=>{
    if(!budget)return label+"暂不可开仓";
    const stop=numeric(budget.stop_pct)?" · 止损距离 "+fmt(budget.stop_pct,3)+"%":"";
    return label+budget.lots+" 手 · "+fmt(budget.notional,3)+" USDT"+stop;
  };
  const inputs=QuantDesk.platform(limit.instrument.exchange)+" · "+limit.symbol+" · 期初权益 "+fmt(limit.capital,3)+" USDT · "+limit.leverage+"×";
  const unit=limit.lot_notional??limit.price*limit.instrument.lot_size*limit.instrument.contract_size;
  const step=numeric(unit)?" · 1 手约 "+fmt(unit,5)+" USDT":"";
  const hint=!limit.long&&!limit.short?"。请检查可开金额能否覆盖 1 手、所需行情和风控条件。":"";
  return inputs+step+"。按期初空仓和已收盘价格试算，未判断入场信号。"+[side("多头 ",limit.long),side("空头 ",limit.short)].join("　/　")+hint;
}

const draftSizingRead={key:null,flight:null};
function syncDraftSizing(){
  const button=$("draft-sizing-request");
  const visible=state.draft&&!state.draft.rules&&!modulesOn()&&location.hash==="#strategies"&&strategyStep===4&&!$("draft-sizing-panel").hidden;
  const body=visible?{exchange:QuantDesk.venue(),symbol:$("paper-symbol").value,profile:readDraft()}:null;
  const key=body?JSON.stringify([QuantDesk.selected(),body]):null;
  if(draftSizingRead.key!==key){
    draftSizingRead.flight?.abort();
    Object.assign(draftSizingRead,{key,flight:null});
    $("draft-sizing-result").replaceChildren();
  }
  button.disabled=!key||!!draftSizingRead.flight;
  return {key,body};
}
async function requestDraftSizing(){
  const {key,body}=syncDraftSizing(),read=draftSizingRead;
  if(!key||read.flight)return;
  const controller=read.flight=new AbortController();
  $("draft-sizing-request").disabled=true;
  txt("draft-sizing-result","正在按策略参数和已收盘行情试算…");
  try{
    const result=await api("/api/terminal/preview",body,controller);
    if(read.flight!==controller||syncDraftSizing().key!==key)return;
    if(result.symbol!==body.symbol||result.instrument.exchange!==body.exchange)
      throw new Error("试算与当前合约或平台不符，请重新测算。");
    txt("draft-sizing-result",openingEstimate(result));
  }catch(error){
    if(read.flight===controller)txt("draft-sizing-result",error.message||"无法读取开仓预估。");
  }finally{
    if(read.flight===controller){read.flight=null;syncDraftSizing();}
  }
}
function renderDraftOpeningBudget(){
  txt("draft-opening-budget","按期初权益估算。启动前按账户核对余额、杠杆和限额。");
  syncDraftSizing();
}
function initStrategyFieldHints(){
  $("draft-sizing-request").onclick=()=>requestDraftSizing();
  $("draft-atr-contract").onclick=()=>{setStrategyStep(1,true);$("paper-symbol").focus();};
  document.addEventListener("visibilitychange",()=>{updateDraftAtrPreview();syncDraftSizing();});
  const notes=[
    ["p-name","在策略库和运行任务中辨认策略。建议用合约、周期与规则命名。"],
    ["p-id","关联保存版本和任务。新策略可沿用自动生成的唯一 ID。"],
    ["filter-spread","点差超过门槛时跳过。先留空继承；填 0 表示只允许零点差。"],
    ["filter-depth","买卖两侧都要达到此深度。先留空继承；填 0 取消这里的正数下限。执行仍需要可用的买卖盘。"],
    ["p-event_policy","按新闻风险或方向过滤候选。可先关闭建立对照，再单独比较高风险暂停。"],
    ["p-event_max_age_min","决定多久以前的事件仍有效。窗口越长，旧事件影响越久，可从 120 分钟开始。"],
    ["demo-slider","按可用保证金与风险权益中较小的一项乘以上方比例计算。实际开仓占用以成交为准。"],
    ["position-leverage","保存不会修改账户。启动时先核对差异，确认后同步。"],
    ["demo-roe","按保证金毛收益率设全平目标。数值越高，通常越晚止盈。先沿用原策略的目标。"],
    ["demo-multiple","止损距离 = 信号当时的 5 分钟 ATR(14) × 此倍数。新版本计入当前 K 线已发生的高低价，入场后固定本笔初始止损距离。"],
    ["paper-symbol","因子中的策略合约指这里选择的 USDT 永续合约。建议和回测标的一致。"],
  ];
  for(const [ids,text] of notes){
    for(const id of ids.split(" ")){
      const input=$(id),note=el("small",text,"field-hint");
      note.id=id+"-hint";input.closest("label").append(note);
      input.setAttribute("aria-describedby",[input.getAttribute("aria-describedby"),note.id].filter(Boolean).join(" "));
      if(id.startsWith("filter-")||id.startsWith("builtin-")||Object.values(positionFields).includes(id))note.dataset.description=text;
    }
  }
  for(const [id,text] of [["event-sources","只用选中来源评估事件。建议先沿用策略原有来源。"]]){
    const group=$(id);
    const hint=el("small",text,"field-hint group-hint");hint.id=id+"-hint";group.append(hint);
    group.setAttribute("aria-describedby",hint.id);
  }
}
