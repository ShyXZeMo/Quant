"use strict";

const strategySteps=all("#strategy-map [data-strategy-step]");
const editorTabs=[$("editor-flow-tab"),$("editor-indicators-tab")];
// Zero selects the indicator library. Returning to the workflow restores its last numbered step.
let strategyStep=1,lastWorkflowStep=1;
// Navigation and disclosure state never enter a profile or its fingerprint.
const work={side:"long",risk:"size",open:new WeakMap(),formulas:new WeakSet(),sections:new Set()};
const compactPicker=window.matchMedia("(max-width:820px)");
function showStrategyPicker(show){
  const expanded=!compactPicker.matches||show;
  $("strategy-picker").hidden=!expanded;
  $("choose-profile").setAttribute("aria-expanded",String(expanded));
  if(show){
    const list=$("profile-list");
    (list.querySelector("button.selected")||list.querySelector("button")||$("new-profile")).focus();
  }
}
compactPicker.addEventListener("change",()=>showStrategyPicker(false));
showStrategyPicker(false);
$("choose-profile").onclick=()=>showStrategyPicker($("strategy-picker").hidden);
$("close-picker").onclick=()=>{showStrategyPicker(false);$("choose-profile").focus();};
$("strategy-picker").onkeydown=e=>{if(compactPicker.matches&&e.key==="Escape")$("close-picker").click();};
$("open-factor-library").onclick=()=>setStrategyStep(0,true);
function syncWorkTabs(){
  const model=ruleModel(),exit=lastWorkflowStep===4&&work.risk==="exit";
  if(!model&&work.risk==="exit")work.risk="size";
  const allocation=!!factorEdit||modulesOn();
  if(!allocation&&work.risk==="allocation")work.risk="size";
  $("direction-switch").hidden=!model||!(lastWorkflowStep===3||exit&&!StrategyComponents.precise());
  $("direction-switch").setAttribute("aria-label",exit?"平仓方向":"开仓方向");
  for(const node of all("[data-direction]")){
    const name=node.dataset.direction;
    node.textContent=(exit?"平":"做")+(name==="long"?"多":"空");
    node.setAttribute("aria-pressed",String(work.side===name));
  }
  for(const node of all("[data-risk-tab]")){
    node.hidden=node.dataset.riskTab==="exit"&&!model||node.dataset.riskTab==="allocation"&&!allocation;
    node.setAttribute("aria-pressed",String(work.risk===node.dataset.riskTab));
  }
  for(const node of all("[data-risk-page]"))node.hidden=!node.dataset.riskPage.split(" ").includes(work.risk);
  for(const node of all("[data-side-page]"))node.hidden=node.dataset.sidePage!==work.side;
}
for(const b of all("[data-direction]"))b.onclick=()=>{work.side=b.dataset.direction;syncWorkTabs();renderRuleFacts();};
for(const b of all("[data-risk-tab]"))b.onclick=()=>{work.risk=b.dataset.riskTab;syncWorkTabs();updateDraftAtrPreview();renderRuleFacts();};
function revealWorkField(node){
  const group=node.closest("[data-rule-group]");
  if(group)work.side=group.dataset.ruleGroup.endsWith("short")?"short":"long";
  const risk=node.closest("[data-risk-page]");
  if(risk)work.risk=risk.dataset.riskPage.split(" ")[0];
  syncWorkTabs();
  for(let d=node.closest("details");d;d=d.parentElement?.closest("details"))d.open=true;
}
function workSection(key,title,...items){
  const panel=el("details",undefined,"work-details");
  panel.dataset.section=key;
  panel.open=work.sections.has(key);
  panel.ontoggle=()=>{if(panel.isConnected){if(panel.open)work.sections.add(key);else work.sections.delete(key);}};
  panel.append(el("summary",title),...items);
  return panel;
}
function workDiff(before,after,expand=false){
  const groups={long:"做多",short:"做空",exit_long:"平多",exit_short:"平空",market:"市场过滤"};
  const titles={name:"名称",id:"ID",rules:"策略",decision_rules:"组合配置",indicator_library:"因子",groups:"条件",...groups,
    components:"策略组件",screen:"入场筛选",direction:"方向校准",price:"价格评分",basis:"跨合约基差",confirmation:"异常确认",protection:"持仓保护",fit:"拟合",window:"样本窗口",months:"月数",minimum:"最少样本",cadence:"更新频率",recovery:"持仓恢复",projection:"精细分仓",dataset:"数据源",auto_update:"后台校准",
    calibration:"校准参数",penalty:"正则化系数",warmup_months:"预热月数",horizons_hours:"观测时长 · 小时",max_delay_secs:"行情容差 · 秒",max_open_delay_secs:"开盘容差 · 秒",discard_month_crossings:"排除跨月标签",
    range_multiple:"振幅倍数",volume_multiple:"量能倍数",growth:"波动增幅",impulse_atr:"突破幅度 · ATR",retreat_atr:"回撤幅度 · ATR",timeout:"等待上限 · 秒",hold_secs:"持续时间 · 秒",lanes:"并行观察数",min_secs:"最短时长 · 秒",buffer:"缓冲",budget:"预算",
    allow:"允许开仓",close:"平仓",kind:"类型",context:"合约参数",interval:"归档周期 · 秒",tick_size:"价格步长",lot_size:"每手数量",venue:"交易所",cap:"名义上限 · USDT",sample_closes:"评估主周期收盘",price_buffer_bps:"价格缓冲 · bp",
    costs:"回测成本",simulation:"模拟参数",capital:"初始资金 · USDT",fee_bps:"单边费率 · bp",slippage_bps:"单边滑点 · bp",spread_bps:"点差 · bp",maintenance_bps:"维持保证金 · bp",latency_secs:"委托延迟 · 秒",limit_buffer_bps:"限价缓冲 · bp",fill_window_secs:"成交窗口 · 秒",allow_open_fallback:"首价估算",
    principal:"按本金等比例开仓",base_usdt:"基准本金 USDT",rounding:"手数取整",scale_budget:"风险金额上限同比变化",scale_targets:"保护净额同比变化",
    pilot:"首仓占比 %",pilot_risk_share:"首仓风险占比",pullback:"首次回踩",deep_pullback:"二次回踩",delay_secs:"等待 · 秒",lookback_secs:"回看 · 秒",risk_pct:"单笔风险 %",entry_rules:"首仓条件",pullback_rules:"追加条件",
    daily_losses:"单日亏损限制",price_pad:"价格缓冲",room_pad:"保证金余量",stop_atr:"止损 ATR",stop_min:"最小止损距离",stop_max:"最大止损距离",pilot_buffer:"首仓缓冲",add_buffer:"追加缓冲",min_loss_per_unit:"最小单位损失",max_basis:"最大基差",min_stop_gap:"最小止损间距",min_atr_gap:"最小间距 · ATR",
    pilot_bps:"首仓目标 · bp",add_bps:"首次追加 · bp",deep_bps:"二次追加 · bp",min_net_bps:"最低净收益 · bp",pilot_net:"首仓净额 · USDT",relax_secs:"放宽时间 · 秒",added_net:"追加后净额 · USDT",
    notional:"参照名义金额",accounting:"参照成本",capacity:"可用比例",take_atr:"目标 ATR",stop_band:"止损范围",take_band:"止盈范围",cooldown:"间隔 · 秒",require_free:"要求空仓",target:"止盈条件",candle:"收盘规则",quote:"报价规则",
    performance_risk:"暂停与预警",decay_window:"滚动笔数",decay_action:"滚动净亏处理",streak_action:"日内连亏处理",loss_streak:"连亏笔数",
    daily_loss_fraction:"日亏预警",drawdown_fraction:"回撤预警",wick_cooldown_bars:"影线后禁入根数",
    mode:"组合方式",threshold:"门槛",weight:"权重",formula:"公式",rows:"条件",group:"子组",expression:"表达式",contract:"合约",
    minutes:"周期",timing:"信号确认",first:"仅首个信号",hedge:"双向持仓",leverage:"杠杆",bitget_margin_mode:"原 Bitget 设置",margin_mode:"保证金模式",max_adds:"加仓上限",risk:"保护",
    sizing:"仓位算法",method:"算法",fraction:"凯利系数",win_rate_pct:"净胜率 %",reward_risk:"盈亏比",notional_usdt:"名义金额 USDT",
    margin:"保证金预算",initial_usdt:"策略启动资金",pct:"比例 %",max_loss_pct:"单笔亏损预算 %",min_trades:"最少结算笔数",
    size:"可开数量占比 %",trailing:"回吐止盈",activation:"激活门槛 %",giveback:"回吐比例 %",stop_long:"多仓止损",stop_short:"空仓止损",
    scores:"信号评分",regime:"市场评分",atr:"波动率来源",confirm_samples:"连续确认次数",reductions:"条件减仓",
    allocation:"回踩追加",pilot_pct:"首仓占比 %",reserve_risk_usdt:"预留风险 USDT",pullback_pct:"首次回踩 %",deep_pullback_pct:"第二次回踩 %",add_delay_secs:"追加间隔（秒）",
    max_notional_usdt:"名义金额上限 USDT",long_share_pct:"多仓预算 %",take_long:"多仓止盈",take_short:"空仓止盈",take_roe_pct:"保证金止盈 %",
    trailing_points_pct:"跟踪距离 %",breakeven_pct:"保本触发 %",max_holding_secs:"最长持仓（秒）",exit_on_opposite:"反向退出",
    daily_loss_pct:"当日亏损暂停 %",cooldown_secs:"冷却时间（秒）",loss_limit:"连续亏损暂停（笔）",
    when:"条件",set:"动作",memory:"持仓变量",ladder:"分级减仓",reference:"参照合约",levels:"档位",
    fee_per_side_pct:"单边费率 %",slippage_per_side_pct:"单边滑点 %",spread_full_pct:"点差 %",maintenance_pct:"维持保证金 %",
    events:"事件因子",weight_mode:"权重口径",halt:"风险上限",match:"命中词",exclude:"排除词",score:"方向公式",confidence:"可信度",ttl:"有效分钟",half:"半衰期",delay:"接收延迟",source:"来源",
    event_policy:"新闻过滤",event_sources:"新闻来源",event_max_age_min:"有效期（分钟）",direction_score:"方向评分",regime_score:"市场评分",
    trade_direction:"全局交易权限",score_directions:"场景方向",custom_position:"仓位",replay:"回测",warmup:"预热根数",clean_warmup:"过滤预热根数"};
  if(before.execution_modules||after.execution_modules){
    Object.assign(titles,{execution_modules:"交易规则",entry:"信号确认",allocation:"分批仓位",protection:"退出保护",
      scene:"场景权限",opposite:"反向信号处理",stop_mode:"固定止损处理",take_mode:"固定止盈处理",
      trailing_pct:"移动止盈回撤",breakeven_pct:"保本激活净浮盈"});
    for(const field of state.comboEditor?.fields||[])titles[field.key]=field.label;
  }
  const rows=[];
  const describe=v=>v==null?"未设置":v===true?"开启":v===false?"关闭":typeof v!=="object"?String(v):
    v.group?groupSummary(v.group)+" · 权重 "+v.weight:v.formula?v.formula+" · 权重 "+v.weight:v.method&&PositionSizing.describe(v)||JSON.stringify(v);
  const choices={
    cadence:{monthly:"每月更新",daily:"每日更新",latest:"随最新收盘更新"},
    timing:{intrabar:"盘中允许触发",close:"主周期收盘确认"},
    kind:{rolling:"滚动评分",ensemble:"组合评分"}
  };
  function walk(a,b,path,field){
    if(a===b)return;
    if(field==="backfill_exchanges"){
      const label=QuantExecution.backfillLabel;
      if(label(a)!==label(b))rows.push(["跨平台补齐",label(a),label(b)]);
      return;
    }
    if(field==="data_sources"){
      const label=value=>QuantExecution.describe({data_sources:value},"账户",!!(a?.open_interest||b?.open_interest));
      if(label(a)!==label(b))rows.push(["行情来源",label(a),label(b)]);
      return;
    }
    if(field==="aggregate_exchanges"){
      const label=value=>value?.length?"旧版含原信号市场、"+value.map(QuantDesk.platform).join("、"):"跟随价格";
      if(label(a)!==label(b))rows.push(["持仓量",label(a),label(b)]);
      return;
    }
    if(expand){
      if(a==null&&b&&typeof b==="object")a=Array.isArray(b)?[]:{};
      if(b==null&&a&&typeof a==="object")b=Array.isArray(a)?[]:{};
    }
    if(a&&b&&typeof a==="object"&&typeof b==="object"){
      for(const key of new Set([...Object.keys(a),...Object.keys(b)])){
        const label=Array.isArray(b)?"第 "+(Number(key)+1)+" 项":path.at(-1)===titles.scores&&key==="direction"?"方向评分":titles[key]||key;
        walk(a[key],b[key],[...path,label],key);
      }
    }else if([titles.bitget_margin_mode,titles.margin_mode].includes(path.at(-1))){
      const mode=value=>value==="crossed"?"全仓":value==="isolated"?"逐仓":"沿用原设置";
      if(mode(a)!==mode(b))rows.push([path.at(-1),mode(a),mode(b)]);
    }else{
      const show=v=>typeof v==="string"&&Object.hasOwn(choices[field]||{},v)?choices[field][v]:describe(v);
      rows.push([path.join(" / "),show(a),show(b)]);
    }
  }
  walk(before,after,[]);
  return rows;
}
function compareStrategy(){
  const draft=readDraft(),saved=getLibraryProfile(state.draft.id)||state.draft,host=$("work-comparison");
  host.replaceChildren();
  function add(title,a,b){
    if(!a.decision_rules&&b.decision_rules&&!a.rules&&!a.a1_full)a={...a,decision_rules:defaultDecisions(a)};
    const compare=row=>{
      const policy=performancePolicy(row);
      for(const [key,value] of Object.entries(policy))policy[key]=key.endsWith("_fraction")?performanceValue(key,value)+"%":
        value==="warn"?"仅提醒":value==="pause"?"暂停":value;
      policy["来源"]=row.performance_risk?"本策略自定义":"继承";
      return {...row,performance_risk:policy};
    };
    const rows=workDiff(compare(a),compare(b));
    host.append(el("h3",title+" · "+rows.length+" 项"));
    if(!rows.length)host.append(el("p","参数一致。","form-note"));
    for(const [key,from,to] of rows){
      const row=el("div",undefined,"work-change");
      row.append(el("strong",key),el("span","原值　"+from),el("span","新值　"+to));host.append(row);
    }
  }
  add(state.isNew?"初始配置 → 当前编辑":"策略库 v"+state.profiles.revision+" → 当前编辑",saved,draft);
  if(!state.isNew&&selectedAccount()){
    for(const task of state.taskList?.tasks||[]){
      if(task.running&&task.profile_id===saved.id&&task.profile)add(task.symbol+" 运行版本 "+task.revision+" → 已保存版本",task.profile,saved);
    }
  }
  $("work-compare").showModal();
}
$("profile-compare").onclick=compareStrategy;
for(const button of all("#move-filter [data-close],#work-compare [data-close]"))button.onclick=()=>button.closest("dialog").close();
let moveOwner=null;
$("move-form").onsubmit=e=>{
  e.preventDefault();
  const model=ruleModel();
  if(!model||model!==moveOwner||state.readOnly||state.profileBusy||$("factor-step-2").disabled){
    txt("move-error","策略已切换或不可编辑，请重新打开。");return;
  }
  try{
    const next=withMoveFilter(model,$("move-up").valueAsNumber,$("move-down").valueAsNumber);
    const before=model.groups.market,after=next.groups.market;
    const added=after.rows.at(-1);
    work.open.set(added.group,true);
    // Keep the original objects, including expansion state and any incomplete fields.
    if(before.mode==="all"&&before.rows.length<12)before.rows.push(added);
    else model.groups.market={...after,rows:before.rows.length?[{group:before,weight:1},added]:[added]};
    if(next.indicator_library.length>model.indicator_library.length)model.indicator_library.push(next.indicator_library.at(-1));
    $("move-filter").close();ruleChanged(true,true);
  }catch(error){txt("move-error",error.message);}
};
function updateStrategyOverlapLink(){
  $("open-strategy-overlaps").hidden=strategyStep<2||strategyStep>4||
    ($("strategy-review-overlap").hidden&&$("duplicate-filter-actions").hidden);
}
$("open-strategy-overlaps").onclick=()=>{
  setStrategyStep(5);
  ($("duplicate-filter-actions").hidden?$("strategy-review-overlap"):$("duplicate-filter-actions")).focus();
};
function setStrategyStep(step,focusHeading=false){
  step=Math.max(0,Math.min(step,strategySteps.length));
  const library=step===0;
  if(strategyStep===0&&!library)resetIndicatorPreview();
  strategyStep=step;
  if(!library)lastWorkflowStep=step;
  editorTabs.forEach((tab,i)=>{
    const active=i===(library?1:0);
    tab.setAttribute("aria-selected",String(active));tab.tabIndex=active?0:-1;
    tab.classList.toggle("selected",active);$(tab.getAttribute("aria-controls")).hidden=!active;
  });
  strategySteps.forEach((node,i)=>{
    const selected=i+1===lastWorkflowStep;
    $(node.getAttribute("aria-controls")).hidden=!selected;
    if(selected)node.setAttribute("aria-current","step");else node.removeAttribute("aria-current");
  });
  txt("strategy-progress",String(lastWorkflowStep).padStart(2,"0")+" / "+String(strategySteps.length).padStart(2,"0"));
  txt("strategy-heading",strategySteps[lastWorkflowStep-1].querySelector("strong").textContent);
  $("strategy-back").hidden=library||step===1;$("strategy-next").hidden=library||step===strategySteps.length;
  if(QuantCalibration.is(state.draft)&&!library){QuantCalibration.sync();return;}
  updateStrategyOverlapLink();syncWorkTabs();
  if(step>1)showStrategyPicker(false);
  if(!library&&step<strategySteps.length)txt("strategy-next","下一步 · "+strategySteps[step].querySelector("strong").textContent+" →");
  updateDraftAtrPreview();
  syncDraftSizing();
  if(focusHeading)$(library?"indicator-library-title":"strategy-heading").focus();
  if(step===strategySteps.length)StrategyComponents.status();
  window.refreshIntrabarScore?.();
}
editorTabs.forEach((tab,i)=>{
  tab.onclick=()=>setStrategyStep(i===0?lastWorkflowStep:0);
  tab.addEventListener("keydown",event=>{
    const next={ArrowLeft:1-i,ArrowRight:1-i,Home:0,End:1}[event.key];
    if(next===undefined)return;
    event.preventDefault();editorTabs[next].click();editorTabs[next].focus();
  });
});
for(const node of strategySteps){
  node.addEventListener("click",()=>setStrategyStep(Number(node.dataset.strategyStep)));
  node.addEventListener("keydown",e=>{
    const index=strategySteps.indexOf(node);
    const dest={ArrowLeft:Math.max(0,index-1),ArrowRight:Math.min(strategySteps.length-1,index+1),Home:0,End:strategySteps.length-1}[e.key];
    if(dest===undefined)return;
    e.preventDefault();setStrategyStep(dest+1);strategySteps[dest].focus();
  });
}
$("strategy-back").onclick=()=>setStrategyStep(strategyStep-1,true);
$("strategy-next").onclick=()=>setStrategyStep(strategyStep+1,true);
$("strategy-open-monitor").onclick=()=>{
  QuantRun.selectProfile(state.draft?.id);
  location.hash="run";jumpRunStep("monitor");
};
function editingIssue(draft){
  if(QuantCalibration.is(draft))return QuantCalibration.issue(draft);
  const semantic=profileIssue(draft);
  const first=Array.from($("profile-form").elements).find(node=>node.willValidate&&!node.validity.valid&&node.id!=="paper-symbol");
  if(first)return {node:first,message:"请检查"+(first.closest("label")?.childNodes[0]?.textContent.trim()||"标出的字段")+"。"+first.validationMessage};
  if(semantic){
    const target=$(semantic.id)||$("strategy-identity");
    return {node:target.matches("input,select,button")?target:target.querySelector("textarea,select,input,button")||target,message:semantic.message};
  }
  return null;
}
function showEditingIssue(issue){
  if(location.hash!=="#strategies"){location.hash="strategies";view();}
  const panel=issue.node.closest(".strategy-step");
  revealWorkField(issue.node);
  if(panel)setStrategyStep(Number(panel.id.split("-").at(-1)));
  else if(issue.node.closest("#indicator-library"))setStrategyStep(0);
  for(let details=issue.node.closest("details");details;details=details.parentElement?.closest("details"))details.open=true;
  if(issue.node.closest("#strategy-identity"))$("strategy-identity").open=true;
  txt("profile-message",issue.message);
  requestAnimationFrame(()=>{issue.node.focus();if(issue.node.willValidate&&!issue.node.validity.valid)issue.node.reportValidity();});
}
// This is a research-only override. Keep it outside the editable profile.
function refreshHistoryCapital(){
  const value=$("history-capital").valueAsNumber;
  for(const button of all("#history-equity [data-capital]")){
    button.setAttribute("aria-pressed",String(Number(button.dataset.capital)===value));
  }
}
for(const event of ["input","change"]){
  $("history-capital").addEventListener(event,e=>{e.stopPropagation();refreshHistoryCapital();});
}
$("history-equity").onclick=e=>{
  const button=e.target.closest("button[data-capital]");
  if(!button)return;
  $("history-capital").value=button.dataset.capital;
  refreshHistoryCapital();
};
function dateReplayControl(locked){
  $("strategy-backtest").disabled=locked||!!state.profileConflict||!state.user?.id||!state.researchPortal;
}
$("strategy-backtest").onclick=()=>{
  if($("strategy-backtest").disabled||state.readOnly||state.profileBusy)return;
  if(state.draft?.rules)return openFactorBacktest();
  if(!positionFor(state.draft)&&!state.dirty){
    txt("profile-message",state.draft?.id==="baseline"?"请复制基线并填写仓位参数，再运行回测。":"请在第 4 步填写或保存自定义仓位和止盈，再运行回测。");
    setStrategyStep(4,true);return;
  }
  const editing=state.isNew||state.dirty,draft=editing?readDraft():state.draft;
  const issue=editing?editingIssue(draft):null;
  if(issue){showEditingIssue(issue);return;}
  if(!draft.demo_atr&&signalQuoteUsed(draft)&&!tradeTapeScore(draft)){setStrategyStep(3,true);txt("profile-message",quoteBacktestNote);return;}
  if(state.researchPortal){
    if(editing)openResearchDraft(draft);else openSavedResearch(draft);
    return;
  }
};
function renderStrategyProgress(name,stageNotes,problems){
  const selected=!!state.draft;
  strategySteps.forEach((node,i)=>{
    const invalid=problems.has(node.getAttribute("aria-controls"));
    node.querySelector(".workflow-state").textContent=invalid?"待补全":stageNotes[i];
    if(invalid)node.dataset.tone="hold";else delete node.dataset.tone;
  });
  txt("strategy-edit-name",selected?name:"读取策略…");
  txt("library-edit-id",selected?"ID "+($("p-id").value.trim()||"待填写"):"");
  const m=ruleModel();
  txt("strategy-editor-subject",selected?[$("paper-symbol").value,m?m.minutes+" 分钟":"",isBandProfile(state.draft)?"布林触发":m?ruleTiming()==="close"?"收盘确认":"盘中采样":"只读版本"].filter(Boolean).join("　·　"):"");
  const contract=$("paper-symbol").value,asset=contract.split("_")[0];
  const named=(name||"").toUpperCase().match(/\b(BTC|ETH)\b/);
  const mismatch=selected&&named&&asset&&named[1]!==asset;
  $("strategy-contract-note").hidden=!mismatch;
  txt("strategy-contract-note",mismatch?"策略名称包含 "+named[1]+"，当前合约为 "+contract+"。请在第 1 步核对交易标的。":"");
  $("profile-compare").disabled=!selected||!state.profiles||!!state.profileBusy;
  $("profile-compare").classList.toggle("changed",!!state.dirty);
  if(m){
    const captions=[$("paper-symbol").value+" · "+m.minutes+" 分钟",groupLeaves(m.groups.market).length+" 项共同条件",
      "做多 "+groupLeaves(m.groups.long).length+" · 做空 "+groupLeaves(m.groups.short).length,
      stageNotes[3],StrategyComponents.realtime()?.enabled===false?"精细回测与校准":"回测 / 模拟 / 实盘"];
    strategySteps.forEach((n,i)=>{if(!n.dataset.tone)n.querySelector(".workflow-state").textContent=captions[i];});
  }
}
