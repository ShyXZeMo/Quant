"use strict";

function positionWorkspaceModel(profile){
  const formula=!!profile.rules, staged=!!(profile.a1_full||profile.execution_modules);
  const editable=!profile.demo_atr&&profile.id!=="baseline";
  const margin=profile.demo_atr?"模拟模板":$("contract-margin-mode").selectedOptions[0]?.textContent;
  const heading=profile.demo_atr?"固定模拟模板":staged?(profile.execution_modules?.context?"通用分仓":"历史校准 · 归档"):formula?"公式因子":"自定义仓位";
  return {heading,margin,editable,formula,staged};
}
function renderPositionWorkspace(profile=state.draft){
  const panel=$("position-workspace");
  if(!panel)return;
  panel.hidden=!profile;
  if(!profile)return;
  const plan=typeof executionPlan==="function"?executionPlan(profile):null;
  const model=positionWorkspaceModel(profile);
  const activeStage=model.staged,proportional=!!plan?.margin;
  const sizing=state.sizing?activeSizing():null;
  txt("position-workspace-mode",(profile.projection?"精细分仓":sizing?PositionSizing.routeTitle(state.sizing):model.heading)+" · "+model.margin);
  const fields=[];
  if(profile.projection)fields.push(["仓位算法",null,"",profile.projection.allocation.principal?"按本金等比例开仓":"分批风险预算"],
    ["分仓设置",null,"",QuantPrincipal.label(profile.projection)]);
  else if(!activeStage&&model.formula)fields.push(["仓位算法","sizing-method","",sizing?.method.title||"比例公式"]);
  else if(!activeStage||proportional||profile.a1_full)
    fields.push(["开仓预算",activeStage?"stage-margin-pct":"demo-slider"," %","沿用模板"]);
  fields.push(["合约杠杆",model.formula?"stage-leverage":"position-leverage"," 倍",plan?.leverage?plan.leverage+" 倍":"沿用模板"]);
  if(activeStage){
    fields.push(["名义仓位上限","stage-cap"," USDT","待填写"]);
    if(sizing?.shared)fields.push(["仓位算法","sizing-method","",sizing.method.title]);
  }
  else if(!profile.projection&&(sizing?.key==="fixed"&&!sizing.shared||!sizing&&profile.custom_position?.fixed_notional_usdt))
    fields.push(["每笔名义金额","fixed-order-notional"," USDT","待填写"]);
  else if(sizing&&!model.formula)fields.push(["仓位算法","sizing-method","",sizing.method.title]);
  const grid=$("position-workspace-fields");
  grid.replaceChildren(...fields.map(([title,id,unit,fallback])=>{
    const field=id?$(id):null,key=el("strong",title),box=el("div");
    const value=model.editable&&field?.value!==""&&Number.isFinite(field?.valueAsNumber)?field.value+unit:fallback;
    box.append(key,el("p",value,"form-note"));
    if(model.editable&&field&&!field.disabled){
      const jump=el("button","↗","text-link");jump.type="button";
      jump.setAttribute("aria-label","定位"+title);
      jump.onclick=()=>{revealWorkField(field);if(!field.closest("[hidden]"))field.focus();};
      box.append(jump);
    }
    return box;
  }));
}
function renderStrategySummary(){
  if(QuantCalibration.is(state.draft))return QuantCalibration.sync();
  if(state.draft?.rules)return renderFactorSummary();
  const selected=!!state.draft,demo=editingDemo(),draft=selected?expandSharedMetrics(readDraft()):null,quote=signalQuoteUsed(draft);
  renderPositionWorkspace(draft);
  const label=id=>$(id).selectedOptions[0]?.textContent||"—";
  const name=$("p-name").value.trim()||"未命名策略";
  const event=$("p-event_policy").value;

  const locked=!selected||demo||state.readOnly||!!state.profileBusy||state.draft.id==="baseline"&&!state.isNew;
  const aliases=new Set(locked?[]:duplicateFilterPairs(draft).map(pair=>pair.remove));
  const summaryDraft=aliases.size?{...draft,entry_factors:draft.entry_factors.filter((_,i)=>!aliases.has(i))}:draft;
  const factors=demo?[]:(summaryDraft?.entry_factors||[]).filter(f=>!isFilteringScene(f));

  const count=key=>factors.filter(r=>(r.layer||"alpha")===key&&r.mode!=="off").length;
  const stageNote=(text,layer)=>count(layer)?text+" · "+count(layer)+" 项条件":text;
  const legacyEma={...emaDefaults,...draft?.regime_config};
  const stageNotes=selected?[$("paper-symbol").value||"待选合约",stageNote(draft.regime_score?"市场状态评分":bollTime(legacyEma.timeframe_minutes)+" EMA","regime"),
    stageNote(draft.decision_rules?"组合条件":entryScoreActive(draft)?"自定义量化多因子":"历史入场规则","alpha"),
    stageNote(activeSizing().method.title,"execution"),envLabel(draft.execution_modules?rt.mode:demo?"testnet":rt.mode)]:strategySteps.map(()=>"等待读取");
  txt("strategy-input-note",draft?.execution_modules?"分仓使用 "+executionPlan(draft).contract+" "+executionPlan(draft).minutes+" 分钟行情。":draft?.score_timing==="intrabar"?"盘中评分使用最新成交价和当前周期 K 线。独立收盘条件按自身周期判断。":selected?(quote?"已启用的盘口布林输出按最新盘口中间价判断，轨道取已收盘 K 线。独立收盘规则仍按自身收盘时点判断。":"信号使用所选合约的已收盘 K 线。")+" BTC 参照与标的行情按各自时间取值，行情预览使用当前平台的主网公开数据。":"请选择策略后查看行情来源。");
  const target=$("paper-symbol").value.trim().toUpperCase();
  const notes=selected&&!demo?strategyOverlapNotes(summaryDraft,target,state.marketFilterDefaults):[];
  if(selected&&!demo&&!entryScoreActive(draft)&&typeof consolidationHints==="function")notes.push(...consolidationHints(summaryDraft,target,state.marketFilterDefaults));
  renderStrategyOverlaps([...new Set(notes)]);
  renderDuplicateFilterActions(draft,locked);
  updateStrategyOverlapLink();
  updateDraftAtrPreview();
  const problems=new Set();
  if(selected){
    const issue=profileIssue(draft);
    if(issue)problems.add($(issue.id).closest(".strategy-step")?.id);
    for(const node of $("profile-form").elements)if(node.willValidate&&!node.validity.valid)problems.add(node.closest(".strategy-step")?.id);
  }
  renderStrategyProgress(name,stageNotes,problems);
  const review=$("strategy-review");review.replaceChildren();
  if(!selected)return;
  const definitions=entryScoreActive(draft)?[]:projectedBands(draft).factors;
  const eventFilter=event==="off"?"事件过滤关闭":label("p-event_policy")+"（"+all("[data-news-source]:checked").map(n=>n.parentElement.textContent.trim()).join("、")+"）";
  const filters=readMarketFilters(),defaults=state.marketFilterDefaults;
  const layerText=layer=>factors.filter(r=>(r.layer||"alpha")===layer).map(rule=>entryFactorText(rule,false));
  const layout=entryScoreActive(draft)?{directions:draftScoreDirections(draft)}:signalEditorProjection(draft).layout;
  const environment=[draft.regime_score?regimeScoreSummary(draft.regime_score,draft.direction_score):bollTime(legacyEma.timeframe_minutes)+" EMA "+legacyEma.fast_ema+"/"+legacyEma.slow_ema+" · 斜率回看 "+legacyEma.slope_lookback+" 根",eventFilter,...layerText("regime")];
  const candidate=entryScoreActive(draft)?[directionScoreSummary(draft.direction_score,draft.score_timing)]:[...definitions.map(bandDefinitionSummary),...signalSummaryRows(layout,definitions)];
  environment.push(sceneDirectionSummary(layout));
  if(draft.trade_direction)environment.push(draft.trade_direction==="long"?"全局只做多":"全局只做空");
  candidate.push(...layerText("alpha"));
  if(decisionEdit){
    if(ruleScope!==ruleFeedKey())scheduleRuleFeed();
    renderRuleFacts();
  }
  if(draft.decision_rules){
    const groups=draft.decision_rules.groups;
    environment.push("条件周期 "+draft.decision_rules.minutes+" 分钟","过滤 "+groupSummary(groups.market));
    for(const k of ["long","short"])candidate.push(groupNames[k]+" "+groupSummary(groups[k]));
  }
  const position=positionFor(draft);
  const execution=[PositionSizing.routeTitle(state.sizing),...(position?.sizing?[]:[activeSizing().method.title]),position?positionDescription(position):"沿用历史仓位及退出",marketFilterSummary(filters,defaults,demo,["max_spread_bps","min_depth_usdt"]),...layerText("execution")];
  if(draft.decision_rules)for(const k of ["exit_long","exit_short"])execution.push(groupNames[k]+" "+groupSummary(draft.decision_rules.groups[k]));
  const items=[["数据输入",[$("paper-symbol").value,draft.score_timing==="intrabar"?"盘中成交价及当前各周期 K 线":quote?"收盘与盘口按引用分别评估":"已收盘 K 线",envLabel(draft.execution_modules?rt.mode:demo?"testnet":rt.mode)].join(" · ")],[factorLayers.regime,environment.join("。")],[factorLayers.alpha,candidate.join("。")],[factorLayers.execution,execution.join("。")]];
  if(draft.data_sources)items[0][1]+=" · "+QuantExecution.describe(draft,"账户",QuantExecution.usesInterest(draft));
  for(const [title,detail] of items){
    const item=el("div");item.append(el("dt",title),el("dd",detail));review.append(item);
  }
  const protection=el("div");
  protection.append(el("dt","暂停与预警"),el("dd",performanceSummary(draft)));review.append(protection);
  if(draft.execution_modules)appendExecutionReview(review);
}
function appendExecutionReview(review){
    const modules=readModules(),ctx=modules.context;
    if(modules.margin){
      const item=el("div");
      item.append(el("dt","整笔保证金预算"),el("dd",modules.margin.pct+"% 可用保证金 · 策略启动资金 "+modules.margin.initial_usdt+" USDT"));
      review.append(item);
    }
    const events=ruleModel()?.events;
    if(events){
      const row=el("div");
      row.append(el("dt","事件输入"),el("dd",[...new Set(events.rules.map(r=>r.source))].join(" / ")+" · "+events.rules.length+" 条 · 风险 ≥ "+events.halt+" 暂停首仓及追加"+(events.archive?" · 仅回测":"")));
      review.append(row);
    }
    if(ctx){
      const lines=[ctx.contract,"参照 "+ctx.reference];
      const bands=ctx.atr_exits;
      if(!ctx.stop_mode)lines.push("止损 "+ctx.atr_multiple+" × ATR"+(bands?"（"+bands.stop.join("%～")+"%）":""));
      if(!ctx.take_mode)lines.push(bands?"止盈 "+bands.take_multiple+" × ATR（"+bands.take.join("%～")+"%）":"目标 "+ctx.reward_risk+" 倍风险");
      if(ctx.breakeven_pct)lines.push("净浮盈 "+ctx.breakeven_pct+"% 激活保本");
      if(ctx.trailing_pct)lines.push("移动止盈回撤 "+ctx.trailing_pct+" 个百分点");
      if(ctx.hedge)lines.push("双向共享预算");
      else if(!ctx.long_pct)lines.push(ctx.opposite==="ignore"?"忽略反向信号":"反向信号平仓");
      const item=el("div");item.append(el("dt","通用指标"),el("dd",lines.join(" · ")));
      review.append(item);
    }
    if(!ctx){
      const item=el("div");item.append(el("dt","历史校准"),el("dd","ETH 15 分钟 · BTC 参照 · 历史参数 202612"));
      review.append(item);
    }
    const inactive=inactiveSettings(Object.assign({},...Object.values(modules)));
    for(const [id,title,keys] of executionSections){
      const item=el("div"),lines=keys.filter(key=>!inactive[key]).map(key=>{
        const field=$("module-field-"+key),label=field.parentElement.firstChild.textContent;
        return label+" "+(field.selectedOptions?.[0]?.textContent||field.value);
      });
      item.append(el("dt",title),el("dd",lines.join(" · ")));review.append(item);
    }
}
function sameProfileVersion(saved,active){
  if(JSON.stringify(saved?.performance_risk)!==JSON.stringify(active?.performance_risk))return false;
  if(saved?.execution_modules||active?.execution_modules){
    const stable=value=>JSON.stringify(value,(_,v)=>v&&typeof v==="object"&&!Array.isArray(v)?Object.fromEntries(Object.entries(v).sort(([a],[b])=>a.localeCompare(b))):v);
    return stable(saved)===stable(active);
  }
  if(saved?.a1_full||active?.a1_full)return JSON.stringify(saved)===JSON.stringify(active);
  if(saved?.rules||active?.rules)return JSON.stringify(saved)===JSON.stringify(active);
  if(JSON.stringify(saved?.decision_rules)!==JSON.stringify(active?.decision_rules))return false;
  saved=expandSharedMetrics(saved);active=expandSharedMetrics(active);
  return !!saved&&!!active&&!!saved.score_only===!!active.score_only&&saved.score_timing===active.score_timing&&
    (saved.trade_direction||"both")===(active.trade_direction||"both")&&
    (saved.decay_action||"pause")===(active.decay_action||"pause")&&
    (saved.entry_risk_mode||"legacy")===(active.entry_risk_mode||"legacy")&&
    sameRiskConfig(riskConfigFor(saved),riskConfigFor(active))&&
    sameMarketFilters(saved.market_filters,active.market_filters)&&
    sameBuiltinFactors(saved.builtin_factors,active.builtin_factors)&&sameEntryFactors(saved.entry_factors,active.entry_factors)&&
    sameCustomPosition(saved.custom_position,active.custom_position)&&sameBandSetup(saved,active)&&
    indicatorLibraryKey(saved.indicator_library)===indicatorLibraryKey(active.indicator_library)&&
    scoreVersionKey(saved.direction_score)===scoreVersionKey(active.direction_score)&&regimeScoreKey(saved.regime_score)===regimeScoreKey(active.regime_score)&&
    Object.keys(saved).every(key=>["custom_position","pause_on_daily_loss","entry_risk_mode","entry_risk_config","market_filters","entry_factors","builtin_factors","regime_plan","signal_plan","band_exits","boll_factors","direction_score","regime_score","score_directions","indicator_library"].includes(key)||JSON.stringify(saved[key])===JSON.stringify(active[key]));
}
function renderDeleteControl(){
  const id=state.draft?.id,tasks=state.taskList?.tasks||[],button=$("delete-profile");
  let reason="";
  if(id&&!state.isNew){
    if(state.readOnly)reason="当前只读，登录自己的工作台后可删除策略。";
    else if(id==="baseline")reason="内置基线保留在策略库中。";
    else if(tasks.some(r=>r.running&&r.profile_id===id))reason="交易任务正在使用此策略。";
    else if(tasks.some(r=>r.recovery?.profile_id===id))reason="此策略有待恢复的交易任务。";
    else if(state.profileConflict)reason="所选版本已变更，请重新选择策略再删除。";
  }
  button.hidden=!id||state.isNew;
  button.disabled=button.hidden||!state.csrf||!getLibraryProfile(id)||!!state.profileBusy||!!reason;
  txt("profile-delete-reason",reason);$("profile-delete-reason").hidden=!reason;
}
function formControls(){
  const backfill=!!state.draft&&!QuantCalibration.is(state.draft)&&!editingDemo()&&(state.draft.id!=="baseline"||state.isNew);
  strategyBackfill.sync(backfill,!!state.profileBusy||state.readOnly||!state.csrf);
  if(QuantCalibration.is(state.draft))return QuantCalibration.sync();
  renderSizingControls();
  refreshPerformance();
  syncSignalControls();
  if(state.draft?.rules){updateCatalogControls();factorControls();StrategyComponents.sync();return;}
  const base=state.draft?.id==="baseline"&&!state.isNew, selected=!!state.draft, busy=state.profileBusy;
  const demo=editingDemo(),locked=!selected||base||demo||!!busy||state.readOnly;
  strategyInterest.draw("strategy",selected&&!base&&!demo,undefined,QuantExecution.usesInterest(state.draft,decisionEdit||state.draft),locked,StrategyComponents.precise());
  const legacyStop=state.draft?.custom_position?.signal_stop_ticks;
  const needsPosition=selected&&!positionFor(state.draft),legacyPosition=keepLegacyPosition();
  const band=isBandProfile(state.draft),editable=selected&&!base&&!demo&&!band;
  updateCatalogControls();
  $("exit-distance-settings").hidden=$("position-sizing-settings").hidden=!selected||legacyPosition;
  $("score-entry-clock").disabled=locked;
  const fixedTake=$("position-fixed-take");
  showSizingField("fixed-stop-percent",editable,locked);
  $("demo-multiple").closest("label").hidden=$("fixed-stop-percent").value!=="";
  showSizingField("kelly-reward-risk",editable&&!fixedTake.value,locked);
  showSizingField("position-fixed-take",editable||band&&!demo,locked);
  fixedTake.setCustomValidity(fixedTake.value!==""&&!(fixedTake.valueAsNumber>0&&fixedTake.valueAsNumber<100)?"固定止盈须大于 0% 且小于 100%，或留空。":"");
  $("kelly-fraction").setCustomValidity($("kelly-fraction").valueAsNumber<=0?"采用比例须大于 0。":"");
  $("demo-slider").closest("label").hidden=modulesOn();
  $("draft-sizing-panel").hidden=!(editable||band&&activeSizing().shared);
  updateSceneForms(locked,demo);
  const scored=selected&&!demo&&!base&&!band,marketScored=scored;
  const evaluatedDraft=selected&&readDraft();
  const migrateTiming=selected&&state.draft.score_timing!=="intrabar"&&evaluatedDraft.score_timing==="intrabar";
  const stopChanged=legacyStop!=null&&evaluatedDraft.custom_position?.signal_stop_ticks==null;
  const migration=scored&&!state.isNew&&(stopChanged||migrateTiming||legacyScoreLinks(state.draft)&&!legacyScoreLinks(evaluatedDraft)||
    positionFor(state.draft)?.kelly?.mode!=="forecast"&&positionFor(evaluatedDraft)?.kelly?.mode==="forecast");
  const info=$("score-legacy-migration");info.hidden=!selected||state.isNew||!migration&&!demo&&!base;
  if(!info.hidden){
    if(demo||base)info.textContent="这是固定的历史版本。复制为自定义策略后，可用多因子配置市场状态与入场。";
    else {
      const notes=[];
      if(stopChanged){
        const p=evaluatedDraft.custom_position;
        const next=p.fixed_stop_pct!=null?"成交价逆向 "+p.fixed_stop_pct+"%":"5 分钟 ATR(14) × "+p.atr_multiple;
        notes.push("已保存版本按信号 K 线高低点外 "+legacyStop+" 跳止损。此草稿的止损改为"+next+"，保存后生效。");
      }
      if(migrateTiming)notes.push("保存后，所有市场因子、交易信号和开仓 ATR 都按盘中行情计算。综合分达标后执行本版的仓位与退出设置。");
      if(legacyScoreLinks(state.draft))notes.push("原版本的共用因子已按各自权重分别载入市场状态和交易信号。两页可独立修改。");
      if(!state.draft.regime_score)notes.push("草稿沿用原高周期 EMA 识别市场，可在市场状态页调整。");
      if(!state.draft.score_only)notes.push("保存的新版本仅使用自定义事件、市场因子和交易信号。历史候选过滤、观察条件与 ATR 上限将移除。");
      if(positionFor(state.draft)?.kelly?.mode!=="forecast")notes.push("新版本采用"+activeSizing().method.title+"，请在第 4 步核对预算和退出设置。");
      notes.push("当前任务使用其已绑定的版本。");info.textContent=notes.join(" ");
    }
  }
  $("scene-direction-rows").hidden=!selected;
  txt("scene-direction-note",band?"按原布林策略触发信号，组合条件可继续筛选。":"方向修正、等待回调或二次确认后，按开仓时的市场场景再检查一次。暂停开仓不阻止已有仓位退出。");
  updateDirectionScore(locked,scored,marketScored);
  $("execution-filters").disabled=locked;
  for(const {key,id,scale,unit} of executionFilterFields){
    const field=$(id),fallback=state.marketFilterDefaults?.[key],value=field.valueAsNumber;
    field.placeholder=numeric(fallback)?"继承 "+marketFilterDisplay(fallback,scale)+unit:"继承系统门槛";
    const hint=$(id+"-hint");
    hint.textContent=hint.dataset.description+(numeric(fallback)?" 当前系统值 "+marketFilterDisplay(fallback,scale)+unit+"。":"");
    field.setCustomValidity(key==="max_spread_bps"&&value>=10000?"点差上限须小于 10000 bp。":"");
  }
  $("draft-atr-preview").hidden=!selected;
  $("demo-roe").closest("label").hidden=editable||band&&!!fixedTake.value;
  $("position-leverage").closest("label").hidden=demo||base;
  const savedPosition=positionFor(state.draft);
  const positionUnits={slider_pct:"%",take_roe_pct:"%",atr_multiple:" × ATR",leverage:" 倍"};
  for(const [key,id] of Object.entries(positionFields)){
    $(id).disabled=locked||legacyPosition||$(id).closest("label").hidden||(demo&&key==="leverage");
    const hint=$(id+"-hint");
    const savedValue=savedPosition?.[key];
    hint.textContent=hint.dataset.description+(numeric(savedValue)&&$(id).valueAsNumber!==savedValue?
      (state.isNew?" 草稿起点 ":" 已保存值 ")+savedValue+positionUnits[key]+"。":"");
  }
  const quote=selected&&signalQuoteUsed(evaluatedDraft)&&!tradeTapeScore(evaluatedDraft);
  $("combo-bt-note").hidden=!quote;txt("combo-bt-note",quote?quoteBacktestNote:"");
  $("p-id").readOnly=!state.isNew;
  for(const key of profileFields)$("p-"+key).disabled=locked;
  $("market-model").hidden=!marketScored;$("entry-model").hidden=!scored;
  $("native-clock").hidden=!scored;
  const useEvents=$("p-event_policy").value!=="off";
  txt("news-policy-state",$("p-event_policy").selectedOptions[0]?.textContent||"关闭");
  txt("news-coverage",modulesOn()?"新闻过滤与事件因子可同时使用。任一输入缺失、过期或风险超限时暂停首仓和追加，保留已有仓位的退出保护。":useEvents&&selected&&tradeTapeScore(evaluatedDraft)?"当前逐笔回放不支持事件过滤，启用后不能执行该回放。":"事件按首次可见时间判断。历史快照不足时，纯行情回放不能验证新闻过滤效果。");
  $("p-event_max_age_min").closest("label").hidden=!useEvents;
  $("p-event_max_age_min").disabled=locked||!useEvents;
  $("event-sources").hidden=false;$("event-sources").disabled=locked;
  all("[data-news-source]").forEach(input=>input.disabled=locked);
  $("save-profile").disabled=state.readOnly||!selected||base||!!busy||(!demo&&!state.positionPreset)||demo||(!state.dirty&&!migration)||!!state.profileConflict;
  strategyLaunchControls(demo,legacyPosition||(!demo&&!state.positionPreset));
  renderDraftOpeningBudget();
  $("copy-profile").disabled=state.readOnly||!selected||!!busy||!state.positionPreset;$("new-profile").disabled=state.readOnly||!!busy;
  renderDeleteControl();
  window.refreshStrategyExchange?.();
  txt("save-profile",stopChanged?"保存止损变更":migration?"保存为多因子版本":needsPosition&&!legacyPosition?"保存自定义仓位及止盈":"保存到策略库");
  let editStatus=!selected?"等待读取":base?"基线只读":state.isNew?"新草稿 · 未保存":state.dirty?"有未保存修改":stopChanged?"止损变更 · 待保存":migration?"多因子草稿 · 待保存":needsPosition?"待设置仓位及止盈":"已保存";
  txt("edit-state",editStatus);
  $("strategy-backtest").disabled=state.readOnly||!selected||!!busy||quote||!!(useEvents&&selected&&tradeTapeScore(evaluatedDraft));
  txt("strategy-backtest",demo?"查看 ETH 30 天参数回测 ↗":state.isNew||state.dirty?"用当前草稿回测 ↗":"回测已保存版本 ↗");
  $("paper-binding").hidden=rt.mode!=="paper";
  renderStrategySummary();
  renderModules(locked);
  dateReplayControl(locked);
  if(modulesOn()){
    txt("strategy-backtest","回测当前参数");
    $("strategy-backtest").disabled=locked||!!moduleIssue(evaluatedDraft)||!portableStage()&&!state.comboEditor.installed;
    const plan=executionPlan(evaluatedDraft);
    strategySteps[3].querySelector(".workflow-state").textContent=plan.margin&&!plan.sizing?"保证金 "+plan.margin.pct+"%":activeSizing().method.title;
    strategySteps[4].querySelector(".workflow-state").textContent="回测 / 运行";
  }
  StrategyComponents.sync();
  window.refreshIntrabarScore?.();
}
function configureContract(symbol){
  const input=$("paper-symbol"),catalog=[...state.symbols];
  if(!state.symbols.has(symbol))catalog.unshift(symbol);
  if(input.options.length!==catalog.length||!Array.from(input.options).every((o,i)=>o.value===catalog[i]))
    input.replaceChildren(...catalog.map(s=>new Option(s,s)));
  input.value=symbol;
}
function explainLaunchMode(){
  const p=state.draft;
  if(!p||p.a1_full||p.execution_modules&&!p.execution_modules.context||ruleModel()?.events?.archive){
    txt("launch-mode-note","历史配置仅供查阅。");return;
  }
  const mode=$("launch-mode").value;
  const live=StrategyComponents.realtime();
  const configured=!!strategyInterest.value().data_sources;
  if(live){
    const m=live.context;
    const venue=configured?"按策略取行情，成交跟随账户":"跟随执行账户";
    txt("launch-mode-note",live.reason||[venue,m.contract,ruleModel()?.hedge?"双向共享预算":"单向持仓","默认 "+m.interval+" 秒采样",mode==="paper"?"撮合方式可选":"交易所成交回执"].join(" · "));
    return;
  }
  const tip=mode==="paper"?"":QuantLaunch.strategyHint({rules:ruleModel(),
    execution_modules:modulesOn()?{context:{hedge:$("stage-hedge").value==="dual"}}:null});
  const note=mode==="paper"?"可同时选择多个平台和账户。确认前不会启动任务。":
    (configured?"按策略取行情，成交与风控跟随账户。":"按账户平台跟随公开行情。")+(mode==="live"?"实盘默认关闭，由账户所有者确认本次任务。":"");
  txt("launch-mode-note",[tip,note].filter(Boolean).join(" "));
}
$("launch-mode").addEventListener("change",explainLaunchMode);
function strategyLaunchControls(demo,disabled){
  const profile=state.draft, locked=!!state.profileBusy||!profile||state.readOnly;
  for(const field of all("[data-factor-step]"))field.disabled=locked||demo||profile?.id==="baseline";
  const blocked=demo||!!ruleModel()?.events?.archive||!!profile?.a1_full;
  const live=StrategyComponents.realtime();
  disabled=disabled||live?.enabled===false;
  $("paper-symbol").disabled=locked||!!live;
  $("launch-mode").disabled=locked||blocked||disabled;
  $("activate-profile").hidden=blocked;
  $("activate-profile").disabled=locked||blocked||disabled||!!state.profileConflict;
  txt("activate-profile",(state.dirty||state.isNew?"保存并":"")+"选择运行账户 ↗");
  if(blocked)txt("launch-mode-note","历史配置仅供查阅。");else explainLaunchMode();
}
function sizingSubmission(profile){
  return {profile,revision:state.profiles.revision,create_only:state.isNew};
}
function confirmExecutionChange(){
  const edit=state.sizing;
  if(!edit||state.isNew||edit.originalRoute===edit.route)return true;
  const change=edit.route==="native"?"原分仓、加仓和分仓保护规则将停用。":
    edit.route==="stage"?"将改用通用分仓的预算、加仓和保护规则。":"将改用 ETH 历史校准模型的执行和保护规则。";
  return confirm(change+"\n确认覆盖「"+state.draft.name+"」的策略设置？如需保留原版本，请取消后复制策略。");
}
async function saveConfigured(profile){
  const body=sizingSubmission(profile);
  state.profiles=await (!state.factorExecution&&profile.rules?writeA3("save",body):api("/api/profiles/save",body));
  $("strategy-filter").value="";
  editProfile(getStored(body.profile.id));
  return body.profile;
}
