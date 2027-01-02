"use strict";

const strategyInterest=QuantExecution.marketGroup("strategy-aggregate",$("strategy-step-1").querySelector(".paper-choices"));
strategyInterest.box.after(strategyBackfill.box);
strategyBackfill.box.onchange=()=>{
  if(state.readOnly||state.profileBusy||!state.draft)return;
  state.dirty=true;
  a3Message("");
  formControls();
};
strategyInterest.box.onchange=()=>{
  if(state.readOnly||state.profileBusy||!state.draft)return;
  state.dirty=true;
  a3Message("");
  formControls();
  scheduleRuleFeed(0);
};

function signalParameters(){
  const defs=decisionEdit?.indicator_library||[];
  const spec=[["ut_trail",/^UTTRAIL\(\s*([\d.]+)\s*,\s*(\d+)\s*\)$/i],["ut_signal",/^UTCROSS\(\s*ut_trail\s*,\s*([01])\s*\)$/i],["hull_ma",/^HULL\(\s*(\d+)\s*\)$/i]];
  return spec.map(([key,re])=>defs.find(v=>v.id===key)?.expression.trim().match(re));
}
function syncSignalControls(){
  const [trail,cross,hull]=signalParameters(),ut=!!(trail&&cross);
  $("signal-parameters").hidden=!ut;
  $("hull-parameters").hidden=!hull;
  for(const [id,v] of [["ut-key",trail?.[1]],["ut-period",trail?.[2]],["ut-body",cross?.[1]],["hull-period",hull?.[1]]]){
    const visible=id==="hull-period"?!!hull:ut;
    $(id).disabled=!visible||state.readOnly||!!state.profileBusy;
    if(visible&&document.activeElement!==$(id))$(id).value=v;
  }
}
function syncSignalFormula(input){
  const defs=decisionEdit.indicator_library;
  const trend=input.id==="hull-period";
  if(all(trend?"#hull-period":"#signal-parameters input").some(n=>!n.validity.valid))return;
  const formulas=trend?{hull_ma:"HULL("+input.value+")"}:
    {ut_trail:"UTTRAIL("+$("ut-key").value+", "+$("ut-period").value+")",ut_signal:"UTCROSS(ut_trail, "+$("ut-body").value+")"};
  for(const d of defs)if(formulas[d.id]){
    d.expression=formulas[d.id];
    const field=$("factor-step-2").querySelector('[aria-label="行情公式 · '+d.id+'"]');
    if(field)field.value=d.expression;
  }
  scheduleRuleFeed();
}
function editProfile(profile,isNew=false) {
  showStrategyPicker(false);
  profile=legacyScore(profile);
  const changed=profile?.id!==state.draft?.id;
  if(changed){
    $("launch-mode").value="paper";
    $("history-capital").value=String(QuantExecution.needsInterest(profile?.rules)&&profile.rules.replay?.capital_usdt||10);
    refreshHistoryCapital();
    work.side="long";work.risk="size";work.sections.clear();
    for(const id of ["strategy-identity","entry-model","market-model","news-control","work-review"])$(id).open=false;
  }
  state.modelSource=profile;state.originalScoreForm=null;
  strategyBackfill.reset(profile);
  strategyInterest.draw("strategy",false,QuantExecution.strategyMarkets(profile),QuantExecution.needsInterest(QuantExecution.signalRule(profile)));
  if(QuantCalibration.mount(profile)){
    state.draft=structuredClone(profile);state.isNew=isNew;state.dirty=isNew;state.profileConflict=false;
    StrategyComponents.load(null);
    state.sizing=PositionSizing.create(profile);
    factorEdit=null;decisionEdit=null;
    $("p-id").value=profile.id;$("p-name").value=profile.name;
    $("activate-profile").disabled=true;
    txt("library-feedback","");a3Message("");
    syncProfiles();formControls();
    return;
  }
  if(profile&&!profile.rules&&typeof expandSharedMetrics==="function")profile=expandSharedMetrics(profile);
  state.draft=profile?{...profile}:null;state.isNew=isNew;state.dirty=isNew;state.profileConflict=false;
  state.sizing=PositionSizing.create(profile);
  loadSizingInputs(state.sizing,PositionSizing.resolve(state.sizing,state.sizing.route!=="native"));
  const margin=$("contract-margin-mode");
  margin.querySelector('[value="inherit"]').hidden=!!profile?.margin_mode||!profile?.id;
  margin.value=profile?.margin_mode||(profile?.id?"inherit":"isolated");
  loadPerformance(profile);
  buildModules(profile);txt("library-feedback","");
  if(profile?.execution_modules)configureContract(executionPlan(profile).contract);
  else if(profile?.rules)configureContract(profile.rules.contract);
  else if(!state.paperTargetEdited)configureContract(state.profiles?.paper_symbol||"ETH_USDT");
  selectFactorEditor(profile?.rules);
  renderLibraryAccount();
  if(profile?.rules){
    $("p-name").value=profile.name;$("p-id").value=profile.id;
    a3Message("");acceptIndicatorCatalog(state.profiles);
    syncProfiles();formControls();
    return;
  }
  editBoll(profile);
  buildSceneForms(profile);
  const models=editableScoreModels(profile,state.positionPreset);
  loadChartRoots(profile);
  acceptIndicatorCatalog(state.profiles);
  editDirectionScore(models.direction,models.regime,profile?.regime_config);
  for(const {key,id,scale} of executionFilterFields){
    const value=profile?.market_filters?.[key];
    $(id).value=value==null?"":marketFilterDisplay(value,scale);
  }
  for(const key of profileFields) {
    let val=profile?.[key];
    $("p-"+key).value=val??"";
  }
  delete $("event-sources").dataset.edited;
  for(const i of all("[data-news-source]"))i.checked=(profile?.event_sources||["Gate","CoinDesk","Federal Reserve"]).includes(i.dataset.newsSource);
  if(decisionEdit&&profile.score_directions&&profile.custom_position){
    const loaded=readDraft();
    state.originalScoreForm=scoreFormKey(loaded);
    state.originalEventForm=Object.fromEntries(["event_policy","event_max_age_min","event_sources"].map(k=>[k,JSON.stringify(loaded[k])]));
  }
  txt("profile-message",profile?.id==="baseline"?"基线为只读版本。可复制后调整规则。":"");
  syncProfiles();formControls();
}
function filterStrategyList(){
  const [group,key]=$("strategy-filter").value.split("/");
  for(const btn of all("#profile-list [data-route]"))btn.hidden=!!group&&btn.dataset[group]!==key;
}
$("strategy-filter").onchange=filterStrategyList;
function syncStrategyFilter(list){
  const select=$("strategy-filter"),previous=select.value;
  const saved=Array.from(list.querySelectorAll("[data-route]"));
  select.replaceChildren(new Option("全部策略",""));
  for(const [group,title] of [["route","按执行方式"],["method","按仓位算法"]]){
    const counts=new Map();
    for(const btn of saved){
      const key=btn.dataset[group];
      counts.set(key,(counts.get(key)||0)+1);
    }
    if(counts.size<2)continue;
    const section=el("optgroup");
    section.label=title;
    for(const [key,count] of counts){
      const label=group==="route"?PositionSizing.routes[key]||PositionSizing.families[key].title:PositionSizing.methods[key].title;
      section.append(new Option(label+" ("+count+")",group+"/"+key));
    }
    select.append(section);
  }
  select.hidden=select.options.length===1;
  if(Array.from(select.options).some(o=>o.value===previous))select.value=previous;
  filterStrategyList();
}
function syncProfiles(){
  const registry=state.profiles,list=$("profile-list");
  const listScroll=list.scrollTop;
  const focusedId=list.contains(document.activeElement)?document.activeElement.dataset.profileId:null;
  list.replaceChildren();
  if(!registry){list.append(el("p","正在读取策略…","empty"));return;}
  const selected=state.isNew?null:state.draft?.id;
  const aliases=registry.equivalent_profiles||{},library=profileChoices(registry,selected);
  const variants=$("profile-variants"),group=id=>Object.hasOwn(aliases,id)?aliases[id]:id;
  const allProfiles=libraryProfiles(registry),copies=allProfiles.filter(p=>group(p.id)===group(selected));
  variants.hidden=copies.length<2;
  variants.replaceChildren(...copies.map(p=>new Option("相同配置 · "+p.name+" · "+p.id,p.id)));
  if(selected)variants.value=selected;
  variants.onchange=()=>{
    const p=copies.find(v=>v.id===variants.value);
    if(p&&!state.profileBusy&&confirmSwitch())editProfile(p);
    else variants.value=selected;
  };
  const nameCounts=new Map();
  for(const p of library)nameCounts.set(p.name,(nameCounts.get(p.name)||0)+1);
  txt("strategy-count",String(library.length+(state.isNew&&state.draft?1:0)));
  txt("studio-revision","策略库 v"+registry.revision);
  if(!state.paperTargetEdited&&!factorEdit&&!modulesOn()){configureContract(registry.paper_symbol||"ETH_USDT");}
  renderTradingOverview();
  for(const p of library){
    const editing=state.draft?.id===p.id&&!state.isNew;
    const btn=el("button");btn.type="button";btn.dataset.profileId=p.id;btn.classList.toggle("selected",editing);
    btn.setAttribute("aria-controls","strategy-detail");
    btn.setAttribute("aria-pressed",String(editing));
    const running=selectedAccount()&&state.taskList?.tasks.some(r=>r.running&&r.profile_id===p.id);
    const status=running?"运行中":p.projection?(state.profiles?.component_status?.[p.id]?.realtime?"实时信号":"精细回测"):QuantCalibration.is(p)?"校准回测":p.id==="baseline"?"只读基线":positionFor(p)?"已保存":"待配置仓位";
    const edit=PositionSizing.create(p),method=PositionSizing.resolve(edit,edit.route!=="native");
    btn.dataset.route=edit.route==="native"?edit.family:edit.route;
    btn.dataset.method=method.key;
    const mode=[executionPlan(p)?.contract?.replace("_USDT","")||p.rules?.contract?.replace("_USDT",""),p.projection?"分仓预算":method.method.title].filter(Boolean).join(" · ");
    btn.classList.toggle("running",!!running);
    btn.append(el("span",p.name),el("small",[mode,status].filter(Boolean).join(" · ")));
    const count=allProfiles.filter(v=>group(v.id)===group(p.id)).length;
    if(count>1)btn.append(el("small","相同配置 · "+count+" 份"));
    if(nameCounts.get(p.name)>1)btn.append(el("small","ID "+p.id));
    btn.addEventListener("click",()=>{
      if(editing&&!state.profileConflict){showStrategyPicker(false);return;}
      if(state.profileBusy||!confirmSwitch())return;
      const step=strategyStep;
      editProfile(p);setStrategyStep(step);
      if(compactPicker.matches)$("choose-profile").focus({preventScroll:true});
    });
    list.append(btn);
    if(p.id===focusedId)btn.focus({preventScroll:true});
  }
  if(state.isNew&&state.draft){
    const draft=el("button",undefined,"selected");draft.type="button";draft.dataset.profileId=state.draft.id;
    draft.setAttribute("aria-pressed","true");draft.setAttribute("aria-controls","strategy-detail");
    const name=el("span",$("p-name").value.trim()||"新策略");name.id="profile-list-draft-name";
    draft.append(name,el("small","新策略 · 未保存"));list.prepend(draft);
    draft.onclick=()=>showStrategyPicker(false);
    if(draft.dataset.profileId===focusedId)draft.focus({preventScroll:true});
  }
  syncStrategyFilter(list);
  list.scrollTop=state.isNew?0:listScroll;
  QuantRun.catalog();
  renderPaperBinding();
  if(isRunView())window.renderTradingTerminal?.();
}
function renderPaperBinding(){
  const c=state.profiles,a=c?.active;
  txt("library-paper-name",a?.name||"读取策略…");
  txt("library-paper-id",a?"ID "+a.id+" · 版本 "+(c.active_revision??c.revision):"");
  txt("library-paper-target",c?.paper_symbol||"—");
  txt("paper-binding",a?"当前选择「"+a.name+"」 · "+c.paper_symbol+"。运行时使用回测快照。":"读取中…");
  renderLibraryAccount();
}
function renderLibraryAccount(){QuantRun.binding();}
function confirmSwitch(){
  return !state.dirty||window.confirm("放弃当前策略未保存的修改？");
}
function createDraft(source,name){
  editProfile({...source,id:"gq-"+Date.now().toString(36),name},true);
  setStrategyStep(1);
  $("strategy-identity").open=true;
  $("p-name").focus();$("p-name").select();
}
$("new-profile").addEventListener("click",()=>{
  if(!confirmSwitch())return;
  const id="gq-"+Date.now().toString(36);
  editProfile({id,name:"新策略",rules:newRules(),margin_mode:"isolated"},true);
  setStrategyStep(1);$("strategy-identity").open=true;$("p-name").select();
});
function copyStrategyDraft(profile){
  if(!profile||state.readOnly||state.profileBusy)return;
  const row=structuredClone(profile),name=Array.from(row.name.trim()||"策略").slice(0,60).join("")+" 副本";
  if(QuantCalibration.is(row)){
    const ids=new Set(libraryProfiles(state.profiles).map(p=>p.id));
    editProfile({...row,id:availableStrategyId(row.id,ids),name},true);
    $("cal-name").focus();return;
  }
  if(!row.rules){
    createDraft({...row,custom_position:row.custom_position||positionFor(row),demo_atr:null},name);
    return;
  }
  const ids=new Set(libraryProfiles(state.profiles).map(p=>p.id));
  ids.add(row.id);
  editProfile({...row,id:availableStrategyId(row.id,ids),name},true);
  setStrategyStep(1);
  $("strategy-identity").open=true;$("p-name").focus();$("p-name").select();
}
$("copy-profile").addEventListener("click",()=>{
  if(!state.draft)return;
  try{
    const draft=state.draft.rules?(state.dirty?validatedFactor({requireDataset:false}):getStored(state.draft.id)||state.draft):readDraft();
    copyStrategyDraft(draft);
  }catch(error){a3Message(error.message,true);}
});
$("profile-form").addEventListener("input",e=>{
  if(QuantCalibration.is(state.draft)){
    if(!e.target.dataset.calKey||state.profileBusy)return;
    if(e.target.id==="cal-name")$("p-name").value=e.target.value;
    if(e.target.id==="cal-id")$("p-id").value=e.target.value;
    state.dirty=true;a3Message("");formControls();return;
  }
  if(e.target.hasAttribute("data-news-source"))$("event-sources").dataset.edited="true";
  if(e.target.id==="demo-multiple")$("stage-atr").value=e.target.value;
  if(e.target.id==="kelly-reward-risk")$("stage-reward").value=e.target.value;
  if(e.target.id==="execution-family"||e.target.id==="sizing-method"){changeSizing(e.target);return;}
  if(factorEdit&&e.target.id==="stage-leverage"){
    StrategyComponents.leverage(e.target.valueAsNumber);
  }
  if(factorEdit&&e.target.closest('#strategy-step-4,#cmp-stage-cost,#cmp-direction-scores,#cmp-regime-scores,#cmp-score-volatility')){
    scheduleEstimate();
  }
  if(e.target.matches("[data-module-key],#stage-controls input,#stage-controls select,#formula-scene")){
    setModuleMode();return;
  }
  if(e.target.id==="stage-period"){changeStagePeriod();return;}
  if(e.target.id==="stage-reference")e.target.dataset.edited="true";
  if(e.target.closest("#signal-parameters,#hull-parameters"))syncSignalFormula(e.target);
  if(e.target.id==="paper-symbol"){
    $("event-results")?.replaceChildren();
    state.paperTargetEdited=true;
    if(factorEdit)factorEdit.contract=e.target.value;
    if(!$("stage-reference").dataset.edited)$("stage-reference").value=stageReference();
    scheduleRuleFeed(0);
  }
  if(e.target.id==="p-name"&&state.isNew)txt("profile-list-draft-name",e.target.value.trim()||"新策略");
  if(e.target.dataset.editorOnly)return;
  if(state.draft?.rules){
    if(!state.profileBusy){state.dirty=true;a3Message("");formControls();}
    return;
  }
  if(e.target.id==="draft-atr-route"){updateDraftAtrPreview();return;}
  if(e.target.id==="paper-symbol"){
    if(modulesOn()&&e.target.id==="paper-symbol"){state.dirty=true;formControls();return;}
    state.paperTargetEdited=true;$("paper-symbol").setCustomValidity("");renderStrategySummary();syncDraftSizing();txt("profile-message",envLabel(rt.mode)+"的任务设置尚未提交。");return;
  }
  if(!state.profileConflict&&!state.profileBusy)txt("profile-message","");
  state.dirty=true;formControls();
});
// The account list may arrive before the catalog. Overview launches and
// workspace initialization share a single read for this signed-in user.
let catalogFlight;
function fetchProfiles(){
  const key=JSON.stringify([QuantDesk.workspace(),state.user?.id]);
  if(catalogFlight?.key===key)return catalogFlight.promise;
  const flight={key,promise:loadProfiles(key)};
  catalogFlight=flight;
  const release=()=>{if(catalogFlight===flight)catalogFlight=null;};
  flight.promise.then(release,release);
  return flight.promise;
}
async function loadProfiles(key){
  const previous=state.profiles;
  const loaded=await api("/api/profiles");
  if(leavingWorkspace||key!==JSON.stringify([QuantDesk.workspace(),state.user?.id]))return;
  if(!Array.isArray(loaded.profiles)||!loaded.active)throw new Error("服务端尚未提供策略注册表");
  if(state.profileBusy||(previous!==state.profiles&&loaded.revision<state.profiles.revision))return;
  state.eventFeatures=loaded.event_features;
  state.comboEditor=loaded.combo_editor;
  state.factorExecution=loaded.factor_execution===true;
  state.factorLaunchSync=loaded.factor_launch_sync===true;
  state.factorPercentageBudget=loaded.factor_percentage_budget===true;
  state.factorRead=loaded.factor_read_supported===true;
  state.a3Writes=loaded.factor_write_supported===true;
  state.positionPreset=loaded.multifactor_preset;
  state.marketFilterDefaults=loaded.market_filter_defaults;
  state.performanceDefaults=loaded.performance_risk_defaults;
  if(state.draft&&state.profiles?.revision===loaded.revision&&
     JSON.stringify(state.profiles.local_profiles)===JSON.stringify(loaded.local_profiles)){
    const changed=JSON.stringify(state.profiles.source_training)!==JSON.stringify(loaded.source_training)
      ||JSON.stringify(state.profiles.component_sources)!==JSON.stringify(loaded.component_sources);
    state.profiles.component_sources=loaded.component_sources;
    state.profiles.source_training=loaded.source_training;
    state.profiles.component_status=loaded.component_status;
    StrategyComponents.status(changed);formControls();return;
  }
  state.profiles=loaded;
  acceptIndicatorCatalog(loaded);
  if(!state.draft){
    const library=libraryProfiles(loaded),resume=takeDeskView();
    const id=state.requestedStrategy||resume?.id;
    const selected=library.find(p=>p.id===id);
    editProfile(selected||library[0]);
    if(selected)setStrategyStep(state.requestedStrategy?1:resume.step);
    if(state.requestedStrategy&&!selected)txt("library-feedback","当前工作区未找到该策略，请核对登录账号。");
    state.requestedStrategy=null;
  }
  else if(!state.dirty){
    const latest=libraryProfiles(loaded).find(p=>p.id===state.draft.id)||libraryProfiles(loaded)[0];
    if(sameProfileVersion(state.draft,latest)){syncProfiles();formControls();}
    else editProfile(latest);
  }else {
    const stored=getLibraryProfile(state.draft.id);
    if(!state.isNew&&!sameProfileVersion(stored,state.modelSource||state.draft)){
      state.profileConflict=true;txt("profile-message","服务端已修改此策略。可将当前编辑内容复制为新策略，或重新选择已保存版本。");
    }
    syncProfiles();formControls();
  }
}
function refreshLibrary(){
  if(!state.profiles||state.profileBusy||state.libraryFlight)return;
  state.libraryFlight=fetchProfiles().catch(error=>notice("策略库刷新失败 · "+error.message)).finally(()=>{state.libraryFlight=null;});
}
function confirmStrategyRemoval(message){
  const dialog=$("remove-strategy");
  if(dialog.open)return false;
  txt("remove-strategy-detail",message);
  dialog.returnValue="";
  $("remove-strategy-cancel").onclick=()=>dialog.close("cancel");
  $("remove-strategy-accept").onclick=()=>dialog.close("remove");
  const cancel=()=>{if(dialog.open)dialog.close("cancel");};
  window.addEventListener("qx:leaving-session",cancel);
  window.addEventListener("hashchange",cancel);
  dialog.showModal();
  return new Promise(resolve=>dialog.addEventListener("close",()=>{
    window.removeEventListener("qx:leaving-session",cancel);
    window.removeEventListener("hashchange",cancel);
    txt("remove-strategy-detail","");
    resolve(dialog.returnValue==="remove");
  },{once:true}));
}
$("delete-profile").addEventListener("click",async()=>{
  renderDeleteControl();
  if($("delete-profile").disabled)return;
  const target=getLibraryProfile(state.draft.id),revision=state.profiles.revision;
  const index=libraryProfiles(state.profiles).findIndex(p=>p.id===target.id);
  const discard=state.dirty?"\n此策略尚未保存的修改也将丢弃。":"";
  const switching=state.profiles.active?.id===target.id;
  const next=switching&&getStored(state.profiles.next_default);
  const noticeText=next?"\n默认策略将切换为「"+next.name+"」，不会启动交易。":"";
  const workspace=QuantDesk.workspace(),owner=state.user?.id,dirty=!!state.dirty;
  if(!await confirmStrategyRemoval("「"+target.name+"」\nID "+target.id+" · 策略库 v"+revision+noticeText+discard))return;
  if(leavingWorkspace||workspace!==QuantDesk.workspace()||owner!==state.user?.id)return;
  renderDeleteControl();
  if($("delete-profile").disabled||state.profiles?.revision!==revision||
     state.draft?.id!==target.id||dirty!==!!state.dirty||!sameProfileVersion(target,getLibraryProfile(target.id))){
    txt("library-feedback","策略库或当前选择已变化，未删除策略。请重新核对。");
    return;
  }
  state.profileBusy=true;formControls();txt("library-feedback","正在删除「"+target.name+"」…");
  let error;
  try{
    const body={id:target.id,revision};
    const registry=await (target.rules&&!state.factorExecution?writeA3("delete",body):api("/api/profiles/delete",body));
    if(!Array.isArray(registry.profiles)||libraryProfiles(registry).some(p=>p.id===target.id))throw new Error("未收到策略删除回执，请刷新策略库。");
    state.profiles=registry;
    const profiles=libraryProfiles(registry);
    const selected=switching&&profiles.find(p=>p.id===registry.active?.id);
    editProfile(selected||profiles[Math.min(index,profiles.length-1)]||null);
    setStrategyStep(1);
    txt("library-feedback","已从策略库删除「"+target.name+"」。");
    (compactPicker.matches?$("choose-profile"):$("profile-list").querySelector("button.selected"))?.focus({preventScroll:true});
  }catch(e){error=e;}
  finally{state.profileBusy=false;formControls();}
  if(error){
    if(error.status===409){try{await fetchProfiles();}catch(refreshError){notice(refreshError.message);}}
    txt("library-feedback","删除「"+target.name+"」失败 · "+error.message);
  }
});
$("profile-form").addEventListener("submit",async(e)=>{
  e.preventDefault();
  if($("save-profile").disabled||state.profileBusy||!state.profiles||state.profileConflict)return;
  let draft;
  // Saving an imported strategy preserves its data reference. Execution still requires a local match.
  try{draft=state.draft?.rules?validatedFactor({requireDataset:false}):readDraft();}catch(error){a3Message(error.message,true);return;}
  const issue=!draft.rules&&editingIssue(draft);if(issue){showEditingIssue(issue);return;}
  if(state.isNew&&getLibraryProfile(draft.id)){showEditingIssue({node:$(QuantCalibration.is(draft)?"cal-id":"p-id"),message:"该策略 ID 已存在，请更换 ID。"});return;}
  if(!confirmExecutionChange())return;
  state.profileBusy=true;formControls();
  try{
    const saved=await saveConfigured(draft);
    if(QuantCalibration.is(saved)){a3Message("已保存校准回测版本。");return;}
    setStrategyStep(strategySteps.length,true);
    txt("profile-message",saved.id!==draft.id?"分仓副本已保存，原模拟策略及绑定保持不变。":draft.demo_atr?"历史策略已保存，不支持实盘。":"策略与仓位参数已保存。可在此核对合约和回测设置。");
  }catch(error){txt("profile-message",error.message);}
  finally{state.profileBusy=false;formControls();}
});
$("activate-profile").onclick=async()=>{
  if(state.readOnly||state.profileBusy||!state.draft||$("activate-profile").disabled||state.profileConflict)return;
  const environment=$("launch-mode").value;
  const modified=state.dirty||state.isNew;
  let draft;
  try{draft=modified?(state.draft.rules?validatedFactor():readDraft()):state.draft;}catch(error){a3Message(error.message,true);return;}
  if(!draft.projection&&!positionFor(draft)){txt("profile-message","请先保存自定义仓位及止盈。");setStrategyStep(4,true);return;}
  const paperSymbol=draft.projection?.context.contract||recognizedSymbol($("paper-symbol"));if(!paperSymbol){txt("profile-message","请选择可用的运行合约。");return;}
  if(modified){
    const issue=!draft.rules&&editingIssue(draft);if(issue){showEditingIssue(issue);return;}
    if(state.isNew&&getLibraryProfile(draft.id)){showEditingIssue({node:$(QuantCalibration.is(draft)?"cal-id":"p-id"),message:"该策略 ID 已存在，请更换 ID 后再启用。"});return;}
  }
  if(modified&&!confirmExecutionChange())return;
  state.profileBusy=true;formControls();
  txt("profile-message","正在选择策略…");
  try{
    const body=modified?sizingSubmission(draft):{revision:state.profiles.revision};
    const id=body.profile?.id||draft.id;
    if(modified||state.profiles.active?.id!==id||state.profiles.paper_symbol!==paperSymbol){
      state.profiles=await api("/api/profiles/activate",{...body,id,paper_symbol:paperSymbol});
      state.paperTargetEdited=false;
      editProfile(getLibraryProfile(id));
    }
    renderPaperBinding();
    await QuantLaunch.configure(id,environment,paperSymbol);
    txt("profile-message","请核对所选策略、交易账户和运行参数。");
  }catch(error){txt("profile-message",error.message);}
  finally{state.profileBusy=false;formControls();}
};
