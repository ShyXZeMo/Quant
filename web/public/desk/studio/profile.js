"use strict";

const numberFields=["event_max_age_min"];
Object.assign(reasons,{custom_factor_filter:"自定义入场因子未达门槛",custom_factor_unavailable:"缺少自定义入场因子的行情样本"});
const profileFields=["id","name","event_policy",...numberFields];
const managedProfiles=registry=>registry?.managed_profiles||[];
const getStored = (id) => managedProfiles(state.profiles).find(p=>p.id===id)||state.profiles?.profiles.find(p=>p.id===id)||state.profiles?.factor_profiles?.find(p=>p.id===id);
const getLibraryProfile=id=>getStored(id)||normalizedLibrary(state.profiles||{}).find(p=>p.id===id);
function profileChoices(registry,preferred){
  return QuantDesk.uniqueProfiles(libraryProfiles(registry),registry.equivalent_profiles,preferred);
}
function libraryProfiles(registry){
  const profiles=[...normalizedLibrary(registry),...registry.profiles,...managedProfiles(registry)];
  // The immutable system baseline is only a fallback for an empty workspace.
  const custom=profiles.filter(p=>p.id!=="baseline");
  return custom.length?custom:profiles;
}
const signals = {rsi14:"RSI · 14 根",eth_return_bps:"策略合约单根涨跌 · bp",btc_return_bps:"BTC 单根涨跌 · bp",volume_ratio:"成交量 / 前期均量",atr_bps:"ATR14 / 收盘价 · bp"};
const positionDefaults={slider_pct:50,take_roe_pct:45,atr_multiple:10,leverage:200};
const positionFields={slider_pct:"demo-slider",take_roe_pct:"demo-roe",atr_multiple:"demo-multiple",leverage:"position-leverage"};
const marketFilterFields=[
  {key:"btc_shock_fraction",id:"filter-btc-shock",label:"BTC 逆向波动门槛",scale:100,unit:"%"},
  {key:"max_atr_fraction",id:"filter-atr",label:"ATR 上限",scale:100,unit:"%"},
  {key:"max_spread_bps",id:"filter-spread",label:"点差上限",scale:1,unit:" bp"},
  {key:"min_depth_usdt",id:"filter-depth",label:"单侧深度下限",scale:1,unit:" USDT"},
  {key:"max_opposing_flow",id:"filter-flow",label:"反向订单流上限",scale:100,unit:"%"}
];
function marketFilterDisplay(value,scale){
  return scale===1?value:Number((value*scale).toPrecision(15));
}
const executionFilterFields=marketFilterFields.filter(f=>["max_spread_bps","min_depth_usdt"].includes(f.key));
function readMarketFilters(){
  const filters={};
  for(const {key,id,scale} of executionFilterFields){
    const field=$(id);
    if(!field.value)continue;
    const saved=state.draft?.market_filters?.[key];
    const value=field.valueAsNumber;
    filters[key]=saved!=null&&value===marketFilterDisplay(saved,scale)?saved:scale===1?value:Number((value/scale).toPrecision(15));
  }
  return filters;
}
function marketFilterSummary(filters,defaults,demo=false,group=null){
  const fields=marketFilterFields.filter(field=>(!demo||field.key!=="max_opposing_flow")&&(!group||group.includes(field.key)));
  if(!defaults&&fields.every(({key})=>filters?.[key]==null))return "继承启动时的系统门槛";
  return fields.map(({key,label,scale,unit})=>{
    const inherited=filters?.[key]==null,value=filters?.[key]??defaults?.[key];
    if(key==="btc_shock_fraction"&&value===0)return label+" "+(inherited?"继承关闭":"关闭");
    const display=numeric(value)?marketFilterDisplay(value,scale)+unit:"";
    return label+" "+(inherited?"继承"+(display?" "+display:""):display);
  }).join(" · ");
}
function sameMarketFilters(left,right){
  return marketFilterFields.every(({key})=>(left?.[key]??null)===(right?.[key]??null));
}
const defaultRiskConfig=Object.freeze({horizon_minutes:15,adverse_bps:40,max_probability:.35,min_samples:80});
function riskConfigFor(profile){return profile?.entry_risk_config||defaultRiskConfig;}
function riskDescription(c){
  return c.horizon_minutes+" 分钟 · 逆向 ≥ "+pct(c.adverse_bps/100)+" · 概率上限 "+pct(c.max_probability*100)+" · 至少 "+fmt(c.min_samples,0)+" 个样本";
}
function sameRiskConfig(a,b){
  return !!a&&!!b&&Object.keys(defaultRiskConfig).every(k=>a[k]===b[k]);
}
function runPreviewRiskConfig(){
  const profile=rt.mode==="paper"?state.profiles?.active:state.runner?.mode===rt.mode?state.runner?.profile:null;
  return profile?.entry_risk_mode==="forecast"||["observe","filter"].includes(profile?.builtin_factors?.entry_risk_probability)?riskConfigFor(profile):defaultRiskConfig;
}
function riskOverviewUrl(symbol,config){
  const q=new URLSearchParams({symbol,exchange:QuantDesk.venue()});
  if(!sameRiskConfig(config,defaultRiskConfig))q.set("risk",JSON.stringify(config));
  return "/api/overview?"+q;
}
const editingDemo=()=>!!state.draft?.demo_atr&&!state.isNew;
const positionFor=profile=>profile?.a1_full||profile?.execution_modules?{...profile.custom_position,...executionPlan(profile),a1:true}:profile?.rules?{rules:profile.rules,leverage:profile.rules.leverage}:profile?.custom_position||(profile?.demo_atr?{...profile.demo_atr,leverage:200}:null);
const keepLegacyPosition=()=>!!state.draft&&!state.isNew&&(state.draft.id==="baseline"||editingDemo())&&!positionFor(state.draft);
function readPosition(){
  const saved=state.draft?.custom_position;
  const choice=state.sizing?activeSizing():null,method=choice?.key;
  const staged=choice?.family==="stage";
  const plan={};
  for(const [key,id] of Object.entries(positionFields))plan[key]=$(id).valueAsNumber;
  const field=$("kelly-fraction"),loaded=saved?.kelly;
  const fixed=$("position-fixed-take"),ratio=$("kelly-reward-risk").valueAsNumber;
  if(fixed.value!=="")plan.fixed_take_pct=fixed.valueAsNumber;
  if($("fixed-stop-percent").value!==""){
    plan.fixed_stop_pct=$("fixed-stop-percent").valueAsNumber;
    if(!(plan.atr_multiple>=.05&&plan.atr_multiple<=100))plan.atr_multiple=saved?.atr_multiple??positionDefaults.atr_multiple;
  }
  const amount=$(staged?"stage-cap":"fixed-order-notional");
  if(staged||method==="fixed"||!method&&amount.value!=="")plan.fixed_notional_usdt=amount.valueAsNumber;
  plan.kelly={mode:"forecast",fraction:loaded?.fraction!=null&&field.value===field.dataset.originalDisplay?loaded.fraction:field.valueAsNumber/100,
    reward_risk:fixed.value!==""&&!(ratio>=.1&&ratio<=20)?loaded?.reward_risk??1.7:ratio};
  const rate=$("kelly-win-rate");
  if(rate.value!=="")plan.kelly.win_rate_pct=rate.valueAsNumber;
  if(staged||method==="fixed"||choice?.shared){
    // Keep saved forecast inputs for round trips and ignore dormant form values.
    plan.kelly.fraction=loaded?.fraction??.25;
    if(loaded?.win_rate_pct==null)delete plan.kelly.win_rate_pct;
    else plan.kelly.win_rate_pct=loaded.win_rate_pct;
  }
  if(!staged&&choice?.shared)plan.sizing=readSharedSizing(choice);
  if(staged){
    plan.slider_pct=saved?.slider_pct??positionDefaults.slider_pct;
    plan.atr_multiple=saved?.atr_multiple??positionDefaults.atr_multiple;
    plan.kelly.reward_risk=loaded?.reward_risk??1.7;
  }
  return plan;
}
function taskLeverageLabel(task){
  if(task?.position_override||task?.supports_fixed_forecast_leverage===true)return "固定合约杠杆";
  if(task?.supports_fixed_forecast_leverage===false)return "杠杆上限（旧版）";
  return "策略杠杆设置";
}
function positionDescription(p,leverageLabel="固定合约杠杆",exchange="gate"){
  if(p.a1)return (p.sizing?PositionSizing.describe(p.sizing)+" · ":"")+p.contract+" · "+p.minutes+" 分钟 · "+p.leverage+"× · "+
    (p.margin?"可用保证金 "+p.margin.pct+"% · ":"")+"策略上限 "+(Number.isFinite(p.cap)?p.cap:"待填写")+" USDT · "+
    (p.hedge?"双向 · 共享剩余预算":p.long_pct?"双向 · 多 "+p.long_pct+"% / 空 "+(100-p.long_pct)+"%":exchange==="bitget"?"策略单向持仓":"单向")+" · "+
    "首仓 "+p.pilot+"% · "+(p.addition==="pilot"?"不追加":[p.pullback,p.deep_pullback].filter(v=>v!=null).map(v=>Number((v*100).toFixed(4))+"%").join(" / ")+" 回撤追加")+
    " · "+(p.stop_pct?(p.stop_mode==="fixed"?"固定止损 ":"保护上限 ")+p.stop_pct+"%":"动态止损")+
    " · "+(p.take_pct?(p.take_mode==="fixed"?"固定止盈 ":"附加目标 ")+p.take_pct+"%":"动态止盈");
  if(p.rules){
    const m=p.rules,r=m.risk;
    return [m.contract,m.minutes+" 分钟",m.leverage+"× 全仓",m.hedge?"双向":"单向",(m.percentage_budget?"动态预算 · ":"")+(m.sizing?PositionSizing.describe(m.sizing):"可开数量的 "+r.size+"%"),
      "多仓止损 "+r.stop_long+"%","空仓止损 "+r.stop_short+"%",r.trailing?"净浮盈 "+r.activation+"% 激活，峰值回吐 "+r.giveback+"% 全平":"跟踪关闭",
      "多 / 空退出各 "+m.groups.exit_long.rows.length+" / "+m.groups.exit_short.rows.length+" 项"].join(" · ");
  }
  const fixed=p.fixed_take_pct!=null?"成交价顺向 "+p.fixed_take_pct+"% 全平":null;
  const stop=p.fixed_stop_pct!=null?"固定止损 "+p.fixed_stop_pct+"%":p.signal_stop_ticks!=null?
    "信号 K 线高低点外 "+p.signal_stop_ticks+" 跳止损（旧版）":p.atr_multiple+" × ATR 止损";
  if(p.sizing)return [PositionSizing.describe(p.sizing),p.sizing.method==="margin"?null:"开仓预算上限 "+p.slider_pct+"%",
    leverageLabel+" "+p.leverage+" 倍",stop,fixed??(p.kelly?.mode==="forecast"?(p.kelly.reward_risk??1.7)+" 倍止损距离止盈":"保证金毛收益率 "+p.take_roe_pct+"% 全平")].filter(Boolean).join(" · ");
  if(p.fixed_notional_usdt!=null)return "每笔名义 "+(Number.isFinite(p.fixed_notional_usdt)?p.fixed_notional_usdt:"待填写")+" USDT · "+leverageLabel+" "+p.leverage+" 倍 · "+
    stop+" · "+(fixed??"按初始风险倍数止盈");
  if(p.kelly?.mode==="forecast"){
    const winRate=p.kelly.win_rate_pct==null?"历史净胜率":"自定义净胜率 "+p.kelly.win_rate_pct+"%";
    return winRate+" · 凯利系数 "+marketFilterDisplay(p.kelly.fraction??.25,100)+"% · 开仓预算上限 "+p.slider_pct+"% · "+leverageLabel+" "+p.leverage+" 倍 · "+stop+" · "+(fixed??(p.kelly.reward_risk??1.7)+" 倍止损距离止盈");
  }
  const k=p.kelly,scope=k?(k.use_replay?"真实不足时允许历史回放":"仅账户结算"):"";
  return "开仓预算上限 "+p.slider_pct+"% · "+p.leverage+" 倍 · "+(p.max_loss_pct!=null?"单笔亏损预算 "+p.max_loss_pct+"% · ":"")+(fixed??"保证金毛收益率 "+p.take_roe_pct+"% 全平")+" · "+p.atr_multiple+" × 5 分钟 ATR 止损"+
    (k?" · "+marketFilterDisplay(k.fraction??.25,100)+"% 凯利 · 至少 "+(k.min_trades??30)+" 笔 · "+scope:"");
}
const comboRegimes={up:"上涨",down:"下跌",range:"震荡"};
const quoteBacktestNote="此历史版本依赖当时的盘口报价。当前回测使用已收盘 K 线，可用多因子草稿回测收盘信号。";
function bollTime(minutes){return minutes%60===0?minutes/60+" 小时":minutes+" 分钟";}
function editBoll(profile){
  const saved=positionFor(profile),preset=state.positionPreset?.custom_position||{...positionDefaults,atr_multiple:1.5};
  const historical=!!profile&&!state.isNew&&(profile.id==="baseline"||!!profile.demo_atr);
  const position=historical?saved||positionDefaults:{...preset,...saved};
  for(const [key,id] of Object.entries(positionFields))$(id).value=position[key]??"";
  const k=saved?.kelly;
  $("score-entry-clock").value=profile?.score_timing||(!profile?.score_directions&&!profile?.score_only&&!saved?.fixed_stop_pct&&!saved?.fixed_notional_usdt?"intrabar":"close");
  $("position-fixed-take").value=(saved||position).fixed_take_pct??"";
  $("fixed-stop-percent").value=(saved||position).fixed_stop_pct??"";
  $("fixed-order-notional").value=saved?.a1?"":saved?.fixed_notional_usdt??"";
  if(state.sizing){
    $("band-loss-limit").value=saved?.max_loss_pct??"";
    $("settled-min").value=k?.min_trades??30;
    $("settled-history").value=k?.use_replay?"replay":"account";
  }
  $("kelly-reward-risk").value=k?.reward_risk??1.7;
  $("kelly-win-rate").value=k?.win_rate_pct??"";
  $("kelly-fraction").value=marketFilterDisplay(k?.fraction??.25,100);$("kelly-fraction").dataset.originalDisplay=$("kelly-fraction").value;
}
function comboTargetText(rule){
  if(rule.take_mode!=="percent")return "信号时已收盘的 5 分钟布林中轨";
  if(!Number.isFinite(rule.take_percent))return "待填写目标价格变动幅度";
  const pct=Number(rule.take_percent.toPrecision(12))+"%";
  return "多单较成交价上涨 "+pct+"，空单较成交价下跌 "+pct;
}
function options(select,items) {
  for(const [key,label] of Object.entries(items)){const item=el("option",label);item.value=key;select.append(item);}
}
function scoreFormKey(row){
  return JSON.stringify({...row,name:"",id:"",decision_rules:null,execution_modules:null,performance_risk:null,event_policy:null,event_max_age_min:null,event_sources:null});
}
// The editor shows the warning lines themselves, in percent. The stored
// equity limits are ratios and have historically warned at half the limit.
const performanceFields={decay_window:"performance-window",decay_action:"performance-decay",
  loss_streak:"performance-streak",streak_action:"performance-streak-action",
  daily_loss_fraction:"performance-daily",drawdown_fraction:"performance-drawdown"};
function performancePolicy(profile){
  const defaults=state.performanceDefaults||{decay_window:20,decay_action:"pause",loss_streak:3,
    streak_action:"pause",daily_loss_fraction:.02,drawdown_fraction:.05};
  const p={...defaults};
  if(!profile?.rules&&!profile?.execution_modules&&!profile?.a1_full&&profile?.decay_action==="warn")p.decay_action="warn";
  if(forecastDefaults(profile))p.decay_action=p.streak_action="warn";
  Object.assign(p,profile?.performance_risk);
  if(profile?.demo_atr)p.decay_action=p.streak_action="warn";
  return p;
}
function forecastDefaults(profile){
  return profile?.entry_risk_mode==="forecast"&&!profile.score_only&&!profile.rules&&!profile.execution_modules;
}
function performanceValue(key,value){
  return key.endsWith("_fraction")?Number((value*50).toPrecision(14)):value;
}
function loadPerformance(profile){
  const p=performancePolicy(profile);
  state.performanceForm={edited:false};
  $("performance-source").value=profile?.performance_risk?"custom":"inherit";
  for(const [key,id] of Object.entries(performanceFields))$(id).value=performanceValue(key,p[key]);
}
function applyProfileSettings(row){
  const margin=$("contract-margin-mode").value;
  delete row.margin_mode;delete row.bitget_margin_mode;
  if(margin!=="inherit")row.margin_mode=margin;
  else if(state.draft?.bitget_margin_mode)row.bitget_margin_mode=state.draft.bitget_margin_mode;
  if(!state.performanceForm?.edited){
    if(state.draft?.performance_risk)row.performance_risk={...state.draft.performance_risk};
    return row;
  }
  if(!row.execution_modules)delete row.decay_action;
  if($("performance-source").value==="inherit")delete row.performance_risk;
  else{
    const policy={};
    for(const [key,id] of Object.entries(performanceFields)){
      const input=$(id);
      policy[key]=key.endsWith("_action")?input.value:key.endsWith("_fraction")?
        Number((input.valueAsNumber/50).toPrecision(15)):input.valueAsNumber;
    }
    row.performance_risk=policy;
  }
  return row;
}
function performanceSummary(row){
  const p=performancePolicy(row),action=x=>x==="warn"?"仅提醒":"暂停";
  return "近 "+p.decay_window+" 笔合计净亏"+action(p.decay_action)+" · 日内连亏 "+p.loss_streak+" 笔"+action(p.streak_action)+
    " · 日亏 "+performanceValue("daily_loss_fraction",p.daily_loss_fraction)+"% / 回撤 "+performanceValue("drawdown_fraction",p.drawdown_fraction)+"% 预警";
}
function refreshPerformance(){
  const p=state.draft,monitor=!!p?.demo_atr,custom=$("performance-source").value==="custom";
  const locked=!p||state.readOnly||state.profileBusy||!state.csrf||!!p.demo_atr||p.id==="baseline"&&!state.isNew;
  const modules=modulesOn(),legacyReplay=!!p?.rules||modules&&portableStage();
  if(!custom)$("performance-decay").value=monitor||forecastDefaults(p)?"warn":modules||p?.execution_modules||state.performanceForm?.edited?"pause":p?.decay_action||"pause";
  $("performance-source").disabled=locked;
  for(const [key,id] of Object.entries(performanceFields))$(id).disabled=locked||monitor&&key.endsWith("_action");
  const count=$("performance-window").value||"N";
  txt("performance-window-note","满 "+count+" 笔后，最近 "+count+" 笔扣费后合计低于 0 就触发。可以有盈利单，跨日累计。"+
    ($("performance-decay").value==="pause"?"暂停后不会在次日自动恢复。":""));
  const legacy=!custom&&!modules&&!p?.execution_modules&&!p?.rules&&p?.decay_action==="warn"&&!state.performanceForm?.edited;
  txt("performance-status",custom?"保存后按本策略的阈值和动作执行。":forecastDefaults(p)?"前瞻模式默认仅提醒，可单独调整两项动作。":legacy?"沿用旧版策略的滚动净亏仅提醒，其余跟随系统。":"直接修改任一项即可自定义。");
  txt("performance-scope",monitor?"当前模式仅提醒，不会因滚动净亏或日内连亏暂停。":
    (legacyReplay&&!custom?"此策略的旧版回测未执行这组规则。选择「本策略自定义」即可按上方规则回测。":"")+
    "实盘触发暂停会拦截开仓，也可能触发持仓风控退出。保存配置不会改动运行中的任务。");
  const lots=!modules&&factorEdit?.execution?.lots;
  $("performance-lots").hidden=!lots;
  if(lots)txt("performance-lots","分仓另有独立限制 · 当日亏损 "+lots.daily_cut_pct+"%、盈利 "+lots.daily_lock_pct+"% 或连续亏损 "+lots.loss_limit+" 笔暂停开仓。前往分仓管理 ↗");
}
$("performance-lots").onclick=()=>{
  work.sections.add("lots");work.risk="allocation";renderRules();syncWorkTabs();
  $("factor-step-4").querySelector('[data-rule-field="daily_cut_pct"]')?.focus();
};
$("performance-panel").addEventListener("input",e=>{
  if(!state.performanceForm)return;
  if(e.target.id==="performance-source"){
    if(e.target.value==="inherit")loadPerformance(forecastDefaults(state.draft)?{entry_risk_mode:"forecast"}:null);
  }else $("performance-source").value="custom";
  state.performanceForm.edited=true;
});
function withInputSources(row){
  delete row.backfill_exchanges;
  Object.assign(row,strategyBackfill.params());
  if(strategyInterest.box.hidden)return row;
  delete row.aggregate_exchanges;
  delete row.data_sources;
  return Object.assign(row,strategyInterest.params());
}
function readDraft() {
  if(QuantCalibration.is(state.draft))return QuantCalibration.read();
  if(state.draft?.rules)return readFactorDraft();
  if(!state.draft||editingDemo()||state.draft.id==="baseline"&&!state.isNew)return state.draft;
  if(state.draft.boll_combo&&isBandProfile(state.draft)){
    const {trend_up,trend_down,range}=readScoreDirections();
    const row={...state.draft,boll_combo:{...state.draft.boll_combo,up_side:trend_up,down_side:trend_down,range_side:range},
      custom_position:{...state.draft.custom_position},decision_rules:cloneRules(decisionEdit)};
    for(const [key,id] of Object.entries(positionFields))row.custom_position[key]=$(id).valueAsNumber;
    if(state.sizing){
      const choice=activeSizing();
      if(choice.shared){
        delete row.custom_position.kelly;
        delete row.custom_position.max_loss_pct;
        delete row.custom_position.fixed_notional_usdt;
        row.custom_position.sizing=readSharedSizing(choice);
      }else{
        delete row.custom_position.sizing;
        readBandSizing(row.custom_position,choice.key);
      }
      if($("position-fixed-take").value){
        row.custom_position.fixed_take_pct=$("position-fixed-take").valueAsNumber;
        row.custom_position.take_roe_pct=state.draft.custom_position.take_roe_pct;
      }else delete row.custom_position.fixed_take_pct;
    }
    for(const key of profileFields)row[key]=numberFields.includes(key)?$("p-"+key).valueAsNumber:$("p-"+key).value.trim();
    if(row.event_policy!=="off")row.event_sources=all("[data-news-source]:checked").map(n=>n.dataset.newsSource);
    const limits={...row.market_filters};
    for(const {key} of executionFilterFields)delete limits[key];
    Object.assign(limits,readMarketFilters());
    if(Object.keys(limits).length)row.market_filters=limits;else delete row.market_filters;
    return StrategyComponents.apply(withInputSources(state.performanceForm?applyProfileSettings(row):row));
  }
  const row={score_only:true,score_timing:"intrabar",direction_score:readDirectionScore(),regime_score:readRegimeScore(),score_directions:readScoreDirections()};
  const indicators=profileIndicatorSubset(row);
  if(indicators.length)row.indicator_library=indicators;
  if(typeof decisionEdit!=="undefined"&&decisionEdit&&scoreIndicatorIds(row).some(id=>decisionEdit.indicator_library.some(d=>d.id===id))){
    const local=new Map([...indicators,...decisionEdit.indicator_library].map(d=>[d.id,d]));
    row.indicator_library=indicatorSubset([...local.values()],[...scoreIndicatorIds(row),...chartRoots]);
  }
  for(const key of profileFields) {
    const value=$("p-"+key).value.trim();
    row[key]=numberFields.includes(key) ? (value===""?null:Number(value)) : value;
  }
  row.event_sources=all("[data-news-source]").filter(input=>input.checked).map(input=>input.dataset.newsSource);
  if(state.draft.regime_config&&row.regime_score.factors.some(f=>f.metric==="ema_trend"&&!f.ema_parameters)){
    row.regime_config=state.draft.regime_config;
  }
  if(row.event_policy==="off"&&state.draft?.event_sources&&!$("event-sources").dataset.edited)row.event_sources=state.draft.event_sources;
  row.trailing_activation_r=0;
  row.custom_position=readPosition();
  if(row.custom_position.fixed_notional_usdt&&state.draft.entry_risk_mode)row.entry_risk_mode=state.draft.entry_risk_mode;
  if($("score-entry-clock").value==="close")delete row.score_timing;
  if(state.draft.decay_action==="warn")row.decay_action="warn";
  const limits=readMarketFilters();
  if(Object.keys(limits).length)row.market_filters=limits;
  // Preserve the fingerprint of previously saved strategies when editing unrelated fields.
  if(state.draft.pause_on_daily_loss===false)row.pause_on_daily_loss=false;
  const unchanged=state.originalScoreForm&&state.originalScoreForm===scoreFormKey(row);
  const payload=unchanged?{...state.draft,name:row.name,id:row.id}:row;
  if(unchanged){
    for(const key of ["event_policy","event_max_age_min","event_sources"]){
      if(JSON.stringify(row[key])!==state.originalEventForm[key])payload[key]=row[key];
    }
  }
  if(decisionEdit)
    payload.decision_rules=cloneRules(decisionEdit);
  if(typeof modulesOn==="function"&&modulesOn()){
    payload.execution_modules=readModules();
    delete payload.trade_direction;
  }else{
    delete payload.execution_modules;
    if(state.draft.execution_modules)delete payload.decay_action;
    if(typeof moduleEditorAvailable==="function"&&moduleEditorAvailable()){
      const direction=$("module-field-direction").value;
      if(direction==="both")delete payload.trade_direction;else payload.trade_direction=direction;
    }
  }
  return StrategyComponents.apply(withInputSources(state.performanceForm?applyProfileSettings(payload):payload));
}
function profileIssue(draft){
  if(state.sizing&&activeSizing().family==="score"&&activeSizing().key==="fixed"&&!(draft.custom_position?.fixed_notional_usdt>0))
    return {id:"fixed-order-notional",message:"请填写每笔名义金额，或切换到预测凯利。"};
  const invalid=moduleIssue(draft);if(invalid)return invalid;
  if(draft.decision_rules){
    const issue=ruleIssues(draft.decision_rules)[0];
    if(issue)return {id:"factor-step-3",message:issue};
  }
  if(draft.indicator_library?.length>24)return {id:"chart-strategy-note",message:"策略因子和依赖超过 24 个，请精简评分引用的输出。"};
  if(!draft.name?.trim())return {id:"p-name",message:"请填写策略名称。"};
  if(!/^[-A-Za-z0-9_]{1,48}$/.test(draft.id))return {id:"p-id",message:"策略 ID 需为 1–48 位字母、数字、下划线或连字符。"};
  if(draft.event_policy!=="off"&&!draft.event_sources?.length)return {id:"p-event_policy",message:"启用事件过滤时，至少选择一个事件数据源。"};
  const position=positionFor(draft);
  if(position){
    for(const [key,id] of Object.entries(positionFields)){
      if(key==="take_roe_pct"&&position.kelly?.mode==="forecast")continue;
      const field=$(id),value=position[key];
      if(!Number.isFinite(value)||value<Number(field.min)||value>Number(field.max)||(key==="leverage"&&!Number.isInteger(value))){
        return {id,message:field.parentElement.textContent.trim()+"须在 "+field.min+" 至 "+field.max+" 之间"+(key==="leverage"?"，以整数填写。":"。")};
      }
    }
  }
  return null;
}
