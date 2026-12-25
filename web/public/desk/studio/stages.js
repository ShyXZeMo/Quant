"use strict";

// The execution route is explicit. Advanced fields cannot change the route.
function moduleEditorAvailable(){
  const p=state.draft;
  return !!(state.comboEditor?.score&&p&&(factorEdit||decisionEdit&&p.score_only&&p.direction_score&&!p.demo_atr));
}
function modulesOn(){
  return moduleEditorAvailable()&&!!state.sizing&&state.sizing.route!=="native";
}
function activeSizing(){
  return PositionSizing.resolve(state.sizing,modulesOn());
}
function marginPlan(){
  return modulesOn()&&state.sizing.stageMethod!=="cap";
}
function executionPlan(p){
  if(p?.a1_full)return p.a1_full;
  if(!p?.execution_modules)return null;
  if(QuantCalibration.is(p))return {...p.execution_modules.context,...p.execution_modules.allocation};
  const pos=p.custom_position||p.rules||{},ctx=p.execution_modules.context;
  const {sizing,margin,...sections}=p.execution_modules;
  return {...Object.assign({},...Object.values(sections)),margin,...(sizing?{sizing}:{}),cap:ctx?.cap??pos.fixed_notional_usdt,
    minutes:p.decision_rules?.minutes||p.rules?.minutes||15,contract:ctx?.contract||"ETH_USDT",
    leverage:pos.leverage,take_pct:ctx?.take_pct??pos.fixed_take_pct??0,stop_pct:ctx?.stop_pct??pos.fixed_stop_pct??0};
}
function portableStage(){
  return state.sizing?.route!=="calibrated";
}
function incompatibleCalibration(){
  return !!ruleModel()?.events||!!$("stage-breakeven").value||!!$("stage-trailing").value||
    !!$("fixed-stop-percent").value&&$("stage-stop-mode").value==="fixed"||
    !!$("position-fixed-take").value&&$("stage-take-mode").value==="fixed"||$("p-event_policy").value!=="off"||$("stage-hedge").value==="dual"||
    $("paper-symbol").value!=="ETH_USDT"||
    ruleModel()?.minutes!==15||$("score-entry-clock").value!=="intrabar"||
    !marginPlan()&&(+$("stage-cap").value>100||+$("stage-cap").value<10||
    !Number.isInteger(+$("stage-cap").value))||+$("module-field-budget")?.value>3||
    +$("position-fixed-take").value>10||+$("fixed-stop-percent").value>5;
}
function stageReference(){
  return $("paper-symbol").value==="BTC_USDT"?"ETH_USDT":"BTC_USDT";
}
function changeStagePeriod(){
  const n=Number($("stage-period").value),m=ruleModel(),old=m?.minutes;
  if(!m||old===n)return;
  if(decisionEdit){
    const direction=cloneRules(readDirectionScore()),regime=cloneRules(readRegimeScore());
    for(const model of [direction,regime])for(const factor of model?.factors||[]){
      if(factor.sample_minutes?.length!==1||factor.sample_minutes[0]!==old)continue;
      factor.sample_minutes=[n];
      if(factor.sample_weights)factor.sample_weights={[n]:factor.sample_weights[old]??100};
    }
    editDirectionScore(direction,regime,state.draft?.regime_config);
  }
  m.minutes=n;ruleChanged(true,true);
}
function updateStageScope(locked){
  const available=moduleEditorAvailable(),on=modulesOn(),portable=portableStage(),formula=!!factorEdit;
  $("stage-inputs").hidden=!available;
  $("stage-controls").hidden=$("stage-controls").disabled=$("entry-options").hidden=!on;
  $("stage-reference").closest("label").hidden=!on;
  $("formula-scene-wrap").hidden=!on||!formula;
  if(!available)return;
  const dual=$("stage-hedge").value==="dual",share=$("stage-long-pct").valueAsNumber;
  $("stage-period").value=String(ruleModel().minutes);
  $("stage-period").disabled=locked;
  $("stage-reference").disabled=locked||!portable;
  $("stage-reference").required=false;
  $("stage-hedge").disabled=locked||!portable;
  $("stage-holding").hidden=!portable;
  const margin=marginPlan();
  for(const id of ["stage-margin-pct","stage-capital"]){
    $(id).closest("label").hidden=!margin;
    $(id).disabled=locked||!margin;
  }
  $("stage-margin-note").hidden=!margin;
  if(margin){
    const pct=$("stage-margin-pct").valueAsNumber,capital=$("stage-capital").valueAsNumber;
    const leverage=$(formula?"stage-leverage":"position-leverage").valueAsNumber;
    const cap=$("stage-cap").valueAsNumber;
    const gross=capital*pct/100*leverage,pilot=+$("module-field-pilot").value;
    const policy=readSharedSizing(),fraction=projectedKelly(policy);
    const upper=Math.min(gross,cap,capital/(1/leverage+.00075*(2+1/leverage)));
    let sample="请设置比例、初始资金、杠杆和名义上限。";
    if(cap>0&&gross>0&&pct<=100){
      sample="按初始资金估算，保证金预算 "+sizingDisplay(capital*pct/100)+" USDT，名义上限 "+sizingDisplay(upper)+" USDT。";
      let target;
      if(!policy)target=upper;
      else if(fraction!=null)target=Math.min(gross*fraction,upper);
      else if(policy.method==="ratio"&&policy.pct>0&&policy.pct<=100)target=upper*policy.pct/100;
      else if(policy.method==="fixed"&&policy.notional_usdt>0){
        if(policy.notional_usdt<=upper)target=policy.notional_usdt;
        else sample+="当前目标超过可开上限，将跳过开仓。";
      }
      if(target>0)sample+=(policy?"按算法分配后约 "+sizingDisplay(target)+" USDT，":"")+"首仓约 "+sizingDisplay(target*pilot/100)+" USDT（分侧、缩量及取整前）。";
    }
    txt("stage-margin-note",sample+" 实际仓位还受费用、任务额度和系统风控限制。全仓亏损可能超过本笔预算。");
  }
  $("stage-long-pct").disabled=locked||!dual;
  $("stage-long-wrap").hidden=$("stage-short-wrap").hidden=$("stage-budget-note").hidden=!dual;
  for(const id of ["stage-breakeven","stage-trailing"])showSizingField(id,portable,locked);
  $("stage-opposite-wrap").hidden=dual||on&&!portable;
  $("stage-opposite").disabled=locked||$("stage-opposite-wrap").hidden;
  const bounds=$("stage-exit-method").value==="bands";
  $("stage-exit-method-wrap").hidden=!on||!portable;
  $("stage-exit-method").disabled=locked||!on||!portable;
  $("stage-exit-method").options[1].disabled=dual||!!factorEdit?.execution;
  txt("stage-target-unit",bounds?"初始目标 · ATR 倍数":"初始目标 · 风险倍数");
  $("stage-take-mode").options[1].textContent=bounds?"与 ATR 目标取较近者":"与风险倍数取较近者";
  $("formula-take").placeholder=bounds?"留空用独立 ATR 目标":"留空用风险倍数";
  for(const key of ["stop","take"]){
    const set=!!$(formula?"formula-"+key:key==="take"?"position-fixed-take":"fixed-stop-percent").value;
    $("formula-"+key+"-wrap").hidden=!formula;
    $("formula-"+key).disabled=locked||!formula;
    $("stage-"+key+"-mode-wrap").hidden=!set||!portable;
    $("stage-"+key+"-mode").disabled=locked||!set||!portable;
    const atr=key==="stop"?"stage-atr":"stage-reward";
    $(atr+"-wrap").hidden=!on||!portable||set&&$("stage-"+key+"-mode").value==="fixed";
    $(atr).disabled=locked||$(atr+"-wrap").hidden;
    for(const edge of ["min","max"]){
      const node=$("stage-"+key+"-"+edge);
      node.closest("label").hidden=!bounds||$(atr+"-wrap").hidden;
      node.disabled=locked||!bounds||$(atr+"-wrap").hidden;
    }
  }
  txt("stage-input-hint",on?"分仓使用策略合约与主周期。ATR 按主周期最近 14 根计算。":"主周期用于组合条件，单周期评分会同步更新。");
  if(formula)$("factor-history").hidden=$("factor-replay-note").hidden=on;
  if(dual){
    $("stage-short-pct").value=Number.isFinite(share)?100-share:"";
    const cap=$("stage-cap").valueAsNumber;
    const split=share>=1&&share<=99&&cap>0?"多仓 "+quantity(cap*share/100)+" USDT，空仓 "+quantity(cap*(100-share)/100)+" USDT。":"请核对名义上限与多仓比例。";
    txt("stage-budget-note",split+"任务额度较低时按相同比例缩减。两侧分别管理开仓、追加和退出。交易所执行要求账户已开启双向持仓，启动时多空两侧均为空仓。");
  }
  const contract=$("paper-symbol").value;
  if(!portable){
    $("stage-reference").value="BTC_USDT";
    txt("stage-input-hint","历史校准使用 ETH 15 分钟盘中行情与 BTC 参照。执行方式在第 4 步选择。");
  }
  const n=ruleModel().minutes;
  txt("module-replay-title","分仓回测 · "+contract+" · "+n+" 分钟");
  txt("module-replay-note",portable?"回测与运行共用分仓、保护和成本规则。可在回测页查看首仓、追加、退出及每次交易的信号依据。":"历史校准缺少原模型，仅供查阅和导出。");
  $("module-field-budget").max=portable?"":"3";
  if(portable)$("module-field-budget").removeAttribute("max");
  $("module-field-filter").closest("label").firstChild.textContent="方向修正方式";
  $("module-field-entry").querySelector('[value="direct"]').textContent=portable?"信号触发后直接确认":"旧版校准信号";

}
function freshScore(id,name){
  const row=cloneRules(state.comboEditor.score);
  return {...row,id,name};
}
function moduleData(raw){
  return Object.fromEntries(Object.entries(state.comboEditor.modules).map(([section,keys])=>
    [section,Object.fromEntries(keys.map(key=>[key,raw[key]]))]));
}
function legacyScore(old){
  if(!old?.a1_full||!state.comboEditor?.score)return old;
  const c=old.a1_full,row=freshScore(old.id,old.name),pos=row.custom_position;
  if(old.performance_risk)row.performance_risk={...old.performance_risk};
  row.execution_modules=moduleData(c);
  if(c.margin)row.execution_modules.margin={...c.margin};
  if(c.sizing)row.execution_modules.sizing={...c.sizing};
  pos.leverage=c.leverage;pos.fixed_notional_usdt=c.cap;
  if(c.stop_pct)pos.fixed_stop_pct=c.stop_pct;
  if(c.take_pct)pos.fixed_take_pct=c.take_pct;
  if(c.trigger==="ut")row.score_directions={trend_up:"both",trend_down:"both",range:"both"};
  for(const lib of [row.indicator_library,row.decision_rules.indicator_library]){
    const formulas={ut_trail:"UTTRAIL("+c.ut_key+", "+c.ut_period+")",ut_signal:"UTCROSS(ut_trail, "+(c.body==="yes"?1:0)+")",hull_ma:"HULL("+c.hull+")"};
    for(const d of lib)if(formulas[d.id])d.expression=formulas[d.id];
  }
  return row;
}
$("signal-method").onchange=()=>{
  if(!state.isNew||state.profileBusy||state.readOnly)return;
  const id=$("p-id").value.trim(),name=$("p-name").value.trim(),rules=$("signal-method").value==="rules";
  if(!window.confirm("切换信号方式会重置条件和仓位，保留名称、ID、合约、主周期、采样时点和事件因子。继续？")){
    $("signal-method").value=state.draft.rules?"rules":"score";return;
  }
  const symbol=$("paper-symbol").value,period=ruleModel().minutes,timing=ruleTiming();
  const next=rules?{id,name,rules:newRules()}:freshScore(id,name);
  applyProfileSettings(next);
  const model=next.rules||next.decision_rules;
  model.minutes=period;
  if(ruleModel().events)model.events=cloneRules(ruleModel().events);
  if(rules)Object.assign(model,{contract:symbol,timing});
  else{
    if(timing==="close")delete next.score_timing;
    for(const score of [next.direction_score,next.regime_score])for(const f of score.factors)f.sample_minutes=[period];
  }
  state.paperTargetEdited=true;
  editProfile(next,true);
  configureContract(symbol);
  setStrategyStep(3);formControls();
};
const executionSections=[
  ["permission","全局交易权限",["direction"],
    "全局方向和场景方向必须同时允许。首仓、追加仓均按最新市场状态复核，平仓不受限制。"],
  ["market","信号方向修正",["filter","flip","percentile","basis_flip","relative_vol"],
    "方向分根据价格趋势计算。基差模式使用两个合约与各自现货的同步小时收盘价，取最近 96 小时分位。"],
  ["entry","入场与预警确认",["entry","confirm"],
    "联动回踩比较近 4 小时相对涨跌。需要等待时，回踩 0.25 ATR 后再检查预警，宽幅或假突破按偏移方向确认。"],
  ["size","首仓与追加",["weighting","pilot","addition","pullback","deep_pullback","budget"],
    "两档回踩均相对首仓成交均价。第二档留空时只追加一次。每次须等上笔全部成交满 60 秒，追加共用风险预算。"],
  ["stop","恢复风险保护",["recovery","failure","rescue","reduce1","reduce2","reduce3"],
    "恢复风险分由逆向价格变化和反向趋势按 70% 与 30% 合成。连续两个周期达到阈值后降低净收益目标。"],
  ["take","动态止盈与尾仓",["harvest","same_bps","reverse_bps","weak","trail","tail"],
    "弱势反弹后先锁定 25%。达到目标且净收益高于跟踪距离时，累计减仓至 75%，保留余仓跟踪。"]
];
function buildModules(p){
  const spec=state.comboEditor,enabled=!!p?.execution_modules;
  $("formula-scene-wrap").hidden=!p?.rules||!spec?.score;
  $("signal-method").value=p?.rules?"rules":"score";
  $("module-replay").hidden=true;
  $("signal-kind").hidden=!spec?.score||!state.isNew;

  if(!spec?.score)return;
  const fields=Object.fromEntries(spec.fields.map(f=>[f.key,f])),values=executionPlan(p);
  fields.deep_pullback={label:"第二次回踩 · %",limits:[.000001,1,.000001],initial:null};
  $("stage-margin-pct").value=values?.margin?.pct??1;
  $("stage-capital").value=values?.margin?.initial_usdt??2000;
  const ctx=p?.execution_modules?.context;
  if(p?.rules){
    const {metric,...permissions}=ctx?.scene||{};
    buildSceneForms({score_directions:metric?permissions:{trend_up:"long",trend_down:"short",range:"off"}});
    syncFormulaScenes(p.rules,metric||"");
  }
  const bounds=ctx?.atr_exits;
  $("stage-exit-method").value=bounds?"bands":"risk";
  for(const [key,pair] of [["stop",bounds?.stop||[1.2,3.98]],["take",bounds?.take||[0.32,1.8]]]){
    for(const [i,edge] of ["min","max"].entries()){
      const field=$("stage-"+key+"-"+edge);
      field.defaultValue=field.value=String(pair[i]);
    }
  }
  $("stage-cap").value=values?.cap??fields.cap.initial;
  $("stage-hedge").value=ctx?.long_pct||!enabled&&p?.rules?.hedge?"dual":"single";
  $("stage-long-pct").value=ctx?.long_pct??50;
  $("stage-leverage").value=p?.rules?.leverage??p?.custom_position?.leverage??1;
  $("stage-breakeven").value=ctx?.breakeven_pct??"";
  $("stage-trailing").value=ctx?.trailing_pct??"";
  $("stage-opposite").value=ctx?.opposite??(ctx?"exit":"ignore");
  for(const key of ["stop","take"]){
    $("formula-"+key).value=ctx?.[key+"_pct"]??"";
    $("stage-"+key+"-mode").value=ctx?.[key+"_mode"]??(enabled?"limit":"fixed");
  }
  for(const [id,amount,fallback] of [["stage-atr",ctx?.atr_multiple??p?.custom_position?.atr_multiple,2],
    ["stage-reward",bounds?.take_multiple??ctx?.reward_risk??p?.custom_position?.kelly?.reward_risk,1.5]]){
    const input=$(id);
    input.value=input.defaultValue=String(amount>0&&amount<100?amount:fallback);
  }
  $("stage-symbols").replaceChildren(...Array.from(state.symbols,x=>new Option(x,x)));
  $("stage-reference").value=ctx?.reference??(p?.rules?.contract==="BTC_USDT"?"ETH_USDT":"BTC_USDT");
  if(ctx)$("stage-reference").dataset.edited="true";else delete $("stage-reference").dataset.edited;
  for(const [id,title,keys,help] of executionSections){
    const host=$("module-"+id);host.replaceChildren();host.hidden=!enabled;
    const box=el("fieldset",undefined,"combo-regimes"),grid=el("div",undefined,"field-grid");
    box.append(el("legend",title),el("p",help,"form-note"),grid);host.append(box);
    for(const key of keys){
      const f=fields[key],number=Array.isArray(f.limits),value=values?.[key]??(key==="direction"?p?.trade_direction:null)??f.initial;
      const caption=portableStage()?({recovery:"恢复风险保护",failure:"恢复风险分阈值"}[key]||f.label):f.label;
      const label=el("label",caption),node=el(number?"input":"select"),scale=key.endsWith("pullback")?100:1;
      node.id="module-field-"+key;node.dataset.moduleKey=key;node.required=key!=="deep_pullback";node.disabled=!enabled;
      if(number){
        node.type="number";node.inputMode="decimal";
        [node.min,node.max,node.step]=f.limits.map(v=>Number((v*scale).toFixed(7)));
        node.value=node.defaultValue=value==null?"":String(Number((value*scale).toFixed(7)));
        if(key==="deep_pullback")node.placeholder="留空关闭";
      }else{
        for(const [val,text] of Object.entries(f.limits)){
          const label=key==="filter"&&val==="basis"?"方向评分 + 双合约基差":key==="entry"&&val==="adaptive"?"趋势与参照合约联动回踩":text;
          node.append(new Option(label,val));
        }
        node.value=value;
      }
      label.append(node);grid.append(label);
    }
  }
}
function stageDistance(key,id){
  const field=$(id),amount=$(factorEdit?"formula-"+key:key==="take"?"position-fixed-take":"fixed-stop-percent");
  const inactive=amount.value!==""&&$("stage-"+key+"-mode").value==="fixed";
  return inactive&&!(field.valueAsNumber>0&&field.valueAsNumber<100)?Number(field.defaultValue):field.valueAsNumber;
}
function readModules(){
  const raw={};
  for(const input of all("[data-module-key]")){
    const key=input.dataset.moduleKey;
    raw[key]=input.type==="number"?(key.endsWith("pullback")?Number((input.valueAsNumber/100).toFixed(8)):input.valueAsNumber):
      key==="confirm"?Number(input.value):input.value;
  }
  const inactive=inactiveSettings(raw);
  for(const field of all("input[data-module-key]")){
    const key=field.dataset.moduleKey;
    if(inactive[key]&&(!field.value||!field.validity.valid)){
      raw[key]=key.endsWith("pullback")?Number((Number(field.defaultValue)/100).toFixed(8)):Number(field.defaultValue);
    }
  }
  const mods=moduleData(raw);
  if(portableStage()&&raw.addition!=="pilot"&&$("module-field-deep_pullback")?.value)
    mods.allocation.deep_pullback=raw.deep_pullback;
  if(marginPlan()){
    mods.margin={pct:$("stage-margin-pct").valueAsNumber,initial_usdt:$("stage-capital").valueAsNumber};
    if(activeSizing().shared)mods.sizing=readSharedSizing();
  }
  if(portableStage())mods.context={contract:$("paper-symbol").value,reference:$("stage-reference").value.trim().toUpperCase(),
    cap:$("stage-cap").valueAsNumber,
    atr_multiple:stageDistance("stop","stage-atr")};
  if(mods.context){
    const ctx=mods.context;
    const target=stageDistance("take","stage-reward");
    if($("stage-exit-method").value==="bands"){
      const range=key=>["min","max"].map(edge=>{
        const field=$("stage-"+key+"-"+edge);
        return field.disabled&&!field.validity.valid?Number(field.defaultValue):field.valueAsNumber;
      });
      ctx.atr_exits={stop:range("stop"),take:range("take"),take_multiple:target};
    }else ctx.reward_risk=target;
    if(factorEdit&&$("formula-scene").value)ctx.scene={metric:$("formula-scene").value,...readScoreDirections()};
    if($("stage-hedge").value==="dual")ctx.long_pct=$("stage-long-pct").valueAsNumber;
    if($("stage-opposite").value==="ignore")ctx.opposite="ignore";
    for(const key of ["breakeven","trailing"])if($("stage-"+key).value)ctx[key+"_pct"]=$("stage-"+key).valueAsNumber;
    for(const key of ["stop","take"]){
      const node=$(factorEdit?"formula-"+key:key==="take"?"position-fixed-take":"fixed-stop-percent");
      if(!node.value)continue;
      if(factorEdit)ctx[key+"_pct"]=node.valueAsNumber;
      if($("stage-"+key+"-mode").value==="fixed")ctx[key+"_mode"]="fixed";
    }
  }
  return mods;
}
function moduleIssue(row){
  if(!row?.execution_modules)return null;
  const c=executionPlan(row);
  const ctx=row.execution_modules.context;
  if(!ctx)return {id:"execution-family",message:"历史校准缺少原模型，请改用通用分仓。"};
  if(ctx.atr_exits){
    for(const [key,label] of [["stop","止损"],["take","止盈"]]){
      const [lo,hi]=ctx.atr_exits[key];
      if(!(lo>0&&lo<=hi&&hi<100))return {id:"stage-"+key+"-min",message:label+"上下限必须大于 0、小于 100%，下限不能高于上限。"};
    }
  }
  const advanced=!!ctx.atr_exits||c.filter!=="raw"||c.entry!=="direct"||c.confirm>0||c.weighting!=="fixed"||
    ["harvest","recovery","rescue","weak","tail"].some(k=>c[k]==="on");
  if(advanced&&ctx.long_pct)return {id:"stage-hedge",message:"联动入场与分级保护需使用单向持仓。"};
  if(advanced&&row.rules?.execution)return {id:"execution-family",message:"联动分仓不能叠加逐笔执行或额外确认规则。"};
  if(row.rules){
    if(Math.max(row.rules.warmup,row.rules.clean_warmup)>1900)
      return {id:"execution-family",message:"通用分仓的预热上限为 1900 根，请在第 1 步调整信号与过滤预热。"};
    if(["exit_long","exit_short"].some(side=>groupLeaves(row.rules.groups[side]).some(r=>/\bequity\b/i.test(r.formula))))
      return {id:"execution-family",message:"通用分仓的平仓信号不能引用账户权益 equity，请在第 4 步修改平仓公式。"};
  }
  if(ctx.scene&&!row.rules?.indicator_library.some(x=>x.id===ctx.scene.metric))
    return {id:"formula-scene",message:"市场方向因子已移除，请重新选择。"};
  if(!Number.isFinite(c.cap)||c.cap<=0)return {id:"stage-cap",message:"请填写大于 0 的名义仓位上限。"};
  if(!c.contract||c.contract!==$("paper-symbol").value)return {id:"paper-symbol",message:"请选择策略运行合约。"};
  if((c.entry!=="direct"||c.filter==="basis"||c.weighting==="model")&&(!/^[A-Z0-9]+_USDT$/.test(ctx.reference)||ctx.contract===ctx.reference))
    return {id:"stage-reference",message:"请填写有效的联动参照合约，联动时需与交易合约不同。"};
  if("long_pct" in ctx&&(!Number.isInteger(ctx.long_pct)||ctx.long_pct<1||ctx.long_pct>99))
    return {id:"stage-long-pct",message:"双向持仓的多仓比例须为 1 到 99 的整数。"};
  if("long_pct" in ctx&&c.direction!=="both")return {id:"module-field-direction",message:"双向分仓需要在第 2 步将交易方向设为双向。"};
  if(!Number.isInteger(c.leverage)||c.leverage<1||c.leverage>200)return {id:row.rules?"stage-leverage":"position-leverage",message:"杠杆须为 1 至 200 的整数，仍受交易所及系统风控限制。"};
  if(c.margin){
    if(!(c.margin.pct>=.01&&c.margin.pct<=100))return {id:"stage-margin-pct",message:"可用保证金比例须为 0.01% 至 100%。"};
    if(!(c.margin.initial_usdt>=.01&&c.margin.initial_usdt<=1e12))return {id:"stage-capital",message:"请核对策略启动资金。"};
  }
  if(c.addition!=="pilot"&&c.pilot>=100)return {id:"module-field-pilot",message:"启用追加时，首仓比例应低于 100%。"};
  if(c.deep_pullback!=null&&!(c.deep_pullback>c.pullback&&c.deep_pullback<=1))
    return {id:"module-field-deep_pullback",message:"第二次回踩须大于第一次，或留空关闭。"};
  if(c.rescue==="on"&&!(c.reduce1<c.reduce2&&c.reduce2<c.reduce3))return {id:"module-field-reduce1",message:"减仓比例须依次递增。"};
  return null;
}
function inactiveSettings(c){
  return {flip:c.filter==="raw",percentile:c.filter!=="basis",basis_flip:c.filter!=="basis",
    relative_vol:c.entry==="direct"&&c.weighting==="fixed",budget:c.addition==="pilot",pullback:c.addition==="pilot",deep_pullback:c.addition==="pilot"||!portableStage(),
    harvest:!c.confirm,same_bps:!c.confirm||c.harvest==="off",reverse_bps:!c.confirm||c.harvest==="off",
    failure:c.recovery==="off",trail:c.weak==="off"&&c.tail==="off",reduce1:c.rescue==="off",reduce2:c.rescue==="off",reduce3:c.rescue==="off"};
}
function renderModules(locked){
  const enabled=modulesOn();updateStageScope(locked);
  $("position-sizing-settings").hidden=enabled||!!factorEdit||!state.draft||keepLegacyPosition();
  const hint=$("fixed-stop-percent").closest("label").querySelector(".field-hint");
  if(hint)hint.textContent=enabled?"分仓按信号参考价收紧保护，留空沿用 ATR 保护。":"按开仓成交均价设置逆向止损比例。";
  if(!enabled)txt("draft-fixed-take-hint","按成交均价设置固定止盈比例，留空使用"+(isBandProfile(state.draft)?"保证金收益率":"初始风险倍数")+"止盈。");
  $("module-replay").hidden=!enabled;
  $("signal-method").disabled=locked;
  const available=moduleEditorAvailable();
  for(const [id] of executionSections)$("module-"+id).hidden=!available||!enabled&&(id!=="permission"||!!factorEdit);
  if(!available)return;
  const c=executionPlan({custom_position:factorEdit?null:readPosition(),rules:factorEdit,execution_modules:readModules()});
  const off=inactiveSettings(c);
  for(const node of all("[data-module-key]")){
    // A separate execution plan already controls this profile's entries.
    const restricted=!!factorEdit?.execution||$("stage-hedge").value==="dual";
    if(node.options){
      const basic={filter:"raw",entry:"direct",confirm:"0",weighting:"fixed",harvest:"off",recovery:"off",rescue:"off",weak:"off",tail:"off"}[node.dataset.moduleKey];
      for(const option of node.options)option.disabled=!!basic&&restricted&&portableStage()&&option.value!==basic;
    }
    const muted=!!off[node.dataset.moduleKey];
    node.disabled=locked||muted||!enabled&&(node.dataset.moduleKey!=="direction"||!!factorEdit);
    node.closest("label").hidden=muted;
    node.title=muted?"已保留，当前条件下不参与计算":"";
  }
  if(!enabled)return;
  for(const id of ["demo-slider","kelly-fraction","kelly-win-rate","demo-multiple","kelly-reward-risk","demo-roe"]){
    $(id).closest("label").hidden=true;$(id).disabled=true;
  }
  $("draft-atr-preview").hidden=$("draft-sizing-panel").hidden=true;
  $("position-fixed-take").closest("label").hidden=false;
  if(!portableStage())$("activate-profile").hidden=$("activate-profile").disabled=$("launch-mode").disabled=true;
  txt("position-leverage-hint","杠杆和仓位上限随回测版本固定。");
  if(hint)hint.textContent=c.atr_exits?"按首仓成交均价和信号 ATR 计算，追加后保留初始保护价。":"首仓信号价为保护基准。留空采用策略止损。";
  txt("draft-fixed-take-hint","按固定比例时目标随建仓均价更新。留空采用策略目标。");
  for(const id of ["draft-fixed-take-actual","draft-fixed-stop-actual","draft-take-actual","draft-stop-actual"])if($(id))txt(id,"");
  if(!portableStage())txt("launch-mode-note","历史分仓配置仅供对照和导出。");
  const issue=moduleIssue(readDraft());
  if(issue){
    $("activate-profile").disabled=$("save-profile").disabled=true;
    txt("profile-message",issue.message);
    $("profile-message").dataset.moduleIssue=issue.message;
  }else if($("profile-message").dataset.moduleIssue===$("profile-message").textContent){
    txt("profile-message","");
    delete $("profile-message").dataset.moduleIssue;
  }
}
function setModuleMode(){
  const enabled=modulesOn();
  if(enabled&&!$("stage-reference").dataset.edited)$("stage-reference").value=stageReference();
  if(!enabled){
    if($("profile-message").dataset.moduleIssue===$("profile-message").textContent)txt("profile-message","");
  }
  state.dirty=true;
  if(factorEdit&&enabled!==$("factor-history").hidden)renderRules();
  formControls();renderLibraryAccount();
}
