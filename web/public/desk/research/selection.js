"use strict";

function option(select,value,label){
  const o=node("option",label);o.value=value;select.append(o);
}
async function api(path,body){
  const headers={Accept:"application/json"};
  if(path!=="/api/session"&&state.session?.csrf)headers["X-CSRF-Token"]=state.session.csrf;
  // Submission returns a durable job id. Only report and range reads may be large.
  const wait=path==="/api/range"||path.startsWith("/api/job?")||path.startsWith("/api/follow?")?120000:
    path==="/api/backtest"?30000:16000;
  const options={headers,credentials:"same-origin",cache:"no-store",signal:AbortSignal.timeout(wait)};
  if(body!==undefined){
    options.method="POST";headers["Content-Type"]="application/json";options.body=JSON.stringify(body);
  }
  let response;
  try{response=await QuantDesk.request(path,options);}
  catch{throw Object.assign(new Error("回测服务暂时无法连接。"),{temporary:true});}
  const data=await response.json();
  if(!response.ok){
    const error=new Error(data.error||"回测请求失败（HTTP "+response.status+"）");
    error.status=response.status;throw error;
  }
  return data;
}
function syncButtons(){
  const write=state.session?.can_write===true;
  const restricted=!canFollow(profile());
  ResearchFollows.button(write,restricted);
  $("recent-live").hidden=restricted;
  $("reset-dates").hidden=!restricted;
  const localRun=job=>active(job)&&!job.external;
  const running=localRun(state.job);
  $("submit").disabled=!write||state.busy||running||!$("profile").value;
  $("fresh").disabled=$("submit").disabled;
  $("cancel").hidden=!write||!localRun(state.job)||state.job.cancellable!==true;
  $("cancel").disabled=state.busy;
}
function stopPolling(){
  ResearchProgress.clear();
  clearTimeout(state.timer);state.timer=0;state.selection++;
}
function blankViewer(){
  ResearchHistory.hide();
  state.toolbar?.cancel();
  state.toolbar?.summary(null);
  stopPolling();state.selected=null;state.job=null;$("status").textContent="待运行";
  $("report-tabs").hidden=$("report-orders").hidden=true;
  state.orders?.attach(null);
  reportStart();
  $("fresh").hidden=true;syncButtons();
}
function resetWorkspace(){
  ResearchHistory.reset();
  state.snapshot=null;
  ResearchFollows.reset();
  state.toolbar?.reset();
  state.scope++;state.listRequest++;state.profiles=[];state.componentSources=[];state.revision=null;state.draft=null;state.jobs=[];state.busy=false;state.savedEntry=null;
  state.moreJobs=state.listing=state.initialized=false;
  $("chart-sync-note").textContent="";
  $("history-query").value=$("history-status").value="";
  $("history-count").textContent="";$("more-jobs").hidden=true;
  state.freeSymbol="ETH_USDT";$("symbol").readOnly=false;$("symbol").value=state.freeSymbol;$("symbol-lock").hidden=true;
  defaultDates(null);$("date-range").textContent="";$("hint").textContent="";
  if(state.draftListener){window.removeEventListener("message",state.draftListener);state.draftListener=null;}
  $("profile").replaceChildren();$("history").replaceChildren();syncResearchWinRate(true);blankViewer();
}
async function session(){
  const info=await api("/api/session");
  if(!info.authenticated){location.replace("/#login/backtest");return info;}
  if(state.session&&(state.session.authenticated!==info.authenticated||state.session.user?.id!==info.user?.id))resetWorkspace();
  state.session=info;
  workspaceLinks(info);
  showSection();
  if(info.can_write){$("message").textContent="";}
  else{
    const link=node("a","登录工作台","text-link"),origin=deskOrigin();
    if(origin)link.href=origin+"/#login/backtest";
    $("message").replaceChildren(link,"后即可查看策略和回测记录。");
  }
  syncButtons();
  return info;
}
async function read(path){
  const before=state.scope,token=state.session?.csrf;
  try{return await api(path);}
  catch(error){
    if(![401,403].includes(error.status))throw error;
    const info=await session();
    if(before===state.scope&&token!==info.csrf&&info.authenticated)return api(path);
    throw error;
  }
}
function profile(){
  if($("profile").value===SNAPSHOT)return state.snapshot?.profile;
  return $("profile").value===DRAFT?state.draft:state.profiles.find(p=>p.id===$("profile").value);
}
function catalogProfiles(catalog){
  // A legacy A3 may also have a converted formula snapshot. Prefer the
  // executable recipe and keep the ID stable across catalog refreshes.
  const byId=new Map();
  for(const key of ["factor_profiles","managed_profiles","a3_profiles","profiles"]){
    for(const p of catalog[key]||[])if(p?.id&&p.id!=="baseline"&&!catalog.archive_only?.includes(p.id)&&!p.demo_atr&&!byId.has(p.id))byId.set(p.id,p);
  }
  return [...byId.values()];
}
function strategyType(p){
  if(p?.projection)return "因子策略";
  if(p?.execution_modules?.calibrated)return "校准回测";
  if(p?.execution_modules||p?.a1_full)return "分仓模块";
  if(p?.rules||p?.a3)return "因子策略";
  return "";
}
function contractFor(p){
  return strategyType(p)?p.projection?.context?.contract||p.execution_modules?.context?.contract||p.rules?.contract||
    p.a1_full?.contract||p.a3?.contract||"ETH_USDT":null;
}
function syncContract(p){
  const symbol=$("symbol"),contract=contractFor(p);
  if(contract&&!symbol.readOnly)state.freeSymbol=symbol.value;
  if(!contract&&symbol.readOnly)symbol.value=state.freeSymbol;
  symbol.readOnly=!!contract;$("symbol-lock").hidden=!contract;
  if(contract)symbol.value=contract;
}
function calibrated(p){
  return p?.execution_modules?!p.execution_modules.context:!!p?.a1_full&&p.a1_full.version!==3;
}
function archiveRequired(p){
  return !!p&&!pinnedProfile()&&!!state.archiveOnly?.includes(p.id);
}
function canFollow(p){
  return QuantDesk.network()!=="archive"&&!!p&&!p.demo_atr&&!calibrated(p)&&!p.projection&&!frozenSource(p)&&!archiveRequired(p);
}
function selectedStart(){return utcSeconds(instant("start"));}
function defaultDates(p){
  state.customDates=false;
  state.followLatest=false;
  state.tail=canFollow(p)?{days:7}:null;
  const end=frozenSource(p)?Math.min(frozenSource(p).until,Math.floor(Date.now()/1000)):calibrated(p)?Math.min(lastClose(),a1Until):archiveRequired(p)?archiveCutoff():lastClose();
  const from=frozenSource(p)?.start??Math.max(earliestStart(p),end-7*86400);
  setInstant("start",utcInstant(from));
  setInstant("end",utcInstant(end));
}
function manualDates(){
  state.tail=null;
  state.followLatest=false;
  state.customDates=true;
}
function syncWindow(end=lastClose()){
  if(!state.tail||!canFollow(profile()))return;
  const start=presetStart({dataset:state.tail},end);
  if(selectedStart()!==start)setInstant("start",utcInstant(start));
  if(utcSeconds(instant("end"))!==end)setInstant("end",utcInstant(end));
}
// Reselecting a venue or sample can hide the seconds fields. Snap the
// two endpoints to the new close grid only on that explicit change.
// Keep manual date entry untouched and do not request a future close.
function alignPublicPeriod(){
  const p=profile();
  if(state.tail||frozenSource(p)||(!externalHistory(p)&&QuantDesk.network()!=="mainnet"))return;
  const grid=closeStep(),start=selectedStart(),end=utcSeconds(instant("end"));
  if(!Number.isSafeInteger(start)||!Number.isSafeInteger(end)||end<=start||!(start%grid||end%grid))return;
  const left=Math.floor(start/grid)*grid,right=Math.floor(end/grid)*grid;
  if(left<earliestStart(p)||right<=left)return;
  setInstant("start",utcInstant(left));setInstant("end",utcInstant(right));
}
function checkDates(p){
  const start=$("start"),end=$("end"),today=beijingTime(Date.now()/1000).slice(0,10),fixed=calibrated(p);
  const live=!!state.tail&&canFollow(p);
  $("end-field").dataset.auto=String(live);
  $("end-field").title=live?"运行时从最新收盘回溯，修改任一日期或时间可固定区间":
    archiveRequired(p)?"此策略需要整月逐笔成交归档，结束时间最晚为 "+beijingTime(archiveCutoff())+" 北京时间":"结束时间（北京时间），不含该时刻";
  if(live&&!state.selected)syncWindow();
  const min=beijingTime(earliestStart(p)).slice(0,10),max=frozenSource(p)?beijingTime(frozenSource(p).until).slice(0,10):fixed&&today>"2027-01-01"?"2027-01-01":today;
  // Rewriting native date bounds resets partially typed date segments.
  for(const field of [start,end]){
    if(field.min!==min)field.min=min;
    if(field.max!==max)field.max=max;
  }
  const a=selectedStart(),b=utcSeconds(instant("end"));
  const grid=closeStep(),minutes=Math.floor((b-a)/60);
  $("strategy-fields").dataset.seconds=String(grid%60!==0);
  for(const key of ["start-clock","end-clock"])$(key).step=grid%60===0?"60":grid===10?"10":"1";
  const incomplete=key=>!$(key).value||($(key+"-clock").required&&!$(key+"-clock").value);
  let issue="";
  if(p?.projection&&!componentSource(p))issue="当前工作区没有此策略绑定的行情源。";
  else if(incomplete("start")||!live&&incomplete("end")||!Number.isSafeInteger(a)||!Number.isSafeInteger(b))
    issue="请选择完整的起止时间。";
  else if(frozenSource(p)&&(a<frozenSource(p).start||b>frozenSource(p).until))
    issue=sourceTitle(p)+"仅覆盖 "+beijingTime(frozenSource(p).start)+" 至 "+beijingTime(frozenSource(p).until)+" 北京时间。";
  else if((frozenSource(p)||externalHistory(p)||!QuantDesk.archive())&&(a%grid||b%grid))
    issue="起止时间须与 "+grid+" 秒采样周期对齐。";
  else if(!p?.projection&&!frozenSource(p)&&!externalHistory(p)&&QuantDesk.archive()&&(a<archiveStart()||b>lastClose()||a%QuantDesk.archive().interval_secs||b%QuantDesk.archive().interval_secs))
    issue="请在所选归档区间内按 "+QuantDesk.archive().interval_secs+" 秒周期对齐时间。";
  else if(a<earliestStart(p)||fixed&&(a>=a1Until||b>a1Until))
    issue=fixed?"校准模型有效区间为北京时间 2026-11-01 08:00 至 2027-01-01 08:00。":"起点须在北京时间 "+beijingTime(earliestStart(p))+" 或之后。";
  else if(live&&fixed&&a+20>Math.floor((Date.now()/1000-5)/10)*10)
    issue="至少需要两根已收盘的 10 秒行情，请选择更早的起点。";
  else if((!live||!fixed)&&b-a<grid)issue="结束时间须晚于起点，至少间隔一个采样周期。";
  else if(!live&&b>Date.now()/1000)issue="请选择已收盘的时刻，或在日历中恢复最新区间。";
  const duration=[Math.floor(minutes/1440)+" 天",Math.floor(minutes%1440/60)+" 小时",minutes%60+" 分钟",(b-a)%60+" 秒"]
    .filter(v=>!v.startsWith("0 ")).join(" ");
  const label=$("date-range");
  label.dataset.invalid=String(!!issue);
  label.textContent=issue||(live?"最近 "+duration+" · "+(state.followLatest?"按收盘自动回测":"运行时对齐最新收盘"):
    "共 "+duration+" · 北京时间 · 不含结束时刻");
  return issue;
}
function archiveStart(){
  const a=QuantDesk.archive();
  return a?Math.ceil((a.from-a.interval_secs)/60)*60:0;
}
function earliestStart(p){
  if(frozenSource(p))return frozenSource(p).start;
  if(externalHistory(p)){
    const data=componentSource(p),limits=data?.public_history;
    return limits?.[researchExchange()]??limits?.default??data?.start??1514764800;
  }
  if(QuantDesk.archive())return archiveStart();
  return calibrated(p)?a1First:earliestDate();
}
function periodEnd(p,live){
  if(!live)return utcSeconds(instant("end"));
  return calibrated(p)?Math.min(lastClose(),a1Until):lastClose();
}
function presetStart(button,until){
  if(button.dataset.all)return earliestStart(profile());
  if(button.dataset.modelStart)return a1First;
  // Calendar years and leap days follow the displayed calendar.
  const start=new Date((until+beijingOffset)*1000);
  if(button.dataset.years){
    const month=start.getUTCMonth();
    start.setUTCFullYear(start.getUTCFullYear()-Number(button.dataset.years));
    if(start.getUTCMonth()!==month)start.setUTCDate(0);
  }else start.setUTCSeconds(start.getUTCSeconds()-Number(button.dataset.seconds||button.dataset.minutes*60||button.dataset.days*86400));
  return start.getTime()/1000-beijingOffset;
}
function syncPeriodMenu(){
  const p=profile(),fixed=calibrated(p),live=!!state.tail&&canFollow(p);
  const until=periodEnd(p,live),min=earliestStart(p),selected=live?presetStart({dataset:state.tail},until):selectedStart();
  const latest=frozenSource(p)?.until??(fixed?Math.min(lastClose(),a1Until):archiveRequired(p)?archiveCutoff():lastClose());
  const validEnd=Number.isFinite(until)&&until>min&&until<=latest;
  const note=$("bt-period-bounds");
  note.textContent=frozenSource(p)?sourceTitle(p)+" · "+beijingTime(min)+" 至 "+beijingTime(latest)+" 北京时间":fixed?"当前 A1 校准范围 "+beijingTime(min)+" 至 "+beijingTime(a1Until)+"。只能选已收盘的行情。":
    archiveRequired(p)?"逐笔归档截至 "+beijingTime(latest)+"。":
    "全部历史从所选行情和策略共同可用的起点开始。长区间分段读取，保留原采样周期。";
  const data=componentSource(p);
  if(data?.public_history&&externalHistory(p)){
    note.textContent="优先读取 "+QuantDesk.platform(researchExchange())+" 公开行情。跨平台补齐 · "+QuantExecution.backfillLabel(p.backfill_exchanges)+"，报告列出实际来源。";
    if(p.components?.price?.kind==="ensemble")note.textContent+=beijingTime(data.start)+" 前的模型按周用当时已收盘行情训练，结果标为估算。";
  }
  const modules=p?.execution_modules;
  if(modules?.context&&modules.market?.filter==="basis"){
    note.textContent+=" 联动参照为 "+modules.context.reference+"，需要同一交易所的两组合约与现货行情。示例行情使用合成价格，单合约归档无法回测。";
  }
  if(!validEnd)note.textContent+=" 请先调整结束时间。";

  for(const button of $("bt-period-presets").children){
    const start=presetStart(button,until);
    const model=!!button.dataset.modelStart;
    button.hidden=model?!fixed:fixed&&(!!button.dataset.all||start<min);
    button.disabled=!validEnd||start<min||start>=until;
    button.setAttribute("aria-pressed",String(!button.disabled&&selected===start));
    button.title=button.disabled?"此区间超出当前可选范围":button.dataset.all?"查找最早可用时间并回测至所选结束时间":beijingTime(start)+" → "+beijingTime(until)+" 北京时间";
  }
}
async function selectAllHistory(button){
  const scope=state.scope,source=QuantDesk.selected(),note=$("bt-period-bounds");
  button.disabled=true;
  try{
    const query=backtestBody(false,true);
    note.textContent="正在核对合约、数据源和采样周期的可用范围…";
    const bounds=await api("/api/range",query);
    // Ignore an answer received after another edit, menu close or account change.
    if(scope!==state.scope||$("bt-period-menu").hidden||QuantDesk.selected()!==source||
      JSON.stringify(query)!==JSON.stringify(backtestBody(false,true,false)))return;
    const expected=query.trade_archive?bounds.trade_archive===query.trade_archive:profile()?.projection?/^derived-[a-f0-9]{64}$/.test(bounds.source):bounds.source===(frozenSource(profile())?"calibrated":query.signal_source?"public":source);
    if(!expected||bounds.symbol!==query.symbol||bounds.exchange!==query.exchange||
      !(utcSeconds(bounds.start)<utcSeconds(bounds.end)&&utcSeconds(bounds.end)<=utcSeconds(query.end)))
      throw Error("回测区间与所选行情不一致，请重新选择。");
    state.followLatest=false;
    setInstant("start",bounds.start);
    setInstant("end",bounds.end);
    manualDates();updateHint();
    $("chart-sync-note").textContent="全部历史 · "+displayTime(bounds.start)+" → "+displayTime(bounds.end)+" 北京时间";
    state.toolbar?.schedule({immediate:true});
  }catch(error){
    if(scope===state.scope)note.textContent=error.message;
  }finally{button.disabled=false;}
}
function adjustDays(button){
  const p=profile(),live=!!state.tail&&canFollow(p);
  if(!live&&(!$("end").reportValidity()||$("end-clock").required&&!$("end-clock").reportValidity()))return false;
  const until=periodEnd(p,live),start=presetStart(button,until);
  if(!Number.isFinite(start)||start<earliestStart(p)||start>=until||button.dataset.modelStart&&!calibrated(p))return false;
  $("chart-sync-note").textContent="";
  setInstant("start",utcInstant(start));
  if(live){
    state.tail={...button.dataset};state.customDates=true;syncWindow(until);
  }else manualDates();
  updateHint();
  return true;
}
function researchSizingLabel(p,compact=false){
  if(p?.projection)return p.projection.allocation?.principal?QuantPrincipal.label(p.projection):"精细分仓";
  if(p?.execution_modules?.calibrated)return "校准分仓";
  const policy=(p?.execution_modules||p?.a1_full||p?.rules||p?.custom_position)?.sizing;
  if(!policy)return "";
  const names={kelly:"预测凯利",fixed:"固定名义金额",margin:"可用保证金比例",ratio:"固定比例",
    expression:"比例公式",principal:"本金保证金公式",equity:"权益保证金公式",lot_formula:"张数公式",notional_formula:"名义金额公式",loss:"单笔亏损预算",settled:"结算凯利"};
  const title=names[policy.method]||"自定义仓位";
  if(compact)return title;
  const detail={
    kelly:()=>(policy.min_trades!=null?"历史样本 · 至少 "+policy.min_trades+" 笔":
      "预测净胜率 "+percent(policy.win_rate_pct)+" · 净盈亏比 "+number(policy.reward_risk,6))+" · 系数 "+percent(policy.fraction*100),
    fixed:()=>number(policy.notional_usdt,8)+" USDT",margin:()=>percent(policy.pct),ratio:()=>percent(policy.pct),
    expression:()=>policy.expression,loss:()=>percent(policy.max_loss_pct),
    settled:()=>"至少 "+policy.min_trades+" 笔 · 系数 "+percent(policy.fraction*100)
  };
  return Object.hasOwn(detail,policy.method)?title+" · "+detail[policy.method]():title;
}
function syncResearchWinRate(reset=false){
  const p=profile(),kelly=p?.custom_position?.kelly,field=$("research-win-rate");
  const visible=!strategyType(p)&&!p?.custom_position?.sizing&&!p?.custom_position?.fixed_notional_usdt&&kelly?.mode==="forecast";
  $("research-win-rate-field").hidden=!visible;field.disabled=!visible;
  const source=JSON.stringify([$("profile").value,p?.id,kelly?.win_rate_pct??null]);
  if(reset||field.dataset.source!==source){
    field.value=kelly?.win_rate_pct==null?"":String(kelly.win_rate_pct);
    field.dataset.source=source;
  }
}
function researchProfile(p){
  if(strategyType(p)||p?.custom_position?.sizing||p?.custom_position?.kelly?.mode!=="forecast"||p.custom_position.fixed_notional_usdt)return p;
  const field=$("research-win-rate"),value=field.value===""?null:Number(field.value);
  if(field.validity?.badInput||value!==null&&(!Number.isFinite(value)||value<0||value>100))
    throw new Error("自定义净胜率可留空，或填 0 至 100 之间的百分比。");
  if((p.custom_position.kelly.win_rate_pct??null)===value)return p;
  const kelly={...p.custom_position.kelly};
  if(value===null)delete kelly.win_rate_pct;
  else kelly.win_rate_pct=value;
  return {...p,custom_position:{...p.custom_position,kelly}};
}
function preferredResearchProfile(activeId){
  const archive=QuantDesk.archive();
  if(archive){
    const id=archive.instrument.symbol;
    const matching=state.profiles.filter(p=>contractFor(p)===id);
    if(matching.length)return (matching.find(p=>p.id===activeId)||matching[0]).id;
    return state.profiles.find(p=>!contractFor(p))?.id||activeId;
  }
  // A research selection never changes the strategy running on the desk.
  const userId=state.session?.user?.id;
  if(userId){
    try{
      const selected=localStorage.getItem("research-profile:"+userId);
      if(state.profiles.some(p=>p.id===selected))return selected;
    }catch{}
  }
  // On first use, prefer the desk strategy when it can run through today.
  // Old job summaries only carry names, so never infer an ambiguous match.
  if(state.archiveOnly?.includes(activeId)){
    for(const job of state.jobs){
      const matches=state.profiles.filter(p=>p.name===job.name);
      if(matches.length===1&&canFollow(matches[0]))return matches[0].id;
    }
  }
  return activeId;
}
function renderProfiles(preferred){
  const select=$("profile"),was=select.value;
  select.replaceChildren();
  if(state.draft)option(select,DRAFT,"当前草稿 · "+state.draft.name);
  if(state.snapshot)option(select,SNAPSHOT,state.snapshot.label);
  const desired=was||new URLSearchParams(location.search).get("profile")||preferred;
  const visible=QuantDesk.uniqueProfiles(state.profiles,state.equivalents,desired);
  for(const p of visible){
    const type=strategyType(p);
    const archive=state.archiveOnly?.includes(p.id);
    option(select,p.id,type?type+" · "+p.name:p.name+(archive?" · 仅历史":""));
  }
  if([...select.options].some(o=>o.value===was))select.value=was;
  else if(state.draft)select.value=DRAFT;
  else if(desired&&visible.some(p=>p.id===desired))select.value=desired;
  else select.value=visible[0]?.id||"";
  if(!state.customDates&&select.value!==was)defaultDates(profile());
  syncContract(profile());syncResearchWinRate();
  syncButtons();
}
function validDraftMessage(event,opener,origin){
  const d=event.data,p=d?.profile;
  return !!opener&&event.source===opener&&event.origin===origin&&d?.type==="gatequant.research.draft"&&
    p&&typeof p==="object"&&!Array.isArray(p)&&typeof p.name==="string"&&typeof p.id==="string"&&
    /^[A-Za-z0-9_-]{1,48}$/.test(p.id);
}
function useMarketAndDates(symbol,start,end,sample,job){
  const p=profile();
  syncArchivePeriod(p);
  if(job&&!p?.execution_modules?.calibrated){
    const signal=job.trade_archive?"ticks:"+job.trade_archive:
      p?.projection?job.signal_source||"workspace":job.source==="sample"?"sample":
      job.source===QuantDesk.selected()&&QuantDesk.archive()?"archive":job.exchange;
    const prior=job.playback?.runtime||job.runtime;
    clocks.reset(p,{sample_seconds:job.playback?.requested_seconds??sample,data_sources:job.data_sources,aggregate_exchanges:job.aggregate_exchanges||[],
      runtime:prior||{evaluation:"close",matching:p?.projection?"trades":"bars"}},signal);
    syncArchivePeriod(p);
  }
  const sampling=$("bt-sampling");
  if(!job&&!sampling.disabled&&QuantExecution.intervals.includes(Number(sample)))sampling.value=String(sample);
  if(!contractFor(profile())&&typeof symbol==="string"&&/^[A-Za-z0-9_]{1,40}$/.test(symbol)){
    state.freeSymbol=symbol.toUpperCase();$("symbol").value=state.freeSymbol;
  }
  const iso=x=>typeof x==="string"&&/^\d{4}-\d\d-\d\d(?:T\d\d:\d\d(?::\d\d)?)?$/.test(x)&&
    Number.isFinite(utcSeconds(x))&&new Date(utcSeconds(x)*1000).toISOString().startsWith(x);
  state.customDates=iso(start)&&iso(end)&&utcSeconds(start)<utcSeconds(end);
  if(state.customDates){
    manualDates();
    setInstant("start",start);setInstant("end",end);
  }
}
function applyHistoryCapital(input){
  const amount=Number(input);
  if(amount>=1e-8&&amount<=1e12)state.toolbar?.restoreSettings({initial_usdt:amount});
}
function savedProfileEntry(){
  const hash=location.hash;
  if(!hash.startsWith("#profile="))return false;
  const params=new URLSearchParams(hash.slice(1)),id=params.get("profile");
  const saved=params.getAll("profile").length===1&&state.profiles.find(p=>p.id===id);
  if(!saved||saved.demo_atr){
    state.savedEntry=null;$("profile").value="";
    updateHint();
    $("message").textContent="当前工作区未找到链接中的策略，请选择其他策略。";
    return true;
  }
  if(state.savedEntry===hash)return true;
  $("profile").value=saved.id;
  setExchange(params.get("exchange"));
  useMarketAndDates(params.get("symbol"),params.get("start"),params.get("end"),params.get("sample"));
  chooseProfile();applyHistoryCapital(params.get("initial_usdt"));state.savedEntry=hash;
  return true;
}
function receiveDraft(){
  const opener=window.opener,origin=deskOrigin();
  if(location.hash!=="#draft"||!opener||!origin||!state.session?.can_write||state.draftListener)return;
  const userId=state.session.user?.id;
  if(!userId)return;
  function receive(event){
    if(userId!==state.session?.user?.id||!validDraftMessage(event,opener,origin))return;
    window.removeEventListener("message",receive);
    state.draftListener=null;window.opener=null;
    const d=event.data;
    state.draft=d.profile;renderProfiles();$("profile").value=DRAFT;
    useMarketAndDates(d.symbol,d.start,d.end,d.sample);
    chooseProfile();applyHistoryCapital(d.initial_usdt);history.replaceState(null,"",location.pathname);
    state.toolbar?.schedule();
  }
  state.draftListener=receive;window.addEventListener("message",receive);
  opener.postMessage({type:"gatequant.research.ready",userId},origin);
}
function chooseProfile(){
  const p=profile();
  syncArchivePeriod(p);
  const archive=frozenSource(p);
  if(archive&&(selectedStart()<archive.start||utcSeconds(instant("end"))>archive.until))state.customDates=false;
  if(!canFollow(p)){state.followLatest=false;state.tail=null;}
  if(!state.customDates)defaultDates(p);
  syncResearchWinRate(true);
  updateHint();
}
function syncArchivePeriod(p){
  const venue=$("ir-venue"),caption=$("bt-origin"),config=replaySettings(p)?.context;
  const legacy=p?.execution_modules?.calibrated,local=QuantDesk.archive(),sample=QuantDesk.network()==="sample";
  const id=p?.id||"";
  const fixed=!!p?.projection||!!legacy;
  const publicOnly=!!p?.data_sources||QuantExecution.needsInterest(QuantExecution.signalRule(p));
  const choices=(state.componentSources||[]).filter(a=>a.symbol===(contractFor(p)||$("symbol").value))
    .map(a=>["ticks:"+a.id,QuantDesk.platform(a.venue)+" · "+a.id+" · 逐笔"]);
  const workspaceLabel=publicModel(p)?"原始快照 · ":"工作区 · ";
  // A source plan needs public markets. A frozen model snapshot cannot
  // silently replace an explicit strategy selection with its training tape.
  const sources=p?.projection&&!p.data_sources?[["workspace",workspaceLabel+QuantDesk.platform(config.venue)],...QuantExecution.venues]:
    legacy?[["workspace","私有归档"]]:publicOnly?QuantExecution.venues:[
      ...local?[["archive",QuantDesk.platform(local.instrument.exchange)+" · 归档"]]:sample?[["sample","示例行情"]]:[],
      ...QuantExecution.venues,...choices];
  const plan=JSON.stringify(QuantExecution.strategyMarkets(p));
  if(clocks.signal.dataset.profile!==id||clocks.signal.dataset.plan!==plan||!clocks.signal.options.length){
    const publicVenue=local&&Object.hasOwn(QuantDesk.venues,local.instrument.exchange)?local.instrument.exchange:QuantDesk.preferred();
    const initial=publicModel(p)||p?.projection&&p.data_sources?config.venue:fixed?"workspace":publicOnly&&(local||sample)?publicVenue:
      local?"archive":sample?"sample":state.previousSample?.venue||venue.value||QuantDesk.venue();
    clocks.reset(p,{sample_seconds:fixed?config.interval:publicOnly?60:local?.interval_secs||(sample?10:60),
      runtime:{evaluation:"close",matching:fixed?"trades":"bars"}},initial);
    clocks.signal.dataset.profile=id;
    clocks.signal.dataset.plan=plan;
  }
  clocks.draw(sources,false,legacy?config.interval:null);
  if(local&&clocks.signal.value==="archive")clocks.draw(sources,false,local.interval_secs);
  if(legacy)clocks.evaluate.disabled=clocks.matching.disabled=true;
  // A strategy can require a public feed while the chart is still browsing
  // an imported file. Only an opened run can replace that chart's source.
  const browsing=local&&!state.selected;
  const archive=frozenSource(p),pinned=!browsing&&(fixed||!!archive||externalHistory(p));
  if(pinned&&!state.previousSample)state.previousSample={venue:venue.value,locked:venue.disabled};
  if(browsing){
    venue.value=local.instrument.exchange;venue.disabled=true;state.previousSample=null;
  }else if(pinned){
    venue.value=researchExchange();venue.disabled=true;
  }else if(state.previousSample){
    venue.value=state.previousSample.venue;venue.disabled=state.previousSample.locked;state.previousSample=null;
    if(QuantDesk.network()==="mainnet")venue.value=clocks.signal.value;
  }
  $("qx-source-open").disabled=pinned;
  $("qx-source-name").textContent=pinned?(archive?p.projection?"工作区行情":legacy?"私有归档":"逐笔归档":QuantDesk.platform(venue.value)+" · 公开行情"):QuantDesk.label();
  $("qx-source-open").title=pinned?"在更多设置中选择回测行情":"默认行情平台 · "+QuantDesk.platform();
  const resolution=closeStep(),requested=Number(clocks.sample.value);
  const preview=clocks.read();
  caption.classList.toggle("is-estimate",!archive||preview.matching==="bars");
  if(legacy)caption.textContent="旧版信号快照使用归档时的参数。";
  else if(archive)caption.textContent=preview.matching==="bars"?
    "K 线估算撮合 · 逐笔覆盖区间按所选频率评估，缺口仅按收盘评估。":
    "逐笔覆盖率以所选区间为准。缺口按 K 线估算，不推断成交先后。";
  else caption.textContent="K 线估算 · "+(requested<resolution?"可用 "+QuantExecution.time(resolution)+" 行情。":"")+
    (preview.evaluation==="close"?"按收盘判断。":"缺少逐笔的窗口仅在收盘评估。")+"按下一可成交开盘价撮合。";
  if(browsing&&externalHistory(p))caption.textContent="图表回放本地归档。回测使用 "+QuantDesk.platform(researchExchange())+" 公开行情。"+caption.textContent;
}
function updateHint(){
  const p=profile(),type=strategyType(p);
  syncArchivePeriod(p);
  syncContract(p);
  checkDates(p);
  syncResearchWinRate();
  QuantBasis.sync(p);
  $("settings-caption").textContent=researchExchange()+" · "+($("symbol").value||"")+" · 北京时间";
  $("submit").textContent="运行回测";
  if(state.toolbar)state.toolbar.sync();
  const mode=state.followLatest?"按收盘自动回测":state.tail?"按最新收盘倒推区间":"固定起止时间";
  const version=$("profile").value===SNAPSHOT?state.snapshot.label:$("profile").value===DRAFT?"使用当前草稿":"使用已保存版本";
  $("hint").textContent=frozenSource(p)?[version,mode,sourceTitle(p)].join(" · "):[version,mode,externalHistory(p)?QuantDesk.platform(researchExchange())+" 公开行情":QuantDesk.label()].join(" · ")+(externalHistory(p)||QuantDesk.network()==="mainnet"?"。跨平台补齐 · "+QuantExecution.backfillLabel(p?.backfill_exchanges)+"，报告注明实际来源。":"。缺失连续行情会中止计算。");
  $("fresh").hidden=!(state.job?.reused_report&&!state.followLatest);syncButtons();
}
