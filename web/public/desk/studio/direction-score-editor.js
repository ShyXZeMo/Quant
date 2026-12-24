"use strict";

const scoreMetricTypes={
  custom_indicator:{name:"共享因子",unit:"因子输出",hint:"选择因子及其输出。各采样周期分别计算该输出的值 x，再按本行公式评分。"},
  ut_bot:{name:"UT Bot",unit:"触发方向",hint:"普通 K 线价格上穿 ATR 跟踪线时为 +1，下穿为 −1，其余为 0。可要求触发 K 线实体同向。"},
  stc:{name:"STC",unit:"确认方向",hint:"MACD 经过两次随机归一化和平滑得到 STC。低位上升为 +1，高位回落为 −1，其余为 0。"},
  hull:{name:"Hull MA",unit:"价格方向",hint:"收盘价在 Hull 加权均线上方为 +1，下方为 −1，相等为 0。"},
  breakout_state:{name:"突破状态",unit:"状态值",period:[2,120,20],hint:"−2 向下突破，−1 向上假突破，0 区间内或双向假突破，+1 向下假突破，+2 向上突破。"},
  range_position:{name:"前高前低区间位置",unit:"% 区间",period:[2,120,20],hint:"突破位置 x = 100 ×（当前价 − 前低）/（前高 − 前低）。前高和前低取本根之前 N 根已收盘 K 线的最高价和最低价。x = 105 表示高出前高 5% 的区间宽度，x = −5 表示低于前低 5% 的区间宽度。"},
  volume_breakout:{name:"放量突破",unit:"有符号倍数",period:[2,120,20],hint:"现价严格突破前期高点时取正成交量倍数，严格跌破低点时取负倍数，其余为 0。突破区间和均量均回看前 N 根。"},
  ema_trend:{name:"高周期 EMA 趋势",unit:"状态值",hint:"用最新成交价试算所选周期的快慢 EMA，以现价、均线位置和斜率判定趋势。下跌为 −1，震荡为 0，上涨为 +1。"},
  rsi14:{name:"RSI(14)",unit:"RSI 点",hint:"相对强弱指标的范围为 0–100，14 根收盘均无涨跌时为 50。"},
  kdj:{name:"KDJ",unit:"方向分",hint:"K 上穿 D 为金叉，K 下穿 D 为死叉。价格创新低、对应 K 值抬高为底背离，价格创新高、对应 K 值降低为顶背离。金叉和底背离取正分，死叉和顶背离取负分。J = 3K − 2D，供观察。"},
  boll_position:{name:"布林轨道位置",unit:"%B",period:[5,120,20],hint:"x = 100 ×（当前价 − 下轨）/（上轨 − 下轨）。0 是下边界，100 是上边界，110 表示高出上边界 10% 的轨道宽度。"},
  ema_gap_bps:{name:"价格相对 EMA 距离",unit:"bp",period:[2,200,20],hint:"正数表示当前价在均线上方。100 bp 等于 1%。"},
  volume_ratio:{name:"成交量倍数",unit:"倍",period:[2,120,20],hint:"本根已发生成交量除以前期完整 K 线的平均成交量。1 表示与均量相同。"},
  atr_bps:{name:"ATR(14) 占价格",unit:"bp",hint:"14 根所选周期 K 线的真实波幅均值除以当前价。100 bp 等于 1%。"},
  target_return_bps:{name:"标的涨跌幅",unit:"bp",window:true,hint:"窗口起点至当前成交价的涨跌幅。100 bp 等于 1%。"},
  btc_return_bps:{name:"BTC 涨跌幅",unit:"bp",window:true,hint:"BTC 在相同窗口起点至当次行情观测的涨跌幅。100 bp 等于 1%。"},
  relative_return_bps:{name:"相对 BTC 强弱",unit:"bp",window:true,hint:"标的涨幅减去 BTC 涨幅。100 bp 等于 1 个百分点。"},
  formula_bps:{name:"自定义涨跌公式",unit:"bp",hint:"可组合最多四项窗口涨跌幅，如 target(5) - 0.5 * btc(15)。盘中以最新价计算，结果以 bp 计。"}
};
const kdjFields={
  period:["RSV 回看 · 根",9,2,120,"取最近 9 根的最高、最低价计算收盘位置。周期越长，观察的价格区间越长。"],
  k_smoothing:["K 平滑周期 · 根",3,1,50,"默认 3，新 RSV 占 K 值的 1/3。数值越大，K 对价格变化越慢。"],
  d_smoothing:["D 平滑周期 · 根",3,1,50,"默认 3，新 K 占 D 值的 1/3。四种信号共用这组 K、D。"],
  cross_weight:["交叉权重 · %",15,0,100,"金叉或死叉分乘此百分比。默认 15%，最多贡献 ±15 因子分。填 0 仅观察交叉。"],
  divergence_weight:["背离权重 · %",15,0,100,"顶底背离分乘此百分比，再与交叉贡献相加。默认 15%，最多贡献 ±15 因子分。"],
  cross_full_gap:["满分线差 · KDJ 点",10,0,100,"默认 10 点对应 100 分。线差评分 = 100 × (K − D) ÷ 满分线差，范围为 −100 到 +100。"],
  cross_bars:["交叉有效期 · 根",3,1,50,"含交叉确认的当根，默认连续 3 根有效。每根按当前 K、D 线差计分。"],
  pivot_left:["拐点左侧比较 · 根",3,1,20,"价格高点或低点须超过左侧各根的相应极值。默认比较 3 根。"],
  pivot_right:["拐点右侧确认 · 根",2,1,20,"须等右侧 K 线收完后确认。默认 2 根，在 15 分钟周期上延后 30 分钟确认。"],
  pivot_min_gap:["同类拐点最小间隔 · 根",4,1,120,"相邻两个高点或两个低点至少间隔多少根才比较背离。默认 4 根。"],
  pivot_max_gap:["同类拐点最大间隔 · 根",32,1,120,"相邻同类拐点超过此距离便结束比较。默认 32 根。"],
  divergence_full_k:["背离满分 K 值差 · KDJ 点",8,0,100,"默认 K 值差 8 点达到动量侧满分。使用两个价格拐点对应的 K 值。"],
  divergence_full_atr:["背离满分价差 · ATR(14) 倍",0.25,0,20,"默认取第二个拐点所在周期 ATR(14) 的 0.25 倍。两拐点价差达到该距离时，价格部分为满分。背离得分还取决于 K 值差。"],
  divergence_bars:["背离有效期 · 根",4,1,50,"右侧 K 线收盘确认时取完整强度，此后每收完一根所选周期的 K 线衰减一档。默认依次保留 100%、75%、50%、25%。"]
};
const kdjContinuous=new Set(["cross_weight","divergence_weight","cross_full_gap","divergence_full_k","divergence_full_atr"]);
const kdjGapKeys=["period","k_smoothing","d_smoothing","cross_full_gap"];
const scoreRows=[],marketScoreRows=[];
let loadedScore=null,loadedScoreView="";
let scoreHintId=0;

const scalpFields={
  ut_bot:{key:["ATR 灵敏系数",2,.1,100,"系数越大，跟踪线离价格越远。"],atr_period:["Wilder ATR 周期",6,1,200,"按所选周期计算真实波幅。"],confirm_body:["同向实体确认",1,0,1,"1 要求上涨 K 线做多、下跌 K 线做空，0 关闭实体确认。"]},
  stc:{length:["随机周期",80,2,300,"两次归一化共用此窗口。"],fast:["快 EMA",27,2,300,"MACD 快线须短于慢线。"],slow:["慢 EMA",50,3,500,"决定 MACD 的慢线周期。"],smooth:["平滑系数",.5,.01,1,"越大越快跟随最近读数。"],lower:["低位上界",25,0,100,"STC 低于此值且上升时确认多头。"],upper:["高位下界",75,0,100,"STC 高于此值且下降时确认空头。"]},
  hull:{length:["HMA 周期",55,2,500,"周期越长，均线跟随价格越慢。"]}
};
function scoreDiscreteMetric(metric){return metric==="breakout_state"||metric==="ema_trend"||metric in scalpFields;}
function entryPositionMetric(metric){return ["boll_position","shared_boll","range_position"].includes(metric);}
function formulaScoring(mode){return mode==="formula"||mode==="formula_unbounded";}
function standardEmaFactor(f){
  if(f.metric!=="ema_trend")return false;
  try{
    return [-1,0,1].every(x=>(formulaScoring(f.scoring)?formulaTrial(f.score_formula,x,f.scoring).score:savedScoreAtValue(f,x))===100*x);
  }catch{return false;}
}
function soleEmaMarket(market,direction){
  if(market.factors.length!==1||!(market.factors[0].weight>0))return false;
  const row=market.factors[0],factor=row.metric?row:direction?.factors.find(f=>f.name===row.name);
  return !!factor&&standardEmaFactor(factor)&&activePeriodCount(factor)===1;
}
function activePeriodCount(f){return f.sample_minutes?.filter(m=>(f.sample_weights?.[m]??1)>0).length??1;}
function defaultScoreFormula(metric){
  if(metric==="custom_indicator")return "";
  if(metric==="breakout_state")return "50 * x";
  if(metric==="ema_trend"||metric in scalpFields)return "100 * x";
  if(metric==="boll_position"||metric==="shared_boll")return "30 * softsign((50 - x) / 25)";
  if(metric==="range_position")return "100 * softsign((x - 50) / 10)";
  if(metric==="rsi14")return "100 * softsign((x - 50) / 20)";
  if(metric==="volume_ratio"||metric==="atr_bps")return "";
  if(metric==="volume_breakout")return "100 * softsign(x)";
  return "100 * softsign(x / 50)";
}

// Keep this arithmetic grammar and its bounds in sync with gatequant.score_formula.
// Fold constant subexpressions during validation. Errors depending on x apply only to that observation.
function parseScoreExpression(source){
  if(typeof source!=="string"||!source.length||source.length>192)throw Error("评分公式须为 1–192 个字符。");
  const pattern=/[ \t]+|(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?|[a-zA-Z]+|[-+*/()]/y;
  const tokens=[];
  for(let offset=0;offset<source.length;){
    pattern.lastIndex=offset;
    const match=pattern.exec(source);
    if(!match)throw Error("公式包含不支持的字符。");
    offset=pattern.lastIndex;
    if(!/^[ \t]/.test(match[0]))tokens.push(match[0]);
    if(tokens.length>64)throw Error("评分公式最多包含 64 项符号。");
  }
  let i=0;
  function finite(n){
    if(!Number.isFinite(n))throw Error("公式计算结果超出有限数值范围。");
    return n;
  }
  function at(node,x){return typeof node==="number"?node:node(x);}
  function unary(op,a){
    const apply=v=>finite(op(v));
    return typeof a==="number"?apply(a):x=>apply(a(x));
  }
  function binary(op,a,b){
    if(op==="/"&&b===0)throw Error("评分公式的分母为零。");
    function apply(left,right){
      if(op==="/"&&right===0)throw Error("当前实测值使评分公式的分母为零。");
      if(op==="+")return finite(left+right);
      if(op==="-")return finite(left-right);
      if(op==="*")return finite(left*right);
      return finite(left/right);
    }
    return typeof a==="number"&&typeof b==="number"?apply(a,b):x=>apply(at(a,x),at(b,x));
  }
  function operand(depth){
    if(depth>12)throw Error("括号、函数和正负号最多嵌套 12 层。");
    const t=tokens[i++];
    if(t==="+"||t==="-")return unary(v=>t==="-"?-v:v,operand(depth+1));
    if(t==="x")return x=>x;
    if(t&&/^[0-9.]/.test(t))return finite(Number(t));
    const funcs={abs:Math.abs,tanh:Math.tanh,softsign:v=>v/(1+Math.abs(v))};
    const fn=Object.hasOwn(funcs,t)?funcs[t]:null;
    if(t!=="("&&(!fn||tokens[i++]!=="("))throw Error("请输入数值、x 或带括号的单参数函数。");
    const inner=expression(depth+1);
    if(tokens[i++]!==")")throw Error("评分公式缺少匹配的右括号。");
    return fn?unary(fn,inner):inner;
  }
  function term(depth){
    let a=operand(depth);
    while(tokens[i]==="*"||tokens[i]==="/"){const op=tokens[i++];a=binary(op,a,operand(depth));}
    return a;
  }
  function expression(depth){
    let a=term(depth);
    while(tokens[i]==="+"||tokens[i]==="-"){const op=tokens[i++];a=binary(op,a,term(depth));}
    return a;
  }
  const result=expression(0);
  if(i!==tokens.length)throw Error("运算符、括号或参数的位置无效。");
  return x=>at(result,finite(x));
}
function formulaTrial(expression,x,mode="formula"){
  const raw=parseScoreExpression(expression)(x);
  return {raw,score:mode==="formula_unbounded"?raw:Math.max(-100,Math.min(100,raw))};
}
function formulaIssue(expression){
  try{parseScoreExpression(expression);return "";}catch(error){return error.message;}
}
function savedScoreMapping(def){
  if(def.scoring==="linear")return {scoring:"linear",points:def.points};
  if(def.bands)return Object.hasOwn(def,"scoring")?{scoring:def.scoring,bands:def.bands}:{bands:def.bands};
  return null;
}
// Read-only preview for definitions saved by an earlier workbench.
function savedScoreAtValue(mapping,actual){
  if(mapping.scoring!=="linear"){
    const bands=mapping.bands||[];
    if(!bands.length||bands[0].min!==null||bands.some((b,i)=>!Number.isFinite(b.score)||Math.abs(b.score)>100||
        i>0&&(!Number.isFinite(b.min)||i>1&&b.min<=bands[i-1].min)))return null;
    return bands.findLast(b=>b.min===null||b.min<=actual).score;
  }
  const points=mapping.points||[];
  if(points.length<2||points.some((p,i)=>!Number.isFinite(p.value)||!Number.isFinite(p.score)||
      Math.abs(p.score)>100||i>0&&p.value<=points[i-1].value))return null;
  if(actual<=points[0].value)return points[0].score;
  for(let i=1;i<points.length;i++){
    const low=points[i-1],high=points[i];
    if(actual===high.value)return high.score;
    if(actual<high.value){
      const span=high.value-low.value;
      const part=Number.isFinite(span)?(actual-low.value)/span:(actual/2-low.value/2)/(high.value/2-low.value/2);
      return low.score+(high.score-low.score)*part;
    }
  }
  return points.at(-1).score;
}
function scoreField(box,text,input,hint){
  const label=el("label",text);input.setAttribute("aria-label",text);label.append(input);
  if(hint){
    const note=el("small",hint,"field-hint");note.id="score-field-note-"+(++scoreHintId);
    input.setAttribute("aria-describedby",note.id);label.append(note);
  }
  box.append(label);return input;
}
function scoreNumber(box,label,value,min,max,hint){
  const field=el("input");field.type="number";field.step="any";field.required=true;field.value=Number.isFinite(value)?value:"";
  if(min!=null)field.min=min;if(max!=null)field.max=max;
  return scoreField(box,label,field,hint);
}
function scoreAction(label,fn){
  const button=el("button",label,"text-link");button.type="button";button.onclick=fn;return button;
}
function scoreOptions(choices,value){
  const field=el("select");for(const [key,name] of choices)field.add(new Option(name,key));
  field.value=value;return field;
}
function scoreChanged(){state.dirty=true;formControls();}
function readScoreRow(row){
  const metric=row.active,def=scoreMetricTypes[metric],value={name:row.name.value.trim(),metric,weight:row.weight.valueAsNumber};
  if(metric==="custom_indicator")value.metric_id=row.indicatorSelect.value;
  if(def.period)value.period=row.period.valueAsNumber;
  if(metric==="boll_position")value.deviations=row.deviations.valueAsNumber;
  if(row.frames){
    const frames=row.frames.filter(input=>input.checked).map(input=>Number(input.value));
    const weights=Object.fromEntries(frames.map(m=>[m,row.frameWeights?.[m]?.valueAsNumber??1]));
    const unequalDefaults=frames.some(m=>weights[m]!==1);
    const ema=row.ema&&metric==="ema_trend"?Object.fromEntries(Object.entries(row.ema).map(([k,v])=>[k,v.valueAsNumber])):null;
    const native=row.nativePeriod&&frames.length===1&&frames[0]===row.nativePeriod&&!unequalDefaults&&
      (!ema||Object.keys(ema).every(k=>ema[k]===row.inheritedEma?.[k]));
    if(row.legacyPool)value.timeframes=frames;
    else if(!native){
      value.sample_minutes=frames;
      if(row.explicitWeights||unequalDefaults)value.sample_weights=weights;
      if(ema)value.ema_parameters=ema;
    }
  }
  if(def.window)value.lookback_minutes=Number(row.minutes.value);
  if(metric==="formula_bps")value.formula=row.formula.value.trim();
  if(metric in scalpFields)value.indicator_parameters=Object.fromEntries(Object.entries(row.indicatorInputs).map(([k,v])=>[k,v.valueAsNumber]));
  if(metric==="kdj"){
    const gap=row.kdjMode?.value==="line_gap";
    const keys=gap?kdjGapKeys:Object.keys(row.kdj);
    value.kdj_parameters=Object.fromEntries(keys.map(key=>[key,row.kdj[key].valueAsNumber]));
    if(gap)value.kdj_parameters={...row.savedKdjEvents,...value.kdj_parameters,mode:"line_gap"};
    return Object.assign(value,{scoring:"formula",score_formula:"x"});
  }
  return Object.assign(value,row.savedMapping??{scoring:row.scoreRange?.value??"formula",score_formula:row.scoreFormula.value});
}
function renderScoreMapping(row,definition){
  const kdj=row.active==="kdj";
  if(row.mappingControls)row.mappingControls.hidden=kdj;
  if(kdj){
    row.savedMapping=null;
    row.scoreFormula.disabled=row.scoreRange.disabled=true;
    row.scoreFormula.setCustomValidity("");
    return;
  }
  row.savedMapping=savedScoreMapping(definition);
  const saved=!!row.savedMapping;
  const newBoll=row.layer==="entry"&&row.active==="boll_position"&&!saved&&definition.score_formula==null;
  row.legacy.hidden=!saved;
  row.scoreFormula.parentElement.hidden=row.scoreFormula.disabled=saved;
  row.scoreFormula.value=saved?"":definition.score_formula??(newBoll?"1.6 * (50 - x)":defaultScoreFormula(row.active));
  if(row.scoreRange){
    row.scoreRange.value=definition.scoring==="formula_unbounded"||newBoll?"formula_unbounded":"formula";
    row.scoreRange.parentElement.hidden=row.scoreRange.disabled=saved||row.layer==="market"&&row.scoreRange.value==="formula";
  }
  row.mappingHint.textContent="x 是各采样周期「"+scoreMetricTypes[row.active].name+"」的实测值。盘中用当前 K 线的最新值试算，收盘时确认。单位为 "+scoreMetricTypes[row.active].unit+
    (row.layer==="market"?"。正分偏向上涨行情，负分偏向下跌行情":"。正分偏多，负分偏空")+
    "。支持 + - * /、括号、abs、softsign 和 tanh。softsign(x) = x / (1 + abs(x))。";
  if(row.layer==="entry"&&row.active==="boll_position")row.mappingHint.textContent+=" 例如 1.6 * (50 - x) 在下轨计 +80 分，中轨 0 分，上轨 −80 分。选“保留公式原值”时，x = 125 得 −120 分。";
  if(row.active==="volume_ratio")row.mappingHint.textContent+=" 量比衡量放量或缩量。例如 100 * softsign(x - 1) 给放量正分、缩量负分。";
  if(row.active==="atr_bps")row.mappingHint.textContent+=" ATR 衡量波动幅度。用 x 表示每增加 1 bp 加 1 分，用 -x 表示每增加 1 bp 减 1 分。";
  if(row.active==="custom_indicator")row.mappingHint.textContent+=" 如果输出已经是方向分，可填 x。如果输出用 +1、0、−1 表示方向，可填 100 * x。";
  updateScorePreview(row);
}
function updateScorePreview(row){
  if(row.active==="kdj")return;
  const unit=scoreMetricTypes[row.active].unit,input=row.preview.value.trim();
  if(!input){row.previewResult.textContent="等待试算值。";return;}
  const actual=Number(input);
  if(!Number.isFinite(actual)||!/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(input)||
      scoreDiscreteMetric(row.active)&&(!Number.isInteger(actual)||Math.abs(actual)>(row.active==="breakout_state"?2:1))){
    row.previewResult.textContent="请输入该因子的有效数值。";return;
  }
  if(!row.savedMapping){
    try{
      const {raw,score}=formulaTrial(row.scoreFormula.value,actual,row.scoreRange?.value);
      const show=n=>(n>0?"+":"")+Number(n.toPrecision(8));
      row.previewResult.textContent="x = "+input+" "+unit+" → 公式结果 "+show(raw)+" → 方向分 "+show(score)+
        (raw!==score?"（已限制在 ±100）":"");
    }catch(error){row.previewResult.textContent="x = "+input+" "+unit+" → "+error.message+" 本次无法评分。";}
    return;
  }
  const value=savedScoreAtValue(row.savedMapping,actual);
  row.previewResult.textContent=value===null?"此版本的评分无法试算。":
    "x = "+input+" "+unit+" → 原规则方向分 "+(value>0?"+":"")+Number(value.toFixed(6));
}
function renderKdjFields(row,params){
  row.kdj={};
  row.savedKdjEvents=Object.fromEntries(Object.entries(params||{}).filter(([key])=>key in kdjFields&&!kdjGapKeys.includes(key)));
  row.kdjMode=scoreField(row.parameters,"KDJ 评分方式",scoreOptions([
    ["line_gap","盘中 K−D 线差"],["events","交叉与背离"]
  ],params?(params.mode??"events"):"line_gap"));
  function fields(container,keys){
    for(const key of keys){
      const [label,initial,min,max,hint]=kdjFields[key];
      const input=scoreNumber(container,label,params?.[key]??initial,min,max,hint);
      input.step=kdjContinuous.has(key)?"any":"1";
      row.kdj[key]=input;
      if(key==="divergence_full_atr"){
        row.kdjDistance=el("small","等待所选周期的 ATR(14) 行情。","field-hint");
        row.kdjDistance.id="kdj-distance-"+(++scoreHintId);
        input.setAttribute("aria-describedby",input.getAttribute("aria-describedby")+" "+row.kdjDistance.id);
        container.lastElementChild.append(row.kdjDistance);
      }
    }
  }
  fields(row.parameters,kdjGapKeys);
  fields(row.parameters,["cross_weight","divergence_weight"]);
  for(const [title,keys] of [
    ["金叉与死叉参数",["cross_bars"]],
    ["顶底背离参数",["pivot_left","pivot_right","pivot_min_gap","pivot_max_gap","divergence_full_k","divergence_full_atr","divergence_bars"]]
  ]){
    const details=el("details",undefined,"rule-guide"),grid=el("div",undefined,"field-grid rule-guide-body");
    fields(grid,keys);details.append(el("summary",title),grid);row.kdjDetails.append(details);
  }
  let previousMode;
  function showMode(){
    const gap=row.kdjMode.value==="line_gap";
    if(gap&&previousMode==="events"){
      const events=Object.entries(row.kdj).filter(([key])=>!kdjGapKeys.includes(key));
      if(events.every(([,input])=>input.validity.valid)){
        row.savedKdjEvents=Object.fromEntries(events.map(([key,input])=>[key,input.valueAsNumber]));
      }
    }
    previousMode=row.kdjMode.value;
    row.kdjDetails.hidden=gap;
    for(const [key,input] of Object.entries(row.kdj)){
      if(!kdjGapKeys.includes(key))input.disabled=input.parentElement.hidden=gap;
    }
    row.description.textContent=gap?"各周期按最新价计算 K、D，K 高于 D 得正分，低于 D 得负分。周期分先按周期占比合成 KDJ 因子分，再按交易权重计入综合分。J = 3K − 2D，供观察。":scoreMetricTypes.kdj.hint;
  }
  showMode();
  row.kdjMode.addEventListener("change",()=>{showMode();scoreChanged();});
}
function showKdjDraftDistance(snapshot){
  const frames=snapshot?.factors?.find(f=>f.metric==="kdj")?.operands?.timeframes||[];
  const values=frames.filter(f=>f.status!=="off").map(f=>bollTime(f.minutes)+" "+
    (Number.isFinite(f.operands?.divergence_full_price)?scorePrice(f.operands.divergence_full_price):"等待 ATR(14)"));
  for(const row of scoreRows){
    if(row.active==="kdj"&&row.kdjDistance)row.kdjDistance.textContent=
      values.length?"当前满分价差 · "+values.join(" / "):"等待所选周期的 ATR(14) 行情。";
  }
}
function renderScoreMetric(row,def,inherited=null){
  const metric=row.active,kind=scoreMetricTypes[metric];row.parameters.replaceChildren();
  const kdj=metric==="kdj";row.description.textContent=kind.hint;
  row.indicatorSelect=null;row.factorSelect=null;
  if(metric==="custom_indicator"){
    row.factorSelect=scoreField(row.parameters,"引用的共享因子",el("select"));
    row.indicatorSelect=scoreField(row.parameters,"用于评分的输出",el("select"));
    row.factorSelect.required=true;row.indicatorSelect.required=true;
    fillIndicatorSelect(row,def.metric_id??"");
    row.indicatorLink=scoreAction("打开因子库",()=>openScoreIndicator(row));
    updateIndicatorLink(row);
    row.factorSelect.addEventListener("input",()=>{
      fillIndicatorSelect(row,"",row.factorSelect.value);
      updateIndicatorLink(row);
    });
    row.indicatorSelect.addEventListener("input",()=>updateIndicatorLink(row));
    row.parameters.append(row.indicatorLink);
  }
  row.kdj=null;row.kdjMode=null;row.kdjDistance=null;row.kdjDetails.replaceChildren();row.kdjDetails.hidden=!kdj;
  const fallback=kdj?15:metric==="ema_trend"?(inherited?.timeframe_minutes??60):5;
  row.nativePeriod=!kdj&&inherited&&!def.ema_parameters&&!def.sample_minutes&&!def.timeframes?fallback:null;
  row.inheritedEma=inherited;row.explicitWeights=!!def.sample_weights;row.ema=null;
  row.legacyPool=metric==="boll_position"&&!def.sample_minutes&&Array.isArray(def.timeframes)&&def.timeframes.some(m=>m!==5);
  const selected=def.sample_minutes??def.timeframes??[fallback];
  const group=el("fieldset",undefined,"score-periods");
  group.append(el("legend","采样周期与权重"));row.frames=[];row.frameWeights={};row.frameShares={};
  const history=el("small",undefined,"field-hint group-hint");
  const method=()=>{history.textContent=row.legacyPool?"旧版包络算法取所选周期的最高上轨、最低下轨。改选周期或点击切换后，每个周期独立评分。":"本因子分 = 各周期分数 × 各自占比后求和。权重填 30 和 70 时占比为 30% 和 70%；填 0 暂停该周期。";};
  const convert=()=>{row.legacyPool=false;switchMethod.hidden=true;method();};
  const switchMethod=scoreAction("切换为各周期独立评分",()=>{convert();scoreChanged();});
  switchMethod.hidden=!row.legacyPool;
  for(const minutes of [5,15,30,60,240]){
    const item=el("div",undefined,"score-period"),input=el("input"),label=el("label",undefined,"score-period-choice");input.type="checkbox";input.value=minutes;
    input.checked=selected.includes(minutes);input.addEventListener("input",convert);
    label.append(input,document.createTextNode(bollTime(minutes)));item.append(label);group.append(item);row.frames.push(input);
    const title=bollTime(minutes)+"周期权重";
    const field=scoreNumber(item,title,def.sample_weights?.[minutes]??1,0,100);
    field.dataset.sampleWeight=String(minutes);
    const share=el("small",undefined,"field-hint");share.id="score-period-share-"+(++scoreHintId);
    field.setAttribute("aria-describedby",share.id);field.parentElement.append(share);
    row.frameWeights[minutes]=field;row.frameShares[minutes]=share;
  }
  method();group.append(history,switchMethod);row.parameters.append(group);
  if(kdj)renderKdjFields(row,def.kdj_parameters);
  if(metric in scalpFields){
    row.indicatorInputs={};
    for(const [key,[label,initial,min,max,hint]] of Object.entries(scalpFields[metric])){
      const input=scoreNumber(row.parameters,label,def.indicator_parameters?.[key]??initial,min,max,hint);
      input.step=["key","smooth","upper","lower"].includes(key)?"any":"1";
      row.indicatorInputs[key]=input;
    }
  }
  if(metric==="ema_trend"){
    row.ema={};
    const params=def.ema_parameters??inherited??emaDefaults;
    for(const [key,label,min,max,hint] of [
      ["fast_ema","快 EMA 周期 · 根",2,499,"按各采样周期计算快线。默认 50 根。"],
      ["slow_ema","慢 EMA 周期 · 根",3,500,"比较收盘价与慢线的位置。默认 200 根，须长于快线。"],
      ["slope_lookback","快线斜率回看 · 根",1,48,"快线较此前上升且收盘在慢线上方时为上涨，反向为下跌。默认回看 3 根。"]]){
      const input=scoreNumber(row.parameters,label,params[key]??emaDefaults[key],min,max,hint);
      input.step="1";input.dataset.emaParameter=key;row.ema[key]=input;
    }
  }
  updateFrameWeights(row);
  if(kind.period){
    const [min,max,initial]=kind.period;
    row.period=scoreNumber(row.parameters,"回看根数 · 各周期 K 线",def.period??initial,min,max);row.period.step="1";
  }
  if(metric==="boll_position")row.deviations=scoreNumber(row.parameters,"外轨标准差倍数",def.deviations??2,.1,5);
  if(kind.window)row.minutes=scoreField(row.parameters,"各周期的收益回看根数",scoreOptions([5,15,30,60].map(m=>[m,m/5+" 根"]),def.lookback_minutes??5),
    "1 根比较相邻两次收盘。选择 15 分钟并回看 3 根，实际窗口为 45 分钟。");
  if(metric==="formula_bps"){
    row.formula=el("input");row.formula.type="text";row.formula.spellcheck=false;row.formula.required=true;row.formula.maxLength=192;
    row.formula.value=def.formula??"target(5) - 0.5 * btc(15)";scoreField(row.parameters,"实测涨跌幅计算式",row.formula,"target(5) 取当前采样周期的一根收益，btc(15) 取三根 BTC 收益。括号可填 5、15、30、60，对应 1、3、6、12 根。");
  }
  row.preview.value="";
  row.preview.setAttribute("aria-label","试算因子值 · "+kind.unit);
  row.previewLabel.textContent="试算因子值 · "+kind.unit;
  renderScoreMapping(row,def);
}
function appendScoreFactor(def,layer,autoName=false,inherited=null){
  const market=layer==="market",rows=market?marketScoreRows:scoreRows;
  const box=el("fieldset",undefined,"band-factor-row"),legend=el("legend"),grid=el("div",undefined,"field-grid three");
  const name=el("input");name.required=true;name.maxLength=64;name.value=def.name;
  scoreField(grid,"因子名称",name);
  const metric=def.metric;
  const choices=Object.entries(scoreMetricTypes).filter(([key])=>
    (!(key in scalpFields)||key===metric)&&(!market||key!=="kdj"&&(!entryPositionMetric(key)||key===metric)));
  const select=scoreField(grid,"因子类型",scoreOptions(choices.map(([key,m])=>[key,m.name]),metric));
  const weight=scoreNumber(grid,market?"市场相对权重":"交易相对权重",def.weight??(metric==="kdj"?0:1),0,100);
  const share=el("small",undefined,"field-hint");
  share.id="score-weight-note-"+(++scoreHintId);weight.setAttribute("aria-describedby",share.id);weight.parentElement.append(share);
  const description=el("p",undefined,"form-note"),parameters=el("div",undefined,"field-grid");
  const mappingControls=el("div",undefined,"field-grid"),legacy=el("div"),mappingHint=el("small",undefined,"field-hint");
  legacy.append(el("p","沿用此版本保存的评分。改用公式会替换这条因子的评分规则，保存为新版本后可应用。","form-note"));
  mappingControls.append(legacy);
  const scoreFormula=el("input");
  Object.assign(scoreFormula,{type:"text",spellcheck:false,required:true,maxLength:192});
  scoreField(mappingControls,"评分公式",scoreFormula);
  mappingHint.id="score-mapping-note-"+(++scoreHintId);
  scoreFormula.setAttribute("aria-describedby",mappingHint.id);scoreFormula.parentElement.append(mappingHint);
  const scoreRange=scoreField(mappingControls,"公式分值范围",scoreOptions([["formula","限制在 −100 到 +100"],["formula_unbounded","保留公式原值"]],"formula"),
    "保留原值时，超过 +100 或低于 −100 的分数也按原值参与周期和因子加权。");
  const previewLabel=el("span"),preview=el("input"),previewResult=el("output",undefined,"field-hint"),trial=el("label");
  preview.type="text";preview.inputMode="decimal";preview.placeholder="输入数值试算";
  previewResult.setAttribute("aria-live","polite");trial.append(previewLabel,preview,previewResult);mappingControls.append(trial);
  const kdjDetails=el("div");
  const row={layer,box,legend,name,weight,share,select,active:metric,description,parameters,cache:{},
    legacy,scoreFormula,scoreRange,mappingControls,kdjDetails,mappingHint,previewLabel,preview,previewResult};
  preview.addEventListener("input",event=>{event.stopPropagation();updateScorePreview(row);});
  preview.addEventListener("keydown",event=>{if(event.key==="Enter")event.preventDefault();});
  legacy.append(scoreAction("改用实测值公式",()=>{renderScoreMapping(row,{});scoreChanged();scoreFormula.focus();}));
  row.remove=scoreAction("移除因子",()=>{
    if(rows.length<=1)return;
    rows.splice(rows.indexOf(row),1);box.remove();scoreChanged();
  });
  box.append(legend,grid,description,parameters,kdjDetails,mappingControls,row.remove);
  $(market?"regime-score-weights":"score-factor-list").append(box);
  rows.push(row);renderScoreMetric(row,def,inherited);
  select.addEventListener("input",()=>{
    const previous=row.active;
    row.cache[previous]=readScoreRow(row);row.active=select.value;
    if(row.active==="kdj"||previous==="kdj")
      weight.value=row.cache[row.active]?.weight??(row.active==="kdj"?0:1);
    if(autoName)name.value=nextScoreName(rows.filter(other=>other!==row),scoreMetricTypes[row.active].name);
    renderScoreMetric(row,row.cache[row.active]||{},row.active===metric?inherited:null);
  });
  name.addEventListener("input",()=>{autoName=false;});
  return row;
}
function scoreModelFromForm(){
  const model={long_threshold:$("score-long").valueAsNumber,short_threshold:$("score-short").valueAsNumber,
    horizon_bars:Number($("score-horizon").value),factors:scoreRows.map(readScoreRow)};
  const wall=$("score-validation-from").value;
  if(wall)model.validation_from=scoreValidationEpoch(wall);
  if(loadedScore?.ema_config&&model.factors.some(f=>f.metric==="ema_trend"&&!f.ema_parameters))model.ema_config=loadedScore.ema_config;
  return model;
}
function scoreValidationEpoch(wall){return Date.parse(wall+"+08:00")/1000;}
function scoreValidationWall(epoch){
  if(!Number.isFinite(epoch))return "";
  const date=new Date((epoch+8*3600)*1000);
  return Number.isFinite(date.getTime())?date.toISOString().slice(0,16):"";
}
function editDirectionScore(model,regime,marketEma){
  loadedScore=model??null;
  marketScoreRows.length=scoreRows.length=0;
  $("regime-score-weights").replaceChildren();$("score-factor-list").replaceChildren();
  $("regime-score-up").value=regime?.up_threshold??40;$("regime-score-down").value=regime?.down_threshold??-40;
  $("score-long").value=model?.long_threshold??40;$("score-short").value=model?.short_threshold??-40;
  $("score-horizon").value=model?.horizon_bars??48;$("score-validation-from").value=scoreValidationWall(model?.validation_from);
  for(const factor of model?.factors??[])appendScoreFactor(factor,"entry",false,{...emaDefaults,...model.ema_config});
  for(const factor of regime?.factors??[])appendScoreFactor(factor,"market",false,{...emaDefaults,...marketEma});
  loadedScoreView=JSON.stringify(scoreModelFromForm());
}
function readDirectionScore(){
  const model=scoreModelFromForm();
  return loadedScore&&loadedScore.enabled!==false&&JSON.stringify(model)===loadedScoreView&&
    !loadedScore.factors.some(f=>f.metric==="ema_trend"&&f.sample_minutes&&!f.ema_parameters)?loadedScore:model;
}
function readRegimeScore(){
  return {up_threshold:$("regime-score-up").valueAsNumber,down_threshold:$("regime-score-down").valueAsNumber,
    factors:marketScoreRows.map(readScoreRow)};
}
function factorVersionParts(f){
  if(!f.metric)return [f.name,f.weight]; // Older market rows referenced the entry library by name.
  const gap=f.kdj_parameters?.mode==="line_gap";
  const mapping=f.metric==="kdj"?[gap?"line_gap":"kdj",...(gap?kdjGapKeys:Object.keys(kdjFields)).map(k=>f.kdj_parameters?.[k]??kdjFields[k][1])]:
    formulaScoring(f.scoring)?[f.scoring,f.score_formula.trim()]:f.scoring==="linear"?
    ["linear",f.points.map(p=>[p.value,p.score])]:["step",f.bands.map(b=>[b.min,b.score])];
  const shares=f.sample_weights?f.sample_minutes.map(m=>f.sample_weights[m]):null;
  const ema=f.ema_parameters;
  return [f.name,f.metric,f.weight,f.period,f.deviations,f.sample_minutes??(f.metric==="kdj"?[15]:null),shares,
    ema?[ema.fast_ema,ema.slow_ema,ema.slope_lookback]:null,f.timeframes??(f.metric==="boll_position"?[5]:null),
    f.lookback_minutes,f.formula,f.metric_id,f.factor_id,mapping];
}
function regimeScoreKey(model){
  return model?JSON.stringify([model.up_threshold,model.down_threshold,model.factors.map(factorVersionParts)]):"";
}
function scorePeriodLabel(f){
  const minutes=f.sample_minutes||f.timeframes||(f.metric==="kdj"?[15]:null);
  if(!minutes?.length)return "";
  const pool=f.timeframes&&!f.sample_minutes&&minutes.some(m=>m!==5);
  const total=minutes.reduce((sum,m)=>sum+(f.sample_weights?.[m]??1),0);
  const periods=minutes.map(m=>(m>=60?m/60+"h":m+"m")+
    (!pool&&minutes.length>1&&total>0?" "+weightPct(f.sample_weights?.[m]??1,total):""));
  const ema=f.ema_parameters;
  const kdj=f.metric==="kdj"?(f.kdj_parameters??{}):null;
  return " · "+periods.join(" / ")+(pool?"（旧布林包络）":"")+
    (ema?" · EMA "+ema.fast_ema+"/"+ema.slow_ema+"，斜率回看 "+ema.slope_lookback+" 根":"")+
    (kdj?" · KDJ("+[kdj.period??9,kdj.k_smoothing??3,kdj.d_smoothing??3].join(", ")+")"+(kdj.mode==="line_gap"?" · 盘中 K−D 线差":""):"");
}
function regimeScoreSummary(model,direction){
  if(soleEmaMarket(model,direction))return "市场状态 · "+model.factors[0].name+scorePeriodLabel(model.factors[0])+" · 上涨、震荡、下跌";
  const list=model.factors.filter(f=>f.weight>0).map(f=>f.name+"（权重 "+f.weight+"）"+scorePeriodLabel(f)).join("、");
  return "市场状态评分 · ≥ "+model.up_threshold+" 上涨，≤ "+model.down_threshold+" 下跌，其余震荡"+(list?" · "+list:"");
}
function usesExampleScore(model){
  const contributing=model.factors.filter(f=>f.weight>0);
  if(model.long_threshold!==40||contributing.length!==2)return false;
  const boll=contributing.find(f=>f.metric==="boll_position"),range=contributing.find(f=>f.metric==="range_position");
  return !!boll&&!!range&&[boll,range].every(f=>!(f.sample_minutes||f.timeframes)||JSON.stringify(f.sample_minutes||f.timeframes)==="[5]")&&range.period===20&&boll.weight>0&&3*boll.weight===2*range.weight&&
    [boll,range].every(f=>f.scoring==="formula"&&f.score_formula===defaultScoreFormula(f.metric));
}
function weightContributionHint(weight,total,layer){
  if(weight===0)return "权重为 0，本项对"+layer+"的贡献为 0。";
  if(!(Number.isFinite(weight)&&weight>0&&weight<=100&&total>0))return "有效权重占比 = 本项权重 ÷ 本层全部正权重之和。";
  const share=weightPct(weight,total);
  return "本项权重 ÷ 本层总权重 = "+weight+" ÷ "+Number(total.toPrecision(12))+" ≈ "+share+"。本项贡献 = 因子分 × "+share+"。";
}
function weightPct(weight,total){return Number((100*weight/total).toPrecision(5))+"%";}
function updateFrameWeights(row){
  const selected=row.frames.filter(f=>f.checked);
  const total=selected.reduce((sum,f)=>sum+row.frameWeights[f.value].valueAsNumber,0);
  row.frames[0].setCustomValidity(selected.length?"":"至少选择一个采样 K 线周期。");
  for(const check of row.frames){
    const field=row.frameWeights[check.value],included=check.checked&&!row.legacyPool;
    field.disabled=field.parentElement.hidden=!included;
    field.setCustomValidity(included&&total===0?"请为本因子至少一个周期设置正权重。":"");
    row.frameShares[check.value].textContent=Number.isFinite(total)&&total>0?
      "本因子内占比 "+weightPct(field.valueAsNumber,total):"至少一个周期的权重须大于 0。";
  }
}
function nextScoreName(rows,base){
  const names=new Set(rows.map(r=>r.name.value.trim()));let name=base;
  for(let i=2;names.has(name);i++)name=base+" "+i;
  return name;
}
function updateScoreRows(rows,layerLabel){
  const weights=rows.map(r=>r.weight.valueAsNumber),names=rows.map(r=>r.name.value.trim());
  const total=weights.every(w=>Number.isFinite(w)&&w>=0&&w<=100)?weights.reduce((a,b)=>a+b,0):NaN;
  const kdjRows=rows.filter(row=>row.active==="kdj");
  for(const [i,r] of rows.entries()){
    r.legend.textContent=names[i]||"评分因子";
    r.name.setCustomValidity(!names[i]||/[\x00-\x1f\x7f]/.test(names[i])?"请输入不含控制字符的名称。":names.indexOf(names[i])!==i?"本页的因子名称须唯一。":"");
    r.weight.setCustomValidity(weights.every(w=>w===0)&&i===0?"请为本页至少一个因子设置正权重。":"");
    const kdj=r.active==="kdj";
    const kdjChoice=Array.from(r.select.options).find(opt=>opt.value==="kdj");
    if(kdjChoice)kdjChoice.disabled=!kdj&&kdjRows.length>0;
    r.select.setCustomValidity(kdj&&kdjRows.length>1?"交易信号层只可配置一个 KDJ 因子。":"");
    r.share.textContent=kdj&&weights[i]===0?"权重为 0，仅观察 K、D、J 和信号，开仓贡献为 0。":
      weightContributionHint(weights[i],total,layerLabel);
    if(kdj){
      for(const key of ["cross_full_gap","divergence_full_k","divergence_full_atr"])
        r.kdj[key].setCustomValidity(r.kdj[key].valueAsNumber<=0?"满分幅度须大于 0。":"");
      r.kdj.pivot_max_gap.setCustomValidity(r.kdj.pivot_max_gap.valueAsNumber<r.kdj.pivot_min_gap.valueAsNumber?"最大间隔须大于或等于最小间隔。":"");
    }
    if(r.active==="formula_bps")r.formula.setCustomValidity(entryFormulaIssue(r.formula.value));
    if(r.frames)updateFrameWeights(r);
    if(r.ema)r.ema.fast_ema.setCustomValidity(r.ema.fast_ema.valueAsNumber>=r.ema.slow_ema.valueAsNumber?"快 EMA 周期须小于慢 EMA 周期。":"");
    r.scoreFormula.setCustomValidity(kdj||r.savedMapping?"":formulaIssue(r.scoreFormula.value));
    updateScorePreview(r);r.remove.disabled=rows.length<=1;
  }
}
function updateDirectionScore(locked,active,market){
  const entry=$("direction-score-editor"),regime=$("regime-score-settings");
  entry.hidden=!active;entry.disabled=locked||!active;
  regime.hidden=!market;regime.disabled=locked||!market;
  if(market){
    const up=$("regime-score-up"),down=$("regime-score-down");
    const only=marketScoreRows.length===1&&readScoreRow(marketScoreRows[0]);
    const simple=only&&only.weight>0&&activePeriodCount(only)===1&&standardEmaFactor(only)&&
      up.valueAsNumber>0&&up.valueAsNumber<=100&&down.valueAsNumber<0&&down.valueAsNumber>=-100;
    $("regime-score-thresholds").hidden=simple;
    up.setCustomValidity(!marketScoreRows.length?"请添加至少一个市场因子。":up.valueAsNumber>0?"":"上涨分界须大于零。");
    down.setCustomValidity(down.valueAsNumber<0?"":"下跌分界须小于零。");
    $("regime-score-note").textContent=simple?"高周期 EMA 随盘中行情更新，上涨、震荡、下跌分别记为 +100、0、−100。当前因子占市场分的 100%。":
      "每次行情轮询用最新价试算各周期因子，先按周期权重合成因子分，再按市场权重合成当次开仓使用的市场分。";
    $("regime-use-ema").hidden=!marketScoreRows.length||!marketScoreRows.every(row=>entryPositionMetric(row.active));
    $("regime-add-factor").disabled=marketScoreRows.length>=16;
    updateScoreRows(marketScoreRows,"市场分");
  }
  if(active){
    const long=$("score-long"),short=$("score-short"),validation=$("score-validation-from"),epoch=scoreValidationEpoch(validation.value);
    long.setCustomValidity(!scoreRows.length?"请添加至少一个入场因子。":long.valueAsNumber>0?"":"做多开仓值须大于 0。");
    short.setCustomValidity(short.valueAsNumber<0?"":"做空开仓值须小于 0。");
    validation.setCustomValidity(validation.value&&!(Number.isInteger(epoch)&&epoch>0&&epoch%300===0)?"请输入对齐 5 分钟的北京时间。":"");
    const scoreModel=scoreModelFromForm();
    $("score-signal-note").textContent="每次行情轮询用最新成交价更新所有周期的因子，先合成周期分再按因子权重加总。综合分达标且场景允许该方向时，在本根 5 分钟 K 线产生一次候选。";
    $("score-example").hidden=!usesExampleScore(scoreModel);
    $("score-add-factor").disabled=scoreRows.length>=16;
    updateScoreRows(scoreRows,"交易方向分");
  }
}
function directionScoreSummary(model,timing){
  const factors=model.factors.filter(f=>f.weight>0||f.metric==="kdj").map(f=>{
    const method=f.metric==="kdj"?"":(f.scoring==="formula_unbounded"?"公式原值":f.scoring==="formula"?"实测值公式":"原版评分")+"，";
    return f.name+"（"+method+(f.weight>0?"权重 "+f.weight:"仅观察")+"）"+scorePeriodLabel(f);
  });
  return (timing==="intrabar"?"盘中全因子评分":intrabarKdjScore(model)?"盘中 K−D 加权评分":"5 分钟收盘加权评分")+" · ≥ "+model.long_threshold+" 做多，≤ "+model.short_threshold+" 做空 · "+
    factors.join("、")+" · 历史涨跌观察 "+(5*(model.horizon_bars??48))+" 分钟"+
    (model.validation_from?" · 独立验证自 "+scoreValidationWall(model.validation_from).replace("T"," ")+"（北京时间）":"");
}
function scoreVersionKey(model){
  if(!model)return "";
  const ema=model.ema_config||{};
  return JSON.stringify([model.enabled!==false,model.long_threshold,model.short_threshold,model.horizon_bars??48,model.validation_from??null,
    [ema.timeframe_minutes,ema.fast_ema,ema.slow_ema,ema.slope_lookback],model.factors.map(factorVersionParts)]);
}
document.addEventListener("DOMContentLoaded",()=>{
  for(const [id,layer,rows] of [["regime-add-factor","market",marketScoreRows],["score-add-factor","entry",scoreRows]]){
    $(id).onclick=()=>{
      if(rows.length>=16)return;
      const metric=layer==="entry"?"range_position":rows.some(r=>r.active==="ema_trend")?"ema_gap_bps":"ema_trend";
      const row=appendScoreFactor({name:nextScoreName(rows,scoreMetricTypes[metric].name),metric,weight:rows.length?1:100},layer,true);
      scoreChanged();row.select.focus();
    };
  }
  $("regime-use-ema").onclick=()=>{
    if(!marketScoreRows.length||!marketScoreRows.every(row=>entryPositionMetric(row.active)))return;
    marketScoreRows.length=0;$("regime-score-weights").replaceChildren();
    const ema=appendScoreFactor({name:"高周期 EMA 趋势",metric:"ema_trend",weight:100},"market");
    scoreChanged();ema.name.focus();
  };
});
