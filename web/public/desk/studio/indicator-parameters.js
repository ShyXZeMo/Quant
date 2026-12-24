"use strict";

// The formula is the saved value. These controls edit its numeric literals in place.
const indicatorParameterSpecs={
  UTTRAIL:[scalpFields.ut_bot.key,scalpFields.ut_bot.atr_period],
  UTCROSS:[null,scalpFields.ut_bot.confirm_body],
  STC:[scalpFields.stc.length,scalpFields.stc.fast,scalpFields.stc.slow,scalpFields.stc.smooth],
  STCTURN:[null,scalpFields.stc.lower,scalpFields.stc.upper],
  HULL:[scalpFields.hull.length]
};
function editableIndicatorCall(source){
  const match=/^\s*([a-zA-Z]+)\s*\(([^()]*)\)\s*$/.exec(source);
  if(!match)return null;
  const name=match[1].toUpperCase(),spec=indicatorParameterSpecs[name];
  if(!spec)return null;
  const args=match[2].split(",").map(arg=>arg.trim());
  if(args.length!==spec.length)return null;
  const number=/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i;
  if(!args.every((arg,i)=>spec[i]?arg===""||number.test(arg):/^[a-z][a-z\d_]*$/i.test(arg)))return null;
  return {name,args,spec};
}
function installIndicatorParameters(box,expression){
  const grid=el("div",undefined,"field-grid three");box.append(grid);
  let currentName,fields=[];
  function sync(){
    const call=editableIndicatorCall(expression.value);
    grid.hidden=!call;
    if(currentName!==call?.name){
      currentName=call?.name;grid.replaceChildren();fields=[];
      if(call)fields=call.spec.map((spec,i)=>{
        if(!spec)return null;
        const [label,initial,min,max,hint]=spec;
        const field=scoreNumber(grid,label,null,min,max,hint+" 默认 "+initial+"。");
        const integer=!(call.name==="UTTRAIL"&&i===0||call.name==="STC"&&i===3||call.name==="STCTURN");
        field.step=integer?"1":"any";
        field.addEventListener("input",event=>{
          event.stopPropagation();
          const latest=editableIndicatorCall(expression.value);
          if(!latest||latest.name!==currentName)return;
          latest.args[i]=integer&&Number.isInteger(field.valueAsNumber)?String(field.valueAsNumber):field.value;
          expression.value=latest.name+"("+latest.args.join(", ")+")";
          expression.dispatchEvent(new Event("input",{bubbles:true}));
        });
        return field;
      });
    }
    if(!call)return;
    fields.forEach((field,i)=>{
      if(!field)return;
      if(String(field.value)!==call.args[i])field.value=call.args[i];
      field.setCustomValidity("");
    });
    if(call.name==="STC"&&fields[1].valueAsNumber>=fields[2].valueAsNumber){
      fields[1].setCustomValidity("快 EMA 周期须短于慢 EMA。");
    }else if(call.name==="STCTURN"&&fields[1].valueAsNumber>=fields[2].valueAsNumber){
      fields[1].setCustomValidity("低位上界须小于高位下界。");
    }
  }
  expression.addEventListener("input",sync);sync();
  return grid;
}

// Only offer shared inputs when the actual formulas implement the template.
// Custom formulas retain their exact meaning and can always be edited in the outputs panel.
function bundleParameterModel(card){
  const [first,second,third]=card.rows;
  if(!first)return null;
  const compact=row=>row?.expression.value.replace(/\s+/g,"").toLowerCase()||"";
  const base=first.boundId.toLowerCase();
  const period=(label,hint)=>[label,1,500,1,hint];
  if(card.kind==="ema"){
    const match=/^ema\(close,(\d+)\)$/.exec(compact(first));
    if(match)return {values:[match[1]],spec:[period("EMA 周期","按所选采样周期的收盘价计算，默认 20 根。")],
      expressions:([n])=>["EMA(close, "+n+")"]};
  }
  if(card.kind==="macd"){
    const lines=/^ema\(close,(\d+)\)-ema\(close,(\d+)\)$/.exec(compact(first));
    const signal=/^ema\(([a-z][a-z0-9_]*),(\d+)\)$/.exec(compact(second));
    if(lines&&signal&&signal[1]===base)return {
      values:[lines[1],lines[2],signal[2]],spec:[
        period("快 EMA 周期","默认 12 根。较短周期对价格变化反应更快。"),
        period("慢 EMA 周期","默认 26 根。快慢 EMA 之差构成线差输出。"),
        period("信号线周期","对线差再做 EMA 平滑，默认 9 根。")],
      expressions:([fast,slow,n])=>["EMA(close, "+fast+") - EMA(close, "+slow+")","EMA("+first.boundId+", "+n+")"]};
  }
  if(card.kind==="boll"){
    const mid=/^sma\(close,(\d+)\)$/.exec(compact(first));
    const band=/^([a-z][a-z0-9_]*)([+-])((?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)\*std\(close,(\d+)\)$/;
    const upper=band.exec(compact(second)),lower=band.exec(compact(third));
    if(mid&&upper&&lower&&upper[1]===base&&lower[1]===base&&upper[2]==="+"&&lower[2]==="-"
      &&Number(upper[3])===Number(lower[3])&&upper[4]===mid[1]&&lower[4]===mid[1])return {
      values:[mid[1],upper[3]],spec:[period("布林周期","中轨均线和上下轨标准差共用此周期，默认 20 根。"),
        ["标准差倍数",0,null,"any","相对中轨的距离为此倍数乘标准差，默认 2。"]],
      expressions:([n,m])=>["SMA(close, "+n+")",...[" + "," - "].map(op=>first.boundId+op+m+" * STD(close, "+n+")")]};
  }
  return null;
}
function syncBundleParameters(card){
  const model=bundleParameterModel(card);
  if(!model){
    if(card.bundle){card.bundle.grid.remove();card.bundle=null;}
    return;
  }
  if(!card.bundle){
    const grid=el("div",undefined,"field-grid three");card.parameters.append(grid);
    const fields=model.spec.map(([label,min,max,step,hint])=>{
      const input=scoreNumber(grid,label,null,min,max,hint);input.step=step;
      input.addEventListener("input",event=>{
        event.stopPropagation();
        const {fields}=card.bundle,values=fields.map(f=>f.value);
        if(fields.some(f=>!f.validity.valid||!Number.isFinite(f.valueAsNumber)))return;
        const current=bundleParameterModel(card);
        if(!current)return;
        current.expressions(values).forEach((formula,i)=>{card.rows[i].expression.value=formula;});
        catalogEdited();
      });
      return input;
    });
    card.bundle={grid,fields};
  }
  const signature=JSON.stringify(model.values);
  if(card.bundle.signature!==signature){
    card.bundle.signature=signature;
    model.values.forEach((value,i)=>{card.bundle.fields[i].value=value;});
  }
}
