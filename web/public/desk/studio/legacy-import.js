"use strict";

const a3Preset={
  "format": "gatequant.a3.research.v1",
  "id": "A3-1",
  "contract": "ETH_USDT",
  "account": {
    "capital_usdt": 6.522629227502,
    "margin": "cross",
    "leverage": 200,
    "position_mode": "hedge",
    "allow_add": false,
    "max_open_quantity_pct": 0.5,
    "eth_step": 0.001,
    "price_tick": 0.01,
    "maintenance_pct": 0.3
  },
  "entry": {
    "bar_minutes": 15,
    "poll_seconds": 10,
    "ut_multiplier": 2,
    "ut_period": 6,
    "ut_body_confirmation": true,
    "hull_period": 55,
    "first_signal_only": true,
    "atr_period": 14,
    "atr_pct_strictly_below": 0.3
  },
  "stop": {
    "swing_hours": 48,
    "atr_hours": 1,
    "atr_period": 14,
    "atr_multiple": 8,
    "minimum_pct": 2,
    "maximum_pct": 7.5,
    "tighten": [
      {
        "after_hours": 106,
        "max_pct": 4
      },
      {
        "after_hours": 192,
        "max_pct": 3
      }
    ],
    "tighten_only": true
  },
  "exit": {
    "ut_opposite_min_price_gain_pct": 16,
    "peak_net_activation_pct_of_notional": 2.475,
    "giveback_pct_of_peak_net": 67.5,
    "close_side_pct": 100
  },
  "replay": {
    "start_utc": "2022-12-01",
    "end_utc_exclusive": "2026-12-01",
    "fee_per_side_pct": 0.075,
    "slippage_per_side_pct": 0.02,
    "spread_full_pct": 0.02,
    "wick_mark_deviation_pct": 1,
    "funding": "historical"
  }
};
// Field groups live inside the same numbered steps as the multi-factor editor.
const legacyNumericFields=[
  ["account.capital_usdt","初始资金 · USDT",1e6],
  ["replay.fee_per_side_pct","单边手续费 · %"],
  ["replay.slippage_per_side_pct","单边滑点 · %"],
  ["replay.spread_full_pct","完整点差 · %"],
  ["entry.atr_pct_strictly_below","ATR 占收盘价低于 · %"],
  ["replay.wick_mark_deviation_pct","异常影线阈值 · %"],
  ["exit.ut_opposite_min_price_gain_pct","UT 反向最小价差 · %"],
  ["account.leverage","全仓杠杆 · 倍",200],
  ["account.max_open_quantity_pct","可开数量占比 · %"],
  ["account.maintenance_pct","维持保证金率 · %"],
  ["exit.peak_net_activation_pct_of_notional","激活净浮盈 / 开仓名义价值 · %"],
  ["exit.giveback_pct_of_peak_net","允许回吐峰值 · %"],
  ["stop.atr_multiple","小时 ATR 倍数"],
  ["stop.minimum_pct","最小距离 · %"],
  ["stop.maximum_pct","最大距离 · %",99],
  ["stop.tighten.0.after_hours","首次收紧 · 小时",35040],
  ["stop.tighten.0.max_pct","首次上限 · %"],
  ["stop.tighten.1.after_hours","二次收紧 · 小时",35040],
  ["stop.tighten.1.max_pct","二次上限 · %"]
];
const a3Value=(model,key)=>key.split(".").reduce((obj,k)=>obj[k],model);
function a3FieldIssues(model){
  const errors=new Map();
  for(const [key,label,max=100] of legacyNumericFields){
    const value=a3Value(model,key);
    if(!Number.isFinite(value)||value<=0||value>max)errors.set(key,label+" 需大于 0 且不超过 "+max+"。");
  }
  const {account,stop,exit}=model,[first,second]=stop.tighten;
  if(!errors.has("account.leverage")&&!Number.isInteger(account.leverage))errors.set("account.leverage","杠杆须为整数。");
  if(exit.giveback_pct_of_peak_net>=100)errors.set("exit.giveback_pct_of_peak_net","回吐比例须低于 100%。");
  if(stop.maximum_pct<=stop.minimum_pct)errors.set("stop.maximum_pct","最大止损距离须大于最小距离。");
  if(first.after_hours>=second.after_hours)errors.set("stop.tighten.1.after_hours","第二次收紧时间须晚于第一次。");
  if(first.max_pct>stop.maximum_pct)errors.set("stop.tighten.0.max_pct","首次收紧上限不能超过初始最大止损距离。");
  if(second.max_pct>first.max_pct)errors.set("stop.tighten.1.max_pct","二次收紧上限不能超过首次收紧上限。");
  return errors;
}
function checkA3(input){
  const editable=new Set(legacyNumericFields.map(f=>f[0]));
  function check(v,s,path){
    if(editable.has(path))return;
    if(s&&typeof s==="object"){
      if(!v||typeof v!=="object"||Array.isArray(v)!==Array.isArray(s)||Object.keys(s).length!==Object.keys(v).length)
        throw new Error((path||"A3-1")+" 的字段不完整或含有未知设置。");
      for(const k of Object.keys(s))check(v[k],s[k],path?path+"."+k:k);
    }else if(s!==v)throw new Error("当前回放要求 "+path+" = "+s);
  }
  check(input,a3Preset,"");
  const errors=a3FieldIssues(input);
  if(errors.size)throw new Error(errors.values().next().value);
  return input;
}
async function editableProfile(profile){
  if(profile.rules||!profile.score_only||QuantCalibration.is(profile))return profile;
  return QuantDesk.read("profiles/normalize",profile);
}
function strategyFile(profile){
  if(profile.a1_full||profile.rules||QuantCalibration.is(profile))return {format:"gatequant.profile.v1",profile};
  const {id,name,decision_rules,...model}=profile;
  const rules=profile.rules||{format:"gatequant.decisions.v1",model,...(decision_rules||defaultDecisions(profile))};
  return {format:"gatequant.profile.v1",profile:{id,name,rules}};
}
function parseStrategyFile(source){
  let value;
  try{value=JSON.parse(source.replace(/^\uFEFF/,""));}
  catch{throw new Error("JSON 无法解析，请检查引号、逗号和括号。");}
  if(value?.format===a3Preset.format)return {study:true,profile:{id:value.id,name:"A3-1 · ETH 双向",rules:fromA3(value)}};
  if(value?.format&&value.format!=="gatequant.profile.v1")throw new Error("未识别的配置格式。支持多因子策略和 A3-1 配置。");
  let p=value?.profile??value;
  if(QuantCalibration.is(p)){
    if(typeof p.id!=="string"||typeof p.name!=="string"||!p.name.trim())throw Error("校准策略缺少名称或 ID。");
    return {profile:p,study:false};
  }
  if(p?.a1_full){
    const spec=state.comboEditor;
    if(!spec||typeof p.id!=="string"||typeof p.name!=="string"||Object.keys(p).filter(k=>k!=="performance_risk").length!==3||
        Object.entries(spec.base).some(([key,v])=>p.a1_full[key]!==v)||
        Object.keys(p.a1_full).filter(k=>k!=="margin"&&k!=="sizing").length!==Object.keys(spec.base).length+spec.fields.length||
        spec.fields.some(f=>!Object.hasOwn(p.a1_full,f.key)))throw Error("组合策略字段或模型版本不匹配。");
    return {study:false,profile:legacyScore(p)};
  }
  if(p?.rules?.format==="gatequant.decisions.v1"){
    const {format,model,...decision_rules}=p.rules;
    if(!model||typeof model!=="object"||Array.isArray(model)||["id","name","rules","decision_rules"].some(k=>Object.hasOwn(model,k))||
       Object.keys(p).some(k=>!["id","name","rules"].includes(k))||Object.keys(decision_rules).some(k=>!["minutes","indicator_library","groups","events"].includes(k)))
      throw Error("策略模型包含重复字段或无效设置。");
    p={...model,id:p.id,name:p.name,decision_rules};
  }
  if(p?.rules?.format==="gatequant.factors.v1"){
    if(typeof p.id!=="string"||typeof p.name!=="string"||!Array.isArray(p.rules.indicator_library)||!p.rules.groups||!p.rules.risk)throw Error("因子策略字段不完整。");
    const issues=ruleIssues(p.rules,p.execution_modules);if(issues.length)throw Error(issues[0]);
    return {study:true,profile:p};
  }
  if(!p||typeof p!=="object"||Array.isArray(p)||typeof p.name!=="string"||typeof p.id!=="string"||
      !p.name.trim()||(!p.score_directions||!p.direction_score)&&!isBandProfile(p)||!p.custom_position||p.demo_atr)
    throw new Error("需要完整策略，包含名称、ID、方向评分或布林信号及自定义仓位。只读基线不能直接导入。");
  if(!p.decision_rules)p.decision_rules=defaultDecisions(p);
  if(p.decision_rules){const issues=ruleIssues(p.decision_rules);if(issues.length)throw Error(issues[0]);}
  if(p.indicator_library!=null&&(!Array.isArray(p.indicator_library)||p.indicator_library.length>128))
    throw new Error("策略最多可带 128 个因子输出。");
  return {study:false,profile:p};
}
function downloadStrategy(filename,obj){
  const url=URL.createObjectURL(new Blob([JSON.stringify(obj,null,2)+"\n"],{type:"application/json"}));
  const anchor=el("a");anchor.href=url;anchor.download=filename+".json";anchor.click();
  setTimeout(()=>URL.revokeObjectURL(url),6000);
}
function availableStrategyId(original,ids){
  let id=/^[A-Za-z0-9_-]{1,48}$/.test(original)?original:"imported";
  if(!ids.has(id)&&id!=="baseline")return id;
  for(let n=2;;n++){
    const suffix="-"+n,copy=id.slice(0,48-suffix.length)+suffix;
    if(!ids.has(copy))return copy;
  }
}
// Old A3 files only enter here. After conversion, editing and replay use factor rules.
function fromA3(src){
  const {account:a,entry:e,exit:x,stop:s,replay:r}=checkA3(src);
  const group=(...items)=>({mode:"all",threshold:1,rows:items.map(formula=>({formula,weight:1}))});
  const dist=term=>"MIN("+s.maximum_pct+", MAX("+s.minimum_pct+", 100 * ("+term+" + "+s.atr_multiple+" * hour.atr_value) / entry))";
  const gain="gain >= "+x.ut_opposite_min_price_gain_pct;
  return {format:"gatequant.factors.v1",contract:src.contract,minutes:e.bar_minutes,timing:"intrabar",first:true,hedge:true,
    max_adds:0,leverage:a.leverage,warmup:310,clean_warmup:202,
    indicator_library:[
      ["ut_trail","UT 跟踪线","UTTRAIL(2, 6)"],["ut_signal","UT 实体确认","UTCROSS(ut_trail, 1)"],
      ["hull_ma","Hull 均线","HULL(55)"],["hull_signal","Hull 方向","(close > hull_ma) - (close < hull_ma)"],
      ["atr_pct","ATR 占比","100 * ATR(14) / close"],["price_close","收盘价","close"],
      ["floor48","区间低点","LLV(low, 192)"],["ceiling48","区间高点","HHV(high, 192)"],["atr_value","波动距离","ATR(14)"]
    ].map(([id,name,expression])=>({id,name,expression,pane:["hull_ma","ut_trail"].includes(id)?"price":"separate"})),
    groups:{market:group("bar.atr_pct < "+e.atr_pct_strictly_below),
      long:group("cur.ut_signal > 0","cur.hull_signal > 0"),short:group("cur.ut_signal < 0","cur.hull_signal < 0"),
      exit_long:group("prev.price_close < prev.ut_trail",gain),exit_short:group("prev.price_close > prev.ut_trail",gain)},
    risk:{size:String(a.max_open_quantity_pct),stop_long:dist("entry - bar.floor48"),stop_short:dist("bar.ceiling48 - entry"),
      trailing:true,activation:String(x.peak_net_activation_pct_of_notional),giveback:String(x.giveback_pct_of_peak_net),
      wick:"deviation > "+r.wick_mark_deviation_pct,tighten:s.tighten.map(t=>({when:"age >= "+t.after_hours,limit:String(t.max_pct)}))},
    replay:{capital_usdt:a.capital_usdt,maintenance_pct:a.maintenance_pct,fee_per_side_pct:r.fee_per_side_pct,
      slippage_per_side_pct:r.slippage_per_side_pct,spread_full_pct:r.spread_full_pct}};
}
