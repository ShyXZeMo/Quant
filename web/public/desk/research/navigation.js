"use strict";

const $=id=>document.getElementById(id);
const state={session:null,profiles:[],revision:null,draft:null,jobs:[],selected:null,job:null,customDates:false,freeSymbol:"ETH_USDT",
  selection:0,listRequest:0,scope:0,timer:0,busy:false,tail:null,followLatest:false,draftListener:null,savedEntry:null,
  section:null,routeHash:null,tester:false,orders:null,moreJobs:false,listing:false};
const DRAFT="__research_draft__";
const SNAPSHOT="snapshot:report";
const pinnedProfile=()=>[DRAFT,SNAPSHOT].includes($("profile").value);
const active=job=>job?.status==="queued"||job?.status==="running";
const titles={queued:"排队中",running:"运行中",done:"已完成",cancelled:"已取消",failed:"失败"};
const day=86400000;
const earliestDate=()=>QuantDesk.network()==="sample"?1546300800:1514764800;
const a1First=Date.UTC(2026,10,1)/1000,a1Until=Date.UTC(2027,0,1)/1000;
// API dates, links and exports are UTC. Shift only at the display and
// datetime-input boundaries, independently of the computer's local timezone.
const beijingOffset=8*3600;
function beijingTime(ts,seconds=false){
  if(!Number.isFinite(ts))return "";
  const date=new Date((ts+beijingOffset)*1000);
  return Number.isFinite(date.getTime())?date.toISOString().slice(0,seconds?19:16).replace("T"," "):"";
}
const beijingClock=ts=>beijingTime(ts,true).slice(5);
const stamp=ts=>beijingTime(ts,true);
const utcDate=ts=>new Date(ts).toISOString().slice(0,10);
const number=(x,digits=2)=>Number.isFinite(x)?x.toLocaleString("zh-CN",{maximumFractionDigits:digits}):"—";
const percent=x=>Number.isFinite(x)?number(x,5)+"%":"—";
function utcSeconds(value){
  if(typeof value!=="string")return NaN;
  if(/^\d{4}-\d\d-\d\d$/.test(value))value+="T00:00";
  if(/^\d{4}-\d\d-\d\dT\d\d:\d\d(?::\d\d(?:\.\d+)?)?$/.test(value))value+="Z";
  return Date.parse(value)/1000;
}
const displayTime=value=>beijingTime(utcSeconds(value),utcSeconds(value)%60!==0);
const utcInstant=ts=>new Date(ts*1000).toISOString().slice(0,ts%60?19:16);
function displayNote(text){
  return String(text).replace(/(\d{4}-\d\d-\d\d) (\d\d:\d\d:\d\d) UTC(?![+-])/g,(raw,date,time)=>{
    const local=beijingTime(utcSeconds(date+"T"+time),true);
    return local?local+" 北京时间":raw;
  });
}
function estimateLabel(estimate,start,end){
  const total=(end-start)/10;
  const ratio=total>=estimate.count?"（"+number(100*estimate.count/total,1)+"%）":"";
  return "临时估算 · "+number(estimate.count,0)+" 个采样点"+ratio+"用已收盘的 1 分钟标记价代替，补齐后自动重算";
}
function estimateRanges(estimate){
  const ranges=estimate?.ranges||[];
  if(!ranges.length)return "";
  const times=ranges.slice(0,8).map(([a,b])=>beijingClock(a)+" → "+beijingClock(b));
  if(ranges.length>8)times.push("共 "+ranges.length+" 段");
  return ["估算时段（北京时间）",...times,"分钟内波动可能改变订单、收益和回撤"].join("\n");
}
function archiveCutoff(){
  const now=new Date();
  return Date.UTC(now.getUTCFullYear(),now.getUTCMonth(),1)/1000;
}
// Chart resolution and strategy sampling are independently selectable.
const replaySettings=p=>p?.projection||p?.execution_modules;
const clocks=QuantExecution.controls("bt");
const componentSource=p=>state.componentSources?.find(s=>s.id===p?.projection?.dataset);
const chosen=p=>clocks.signal.dataset.profile===p?.id?clocks.signal.value:"";
const tradeArchive=p=>{
  const value=chosen(p);
  if(!value.startsWith("ticks:"))return;
  return state.componentSources?.find(a=>a.id===value.slice(6));
};
// The bootstrap dataset supplies the trained model, not a limit on
// public candles. Only an explicit archive selection pins its date range.
const publicModel=p=>!!componentSource(p)?.public_history;
const externalHistory=p=>(publicModel(p)&&!chosen(p))||
  (!!p?.projection||QuantDesk.network()!=="mainnet")&&
  QuantExecution.venues.some(([v])=>v===chosen(p));
const frozenSource=p=>p?.projection?(externalHistory(p)?undefined:componentSource(p)):
  p?.execution_modules?.calibrated||tradeArchive(p);
const sourceTitle=p=>tradeArchive(p)?"逐笔归档":p?.projection?"组件回测":"校准归档";
const closeStep=()=>{
  const step=Number(clocks.sample.value)||60,p=profile(),archive=frozenSource(p);
  if(archive)return Math.max(step,Number(archive.interval||replaySettings(p)?.context.interval||step));
  if(QuantDesk.archive()&&!externalHistory(p))return QuantDesk.archive().interval_secs;
  const min=(externalHistory(p)||QuantDesk.network()==="mainnet")&&researchExchange()!=="gate"?60:10;
  return Math.max(step,min);
};
function lastClose(){
  const p=profile(),archive=externalHistory(p)||frozenSource(p)?null:QuantDesk.archive();
  const grid=archive?60:closeStep();
  return Math.floor((archive?.to??(Date.now()/1000-5))/grid)*grid;
}
function researchExchange(){
  const p=profile(),archive=frozenSource(p);
  if(archive)return archive.venue||replaySettings(p).context.venue;
  if(externalHistory(p))return chosen(p)||componentSource(p)?.venue;
  return QuantDesk.archive()?.instrument.exchange||$("ir-venue").value||"gate";
}
function setExchange(value){
  const field=$("ir-venue"),p=profile(),archive=externalHistory(p)||frozenSource(p)?null:QuantDesk.archive();
  const key=archive?.instrument.exchange||value||field.value||"gate";
  if(![...field.options].some(o=>o.value===key)){
    if(!archive)return;
    field.add(new Option(key,key));
  }
  field.value=key;
  if(!p?.projection&&!frozenSource(p)&&QuantDesk.network()==="mainnet"&&
    [...clocks.signal.options].some(o=>o.value===key))clocks.signal.value=key;
}
function setInstant(key,value){
  const local=displayTime(value);
  $(key).value=local.slice(0,10);
  $(key+"-clock").value=local.slice(11);
}
function instant(key){
  const date=$(key).value,time=$(key+"-clock").value||"00:00";
  if(!date||!/^\d\d:\d\d(?::[0-5]\d)?$/.test(time))return "";
  const ts=Date.parse(date+"T"+time+"+08:00");
  if(!Number.isFinite(ts)||beijingTime(ts/1000)!==date+" "+time.slice(0,5))return "";
  // Keep the API's date-only shorthand for an exact UTC midnight.
  return utcInstant(ts/1000).replace(/T00:00$/,"");
}
function node(tag,text,css){
  const item=document.createElement(tag);
  if(text!==undefined)item.textContent=text;
  if(css)item.className=css;
  return item;
}
function deskOrigin(){return location.origin;}
QuantUserMenu.connect(()=>location.assign("/#login/backtest"),async()=>{
  try{await QuantDesk.read("user/logout",{});QuantSession.refresh();}
  catch(error){$("message").textContent=error.message;}
});
function workspaceLinks(info){
  const origin=deskOrigin();
  $("workspace-user-open").hidden=false;
  $("workspace-user-label").textContent=info.user?.username||"登录工作台";
  for(const link of document.querySelectorAll("[data-desk-route]")){
    if(origin)link.href=origin+"/#"+link.dataset.deskRoute;
    else link.removeAttribute("href");
  }
}
function navigation(){
  const drawer=$("nav-drawer"),opener=$("nav-open"),bar=document.querySelector(".workspace-sidebar");
  const dock=bar.parentElement,compact=window.matchMedia("(max-width:960px)");
  function place(){
    if(drawer.open)drawer.close();
    (compact.matches?drawer:dock).append(bar);
  }
  opener.onclick=()=>{
    drawer.showModal();opener.setAttribute("aria-expanded","true");
    bar.querySelector("[aria-current]").focus();
  };
  $("nav-close").onclick=()=>drawer.close();
  drawer.onclose=()=>opener.setAttribute("aria-expanded",String(drawer.open));
  drawer.onclick=event=>{if(event.target===drawer||event.target.closest("a[href]"))drawer.close();};
  compact.addEventListener("change",place);place();
}
function replayEntry(hash){
  const match=/^#replay\/(?:(gate|bitget|okx|binance)\/)?([^/]{1,330})\/(\d{10})$/.exec(hash);
  if(!match)return null;
  let symbol;
  try{symbol=decodeURIComponent(match[2]);}catch{return null;}
  const until=Number(match[3]);
  if(!/^[\p{L}\p{N}]{1,95}_USDT$/u.test(symbol)||symbol!==symbol.toUpperCase()||
    until<=1577923200||until>Date.now()/1000)return null;
  // A midnight valuation belongs to the last closed bar of the previous day.
  return {exchange:match[1]||QuantDesk.venue(),symbol,interval:"5m",ts:until-1,until};
}
function setTester(open,scroll=false){
  if(!open)state.orders?.closePrints?.();
  state.tester=open;
  if(scroll)window.ResearchLayout?.reveal(open?"tester":"chart");
  const guest=state.session?.authenticated===false;
  $("view-backtest").hidden=!open;
  $("tester-body").hidden=guest;
  $("tester-login").hidden=!guest;
  $("workstation").classList.toggle("with-tester",open);
  $("toggle-tester").setAttribute("aria-expanded",String(open));
  $("tester-label").textContent=open?"价格回撤":"策略回测";
  $("message").hidden=guest||!open;
  state.toolbar?.visibility();
  if(scroll&&window.matchMedia("(max-width:900px)").matches){
    $(open?"view-backtest":"view-replay").scrollIntoView({block:"start"});
  }
}
function showSection(){
  const hash=location.hash,entry=replayEntry(hash);
  if(state.routeHash!==hash)state.orders?.closePrints?.();
  const section=hash==="#records"?"records":"replay";
  const guest=state.session?.authenticated===false;
  const previous=state.section,changed=state.routeHash!==hash;
  if(changed)state.toolbar?.cancel();
  state.section=section;state.routeHash=hash;
  document.body.classList.toggle("replay-workspace",section==="replay");
  $("research-tabs").hidden=false;
  $("research-sync").hidden=section!=="records"||guest;
  $("tester-actions").hidden=section!=="replay";
  $("workstation").hidden=section==="records";
  $("view-replay").hidden=section!=="replay";
  $("view-backtest").hidden=true;
  $("view-records").hidden=section!=="records"||guest;
  $("research-access").hidden=section!=="records"||!guest;
  $("message").hidden=guest;
  for(const link of document.querySelectorAll("[data-section]")){
    if(link.dataset.section===section)link.setAttribute("aria-current","page");
    else link.removeAttribute("aria-current");
  }
  if(guest){
    $("access-title").textContent="查看回测记录";
    $("access-description").textContent="登录后可按策略、合约或日期查找历史报告，核对订单与回撤。";
  }
  if(section==="replay"){
    const forceTester=/^#(?:backtest$|job=|auto=|profile=|draft$|atr$)/.test(hash);
    let open=state.tester;
    if(changed&&forceTester)open=true;
    if(changed&&hash==="#replay"&&!previous)open=false;
    if(changed&&entry&&!state.job)open=false;
    if(!hash&&!state.session)open=false;
    if(!hash&&state.session&&!state.initialized){
      open=!!state.session.authenticated;
      state.initialized=true;
    }
    setTester(open);
    if(previous!=="replay"||changed&&entry)window.GateIntraday.open(entry||undefined);
    if(changed&&entry){window.ResearchLayout?.reveal("chart");window.scrollTo(0,0);}
  }else{
    $("tester-settings").hidden=true;
    if(previous==="replay")window.GateIntraday.close();
    $("workstation").classList.toggle("with-tester",false);
    $("tester-body").hidden=false;$("tester-login").hidden=true;
  }
  if(previous&&previous!==section)window.scrollTo(0,0);
}
function useChartDay(){
  window.ResearchLayout?.reveal("chart");
  const chart=state.orders?.current(),note=$("chart-sync-note");
  if(!chart?.date||!chart.symbol||chart.status==="loading"){
    note.textContent="请先选择有效的回放日期与合约。";return;
  }
  const offset=chart.offset??beijingOffset;
  const dayStart=Math.max(utcSeconds(chart.date)-offset,archiveStart());
  const dayEnd=Math.min(utcSeconds(chart.date)-offset+86400,lastClose());
  if(dayEnd<=dayStart){
    note.textContent="所选回放日还没有已收盘的分钟。";return;
  }
  const locked=contractFor(profile());
  if(locked&&chart.symbol!==locked){
    note.textContent="该策略指定 "+locked+"，请先在图表切换到同一合约。";return;
  }
  if(!locked&&!/^[A-Z0-9_]{1,40}$/.test(chart.symbol)){
    note.textContent="此合约不支持策略回测。";return;
  }
  state.followLatest=false;
  useMarketAndDates(chart.symbol,utcInstant(dayStart),utcInstant(dayEnd));
  updateHint();
  if(checkDates(profile()))return;
  window.GateIntraday.pause();
  if(chart.continuous){
    const until=Math.min(dayEnd,Math.max(dayStart,chart.until??dayStart));
    window.GateIntraday.open({symbol:chart.symbol,exchange:chart.exchange,ts:dayStart,interval:chart.interval,offset,until,singleDay:true});
  }
  note.textContent="已带入 "+chart.exchange+" · "+chart.symbol+" · "+beijingTime(dayStart)+" → "+beijingTime(dayEnd)+" 北京时间。";
  state.toolbar?.schedule();
}
