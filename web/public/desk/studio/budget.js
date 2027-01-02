"use strict";

function readBandSizing(plan,key){
  plan.max_loss_pct=key==="budget"||!$("band-loss-limit").value?null:$("band-loss-limit").valueAsNumber;
  if(key!=="settled")delete plan.kelly;
  else plan.kelly={fraction:Number(($("kelly-fraction").valueAsNumber/100).toPrecision(15)),
    min_trades:$("settled-min").valueAsNumber,use_replay:$("settled-history").value==="replay"};
}
function showSizingField(id,visible,locked){
  const input=$(id);
  input.disabled=!visible||locked;
  input.closest("label").hidden=!visible;
}
function sizingOptions(id,choices,value,locked){
  const input=$(id),signature=JSON.stringify(choices);
  if(input.dataset.choices!==signature){
    input.replaceChildren(...choices.map(([key,label,disabled])=>{
      const option=new Option(label,key);
      option.disabled=!!disabled;
      return option;
    }));
    input.dataset.choices=signature;
  }
  input.value=value;
  input.disabled=locked||choices.length===1;
}
const algorithmFieldIds={
  fraction:"sizing-fraction",win_rate_pct:"sizing-win-rate",reward_risk:"sizing-reward-risk",
  notional_usdt:"sizing-notional",pct:"sizing-pct",max_loss_pct:"sizing-loss",
  min_trades:"sizing-min-trades",expression:"sizing-expression"
};
// Native margin on scoring and Bollinger strategies is the existing budget
// slider, not a second percentage applied to it.
function algorithmField(key,sizing){
  if(key==="pct"&&sizing.key==="margin"&&sizing.family!=="formula")return $("demo-slider");
  return $(algorithmFieldIds[key]);
}
function readSharedSizing(sizing=activeSizing()){
  if(!sizing.shared)return;
  const result={method:sizing.key};
  for(const key of PositionSizing.fields(sizing.key,$("sizing-source").value)){
    const field=algorithmField(key,sizing);
    if(key==="fraction"){
      const original=Number(field.dataset.fraction);
      result[key]=field.value===field.dataset.display&&Number.isFinite(original)?original:
        Number((field.valueAsNumber/100).toPrecision(15));
    }else result[key]=key==="expression"?field.value.trim():field.valueAsNumber;
  }
  return result;
}
function loadSizingInputs(edit,sizing){
  if(!sizing.shared)return;
  const stored=PositionSizing.config(state.draft);
  const root=edit.originalRoute==="native"?edit.family:"stage";
  const saved=edit.drafts?.[sizing.family+"/"+sizing.key]||
    (root===sizing.family&&stored?.method===sizing.key?stored:{});
  let fields=PositionSizing.parameters[sizing.key];
  if(sizing.key==="kelly"){
    $("sizing-source").value=saved.source??(saved.win_rate_pct!=null?"custom":"history");
    // Reset both sources when a different strategy is loaded. The inactive
    // values stay in this editor only and never enter the serialized policy.
    fields=[...fields,"min_trades"];
  }
  for(const key of fields){
    const field=algorithmField(key,sizing);
    if(field.id==="demo-slider")continue;
    if(key==="fraction"){
      const fraction=saved.fraction??.25;
      field.value=marketFilterDisplay(fraction,100);
      field.dataset.fraction=String(fraction);
      field.dataset.display=field.value;
    }else field.value=saved[key]??({min_trades:30,reward_risk:1.5}[key]??"");
  }
}
function sizingDisplay(value){
  if(!Number.isFinite(value))return "—";
  if(value>0&&value<.0001)return "<0.0001";
  return value.toLocaleString("zh-CN",{maximumFractionDigits:Math.abs(value)<100?4:2});
}
function projectedKelly(sizing){
  if(!sizing||sizing.method!=="kelly"||sizing.min_trades!=null)return null;
  const {win_rate_pct:p,reward_risk:r,fraction:f}=sizing;
  if(!(p>=0&&p<=100&&r>=.1&&r<=20&&f>0&&f<=1))return null;
  return Math.max(0,(p/100-(1-p/100)/r)*f);
}
function renderSizingInputs(sizing,locked){
  const forecast=sizing.shared&&sizing.key==="kelly",source=$("sizing-source").value;
  showSizingField("sizing-source",forecast,locked);
  if(forecast&&source==="history")txt("sizing-method-note","按历史净胜率和净盈亏比分配预算。在线读取同账户、同合约已结算的样本，回测只用已平仓的模拟参考交易。样本不足或优势非正时跳过开仓。新策略可选自定义。");
  const fields=sizing.shared?PositionSizing.fields(sizing.key,source):[];
  const unit={principal:["初始本金保证金占比","%","例如 IF(side > 0, 5, 3)"],equity:["当前权益保证金占比","%","例如 5"],lot_formula:["目标合约张数","张","例如 FLOOR(principal / 10)"],notional_formula:["目标名义金额","USDT","例如 principal * 0.2"]}[sizing.key]||["可开数量占比公式","%","例如 MIN(25, 100 / MAX(1, capacity))"];
  txt("sizing-expression-title",unit[0]);txt("sizing-expression-unit",unit[1]);
  $("sizing-expression").placeholder=unit[2];
  const margin=sizing.key==="margin";
  const visible=fields.filter(k=>algorithmField(k,sizing).id!=="demo-slider");
  $("sizing-parameters").hidden=!visible.length;
  $("sizing-pct").min=margin?"0.01":"0";
  txt("sizing-pct-label",margin?"可用保证金占比":"可开数量占比");
  for(const [key,id] of Object.entries(algorithmFieldIds)){
    const active=visible.includes(key),field=$(id);
    showSizingField(id,active,locked);
    const invalid=active&&field.value!==""&&key!=="win_rate_pct"&&key!=="expression"&&!(field.valueAsNumber>0);
    let issue=invalid?"请输入大于 0 的数值。":"";
    if(active&&key==="expression"&&field.value){
      try{
        const inputs={principal:null,leverage:null,lot_size:null,price:null,mark:null,entry:null,side:null,equity:null,capacity:null,adds:null};
        for(const d of ruleModel()?.indicator_library||[])for(const k of Object.keys(clockNames))inputs[k+"."+d.id]=null;
        for(const k of Object.keys(scoreVariables))if(decisionEdit||SignalLayers.active(factorEdit,k))inputs[k]=null;
        ruleEvaluate(field.value,inputs);
      }
      catch(e){issue="请检查仓位公式。"+e.message;}
    }
    field.setCustomValidity(issue);
  }
  const result=$("sizing-result"),pct=projectedKelly(readSharedSizing(sizing));
  result.hidden=pct==null;
  result.dataset.warn=String(pct===0);
  if(pct!=null)result.textContent=pct>0?"凯利分配比例 "+sizingDisplay(pct*100)+"% · 仍受可开额度与风险限制。":"当前预期优势非正，将跳过新开仓。";
}
function renderSizingControls(){
  const edit=state.sizing;
  if(!edit)return;
  const staged=modulesOn(),formula=edit.family==="formula",current=PositionSizing.resolve(edit,staged);
  const locked=state.readOnly||!!state.profileBusy||!state.csrf||edit.family==="template";
  const precise=formula&&StrategyComponents.precise();
  const choices=[["native",formula?"基础执行":PositionSizing.families[edit.family].title]];
  if(moduleEditorAvailable()){
    choices.push(["stage",PositionSizing.routes.stage,precise]);
    if(edit.originalRoute==="calibrated")choices.push(["calibrated",PositionSizing.routes.calibrated+" · 仅供查阅"]);
  }
  if(formula){
    const available=StrategyComponents.canMatch();
    choices.push(["precise",!available&&!precise?"精细分仓 · 缺少逐笔数据源":"精细分仓",staged||!available&&!precise]);
  }
  sizingOptions("execution-family",choices,precise?"precise":edit.route,locked);
  if(precise)sizingOptions("sizing-method",[["layered","分批风险预算"]],"layered",true);
  else sizingOptions("sizing-method",current.choices.map(k=>[k,PositionSizing.methods[k].title]),current.key,locked);
  txt("sizing-method-note",precise?"按下方仓位模块和风险预算计算首仓与追加。":current.method.help);
  const status=$("sizing-constraints");
  const changed=edit.originalRoute!==edit.route;
  const notes=current.note?[current.note]:[];
  if(staged)notes.push("选择基差或跨市场缩量时，需要同步的参照行情。");
  if(staged&&current.shared)notes.push("算法先计算整笔计划，再按原有首仓、追加与保护规则执行。");
  if(changed&&edit.route==="native")notes.push("已切回"+current.title+"，原分仓与独立保护规则停用。保存前可切回查看原参数。");
  if(changed&&edit.route==="stage"&&!formula)notes.push("通用分仓使用独立的名义上限和退出规则，请核对持仓方向、止损和止盈。");
  if(edit.route==="calibrated"&&!current.shared)notes.push("历史指令沿用归档中的信号和退出时间。实时运行请在信号与入场步骤配置策略组件。");
  const limited=edit.route==="calibrated"&&current.key==="cap";
  const cap=$("stage-cap");
  cap.min=limited?"10":edit.route==="calibrated"?"0.01":"0.000001";
  cap.max=limited?"100":edit.route==="calibrated"?"1000000000":"";
  cap.step=limited?"1":edit.route==="calibrated"?"0.01":"any";
  cap.placeholder=limited?"10 至 100 整数":"输入整笔上限";
  if(limited)notes.push("校准模型固定上限须为 10 至 100 的整数 USDT。");
  status.hidden=precise||!notes.length;
  status.textContent=notes.join(" ");
  status.dataset.changed=String(changed);
  const mode=$("contract-margin-mode"),hint=$("contract-margin-note");
  const crossed=mode.value==="crossed",inherited=mode.value==="inherit";
  showSizingField("contract-margin-mode",edit.family!=="template",locked);
  hint.hidden=edit.family==="template"||!inherited&&!crossed;
  hint.classList.toggle("crossed",crossed);
  hint.textContent=inherited?"Gate 沿用合约设置 · Bitget "+(state.draft?.bitget_margin_mode==="crossed"?"全仓":"逐仓")+" · OKX、币安逐仓":crossed?"全仓会共享账户保证金，风险可能超过本次预算。":"";
  showSizingField("stage-leverage",formula,locked);
  showSizingField("position-leverage",!formula&&edit.family!=="template",locked);
  $("stage-budget").hidden=!staged;
  for(const id of ["stage-margin-pct","stage-capital"])showSizingField(id,marginPlan(),locked);
  showSizingField("stage-cap",staged,locked);
  renderSizingInputs(precise?{shared:false}:current,locked);
  const native=current.shared?null:current.key;
  showSizingField("fixed-order-notional",native==="fixed",locked);
  showSizingField("kelly-fraction",["kelly","settled"].includes(native),locked);
  showSizingField("kelly-win-rate",native==="kelly"&&state.kellySizingPreview,locked);
  showSizingField("band-loss-limit",["loss","settled"].includes(native),locked);
  $("band-loss-limit").required=native==="loss";
  $("band-loss-limit").placeholder=native==="settled"?"可选，额外限制单笔亏损":"输入权益百分比";
  for(const id of ["settled-min","settled-history"])showSizingField(id,native==="settled",locked);
}
function changeSizing(input){
  if(input.id==="execution-family"&&factorEdit&&(input.value==="precise"||StrategyComponents.precise())){
    StrategyComponents.switchPrecision(input.value==="precise");
    return;
  }
  const edit=state.sizing,previousSizing=activeSizing();
  if(previousSizing.shared){
    edit.drafts??={};
    const draft=readSharedSizing(previousSizing);
    if(previousSizing.key==="kelly"){
      draft.source=$("sizing-source").value;
      for(const key of ["min_trades","win_rate_pct","reward_risk"])draft[key]=$(algorithmFieldIds[key]).value;
    }
    edit.drafts[previousSizing.family+"/"+previousSizing.key]=draft;
  }
  if(input.id==="execution-family"){
    if(factorEdit&&edit.route==="native"){
      const conflict=RiskComponents.stageConflict(factorEdit);
      if(conflict||StrategyComponents.precise()){
        input.value=edit.route;
        return showEditingIssue({node:input,message:conflict||"请先关闭精细分仓。"});
      }
      const size=document.querySelector('#factor-step-4 [data-rule-field="size"]');
      if(size&&(!size.validity.valid||!size.value.trim())){
        input.value=edit.route;
        showEditingIssue({node:size,message:"请先补全仓位比例或公式，分仓会保留这份设置。"});
        return;
      }
    }
    // Calibration has its own reference and exit semantics. A temporary visit
    // must not reset the user's portable execution settings.
    if(edit.route==="calibrated"&&edit.portable){
      for(const [id,value] of Object.entries(edit.portable))$(id).value=value;
    }
    edit.route=input.value;
    if(edit.route==="calibrated"){
      const defaults={"stage-reference":"BTC_USDT","stage-opposite":"ignore","stage-stop-mode":"limit",
        "stage-take-mode":"limit","stage-hedge":"single","stage-sharing":"shared","stage-breakeven":"","stage-trailing":""};
      edit.portable={};
      for(const [id,value] of Object.entries(defaults)){
        edit.portable[id]=$(id).value;
        $(id).value=value;
      }
    }
  }else{
    const staged=modulesOn(),previous=edit.stageMethod;
    PositionSizing.select(edit,staged,input.value,factorEdit?.risk);
    if(staged&&edit.route==="calibrated"&&(previous==="cap"||edit.stageMethod==="cap")){
      // Fixed and percentage plans have different allowed notional ranges.
      const cap=$("stage-cap");
      edit.calibratedCaps??={};
      edit.calibratedCaps[previous==="cap"?"cap":"margin"]=cap.value;
      const validFixed=Number.isInteger(cap.valueAsNumber)&&cap.valueAsNumber>=10&&cap.valueAsNumber<=100;
      cap.value=edit.calibratedCaps[edit.stageMethod==="cap"?"cap":"margin"]??(edit.stageMethod==="cap"&&!validFixed?"":cap.value);
    }
  }
  loadSizingInputs(edit,activeSizing());
  scheduleEstimate();state.dirty=true;
  txt("profile-message","");
  if(factorEdit)renderRules();
  syncWorkTabs();
  setModuleMode();
}
