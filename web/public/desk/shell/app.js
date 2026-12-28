"use strict";

const $ = (id) => document.getElementById(id);
const all = (selector) => Array.from(document.querySelectorAll(selector));
const txt = (id, value) => { $(id).textContent = value ?? "—"; };
const el = (tag, text, cls) => {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (cls) node.className = cls;
  return node;
};
const numeric = (v) => v !== null && v !== undefined && v !== "" && Number.isFinite(Number(v));
const fmt = (v, dp = 2) => numeric(v) ? Number(v).toLocaleString("en-US", {minimumFractionDigits: dp, maximumFractionDigits: dp}) : "—";
const quoteFmt = v => {
  if (!numeric(v)) return "—";
  const n = Math.abs(Number(v));
  if(n>0&&n<1e-11)return Number(v).toExponential(4);
  const dp = n === 0 || n >= 100 ? 2 : n >= 1 ? 4 : Math.min(14, 3 - Math.floor(Math.log10(n)));
  return fmt(v, dp);
};
const pct = (v, signed = false) => numeric(v) ? (signed && Number(v) > 0 ? "+" : "") + fmt(v) + "%" : "—";
const timeFmt = (stamp, options = {hour:"2-digit", minute:"2-digit", second:"2-digit"}) => {
  if (!stamp) return "—";
  const date = numeric(stamp) ? new Date(Number(stamp) * 1000) : new Date(stamp);
  return Number.isFinite(date.getTime()) ? date.toLocaleString("zh-CN", {...options, hour12:false}) : "—";
};
const shortDate = (stamp) => timeFmt(stamp, {month:"2-digit", day:"2-digit", hour:"2-digit", minute:"2-digit"});
const utcDay = (stamp) => numeric(stamp) ? new Date(Number(stamp)*1000).toISOString().slice(0,10) : String(stamp || "—").slice(0,10);
const utcMinute = (stamp) => numeric(stamp) ? new Date(Number(stamp)*1000).toISOString().slice(0,16).replace("T"," ") : utcDay(stamp);
const signStyle = (node, value) => {
  node.classList.toggle("positive", numeric(value) && value > 0);
  node.classList.toggle("negative", numeric(value) && value < 0);
};
const healthText = {running:"运行中", warming_up:"行情预热", stopped:"已停止", starting:"启动中", halted:"风控停机", degraded:"数据降级", heartbeat_stale:"心跳过期", quote_stale:"行情过期", unknown:"状态未知", unavailable:"尚未启动", absent:"尚未启动", offline:"离线"};
const regimes = {trend_up:"上涨趋势", trend_down:"下跌趋势", range:"区间震荡", high_volatility:"高波动", event_risk:"事件风险", low_liquidity:"流动性偏低", warmup:"行情预热"};
const rules = {breakout:"区间突破", pullback:"趋势回调", off:"暂停开仓", both:"多空择一回归", long:"只做多", short:"只做空", custom:"自定义条件"};
const biases = {bullish:"偏多", bearish:"偏空", risk:"风险", neutral:"中性"};
const reasons = {insufficient_net_edge:"扣除成本后优势不足", probability_filter:"获利概率低于门槛", insufficient_samples:"校准样本不足", missing_history:"历史数据预热", no_volume_breakout:"等待放量突破", trend_filter:"趋势条件未满足", event_blackout:"事件风险暂停", btc_shock:"BTC 异常波动", atr_limit:"波动超出阈值", illiquid_book:"盘口流动性偏低", opposing_flow:"主动成交流反向", breakout:"放量突破", signal_expired:"信号已过期", invalid_market_data:"行情输入异常", no_pullback:"等待回调确认", no_range_reentry:"等待区间回归", profile_disabled:"该状态规则已关闭"};
Object.assign(reasons,{pullback:"趋势回调确认",no_volume_pullback:"等待回调与成交量确认",direction_disabled:"该方向暂停开仓",no_band_reentry:"等待价格回到区间",mean_reversion:"区间回归",custom:"自定义条件全部满足",custom_direction_conflict:"多空条件同时命中，跳过",custom_conditions_unmet:"自定义条件尚未全部满足",event_bias_conflict:"事件倾向与交易方向冲突"});
const viewTitles = {overview:"交易总览",run:"交易运行", strategies:"策略工作台", backtest:"回测研究", events:"事件情报", settings:"账号设置"};
const state = {csrf:null, readOnly:true, account:null, accountSource:"none", lanClient:false, lanShare:null,
  user:null, userAuth:false, access:{}, gateModes:[], accounts:[], accountId:null, exchange:"gate", accountName:"", authTab:"login",recoveringLegacy:false,returnToResearch:false,
  ownLoginForm:false, runner:null, taskList:null, taskId:null, profiles:null, draft:null, isNew:false, dirty:false,
  overview:null, range:24, filter:"all", chartIndex:null, chartArea:null, marketFlight:null,
  symbol:"ETH_USDT",symbols:new Set(["ETH_USDT","BTC_USDT","SOL_USDT"]),holdingFilter:"all",
  job:null, lastResult:null, jobTimer:null, backtestBusy:false, accountSerial:0,accountFlight:null,accountError:"",accountHint:""};
const sharedView=()=>state.accountSource==="lan_shared"&&!!state.account;
const activeRequests=new Set();
let leavingWorkspace=false;
state.researchPortal=location.origin+"/research";
if(state.researchPortal){
  for(const link of all('a[href="#backtest"]'))link.href=state.researchPortal+"/";
}

function researchInputs(profile){
  const initial_usdt=$("history-capital").valueAsNumber;
  if(profile?.projection){
    const data=state.profiles?.component_sources?.find(m=>m.id===profile.projection.dataset);
    if(data){
      const defaults={symbol:data.symbol,exchange:data.venue,sample:data.interval,initial_usdt};
      if(data.public_history)return defaults;
      const stamp=t=>new Date(t*1000).toISOString().slice(0,16);
      return {...defaults,start:stamp(data.start),end:stamp(data.until)};
    }
  }
  return {initial_usdt,symbol:profile.rules?.contract||$("paper-symbol").value.trim().toUpperCase()};
}
function openSavedResearch(profile){
  if(!$("history-capital").reportValidity())return;
  const url=new URL(state.researchPortal+"/");
  url.hash=new URLSearchParams({profile:profile.id,...researchInputs(profile)}).toString();
  location.assign(url.href);
}
function openResearchDraft(profile){
  if(!$("history-capital").reportValidity())return;
  const origin=location.origin,userId=state.user?.id;
  const tab=window.open(state.researchPortal+"/#draft","_blank");
  if(!tab){txt("profile-message","请允许交易台打开回测窗口，然后再试一次。");return;}
  const draft={type:"gatequant.research.draft",profile:JSON.parse(JSON.stringify(profile)),...researchInputs(profile)};
  function release(){window.removeEventListener("message",ready);clearTimeout(timer);}
  function ready(event){
    if(event.origin!==origin||event.source!==tab||event.data?.type!=="gatequant.research.ready")return;
    if(userId&&state.user?.id===userId&&event.data.userId===userId&&!leavingWorkspace){
      tab.postMessage(draft,origin);
    }else{
      txt("profile-message","请用当前交易台账号打开回测页，再传入此草稿。");
    }
    release();
  }
  const timer=setTimeout(release,60000);
  window.addEventListener("message",ready);
}
window.addEventListener("qx:leaving-session",()=>{
  leavingWorkspace=true;
  for(const controller of activeRequests)controller.abort();
});

async function api(path, body, controller = new AbortController()) {
  const options = {credentials:"same-origin", cache:"no-store", headers:{Accept:"application/json"}};
  if(leavingWorkspace)throw new Error("工作台账号正在切换。");
  if(body===undefined&&path!=="/api/session"&&state.csrf){
    options.headers["X-CSRF-Token"]=state.csrf;
  }
  if (body !== undefined) {
    if(state.readOnly&&!["/api/login","/api/logout","/api/account/refresh","/api/user/login","/api/user/register","/api/user/logout","/api/terminal/preview","/api/event-study","/api/profiles/compile","/api/profiles/source","/api/indicator-series","/api/terminal/history","/api/terminal/signals","/api/terminal/candidates"].includes(path)){
      throw new Error("当前连接只读。请登录自己的工作台账号后操作。");
    }
    if (!state.csrf) throw new Error("本地会话尚未就绪，请刷新页面。");
    options.method = "POST";
    options.headers["Content-Type"] = "application/json";
    options.headers["X-CSRF-Token"] = state.csrf;
    options.body = JSON.stringify(body);
  }
  options.signal = controller.signal;
  activeRequests.add(controller);
  const timeout = setTimeout(() => controller.abort(), path==="/api/event-study"?300000:90000);
  try {
    const response = await QuantDesk.request(path, options);
    const data = await response.json();
    if (!response.ok) {
      const error=new Error(data.error || "请求失败（HTTP " + response.status + "）");
      error.status=response.status;error.code=data.code;throw error;
    }
    return data;
  } catch (error) {
    if (error.name === "AbortError") throw new Error("本地服务响应超时，请检查当前状态后重试。");
    throw error;
  } finally { clearTimeout(timeout); activeRequests.delete(controller); }
}

document.addEventListener("qx:unsaved",event=>{
  if(state.dirty||catalogDirty()||state.profileBusy)event.preventDefault();
});
function notice(message) {
  $("notice").hidden = !message;
  txt("notice", message || "");
}
function view() {
  if(/^#replay(?:\/[^/]{1,330}\/\d{10})?$/.test(location.hash)){
    if(state.researchPortal){location.replace(state.researchPortal+"/"+location.hash);return;}
    history.replaceState(null,"",location.pathname+location.search+"#backtest");
  }
  if(location.hash.startsWith("#tools/")){
    // Old report bookmarks now open the regular backtest history.
    if(/^#tools\/(jobs|reports)$/.test(location.hash)&&state.researchPortal){
      location.replace(state.researchPortal+"/#records");return;
    }
    const next=location.hash==="#tools/ledger"?"run":"strategies";
    history.replaceState(null,"",location.pathname+location.search+"#"+next);
  }
  const target = location.hash.slice(1);
  if(target==="backtest"&&state.researchPortal){location.replace(state.researchPortal+"/");return;}
  const chosen=Object.hasOwn(viewTitles,target)?target:"overview";
  document.body.classList.toggle("run-workspace",chosen==="run");
  for (const key of Object.keys(viewTitles)) $("view-"+key).hidden = key !== chosen;
  for (const nav of all("[data-view]")) {
    if (nav.dataset.view === chosen) nav.setAttribute("aria-current","page");
    else nav.removeAttribute("aria-current");
  }
  const title=viewTitles[chosen];
  $("refresh").title="刷新行情";
  $("refresh").setAttribute("aria-label",$("refresh").title);
  const panel=$("settings-panel");
  panel.dataset.workspace=chosen==="settings"&&state.user?QuantDesk.workspace():"";
  document.dispatchEvent(new Event("qx:panel"));
  txt("page-title", title);
  document.title = title + " · QuantXZeMo";
  overviewStream.sync();
  if (chosen === "overview"){requestAnimationFrame(drawChart);if(rt.ready)refreshRuns();}
  if(chosen==="run"){renderRuntime();refreshRuns();}
  else {renderTerminalChart();window.renderTradingTerminal?.();}
  if(chosen==="strategies")refreshLibrary();
  if(chosen==="events")void loadEvents();
  if(chosen!=="strategies")resetIndicatorPreview();
  updateDraftAtrPreview();
  window.refreshIntrabarScore?.();
}
function initSidebar(){
  const drawer=$("nav-drawer"),opener=$("nav-open");
  const sidebar=document.querySelector(".workspace-sidebar"),dock=sidebar.parentElement;
  const compact=window.matchMedia("(max-width:960px)");
  function placeSidebar(){
    const wasOpen=drawer.open;
    if(wasOpen)drawer.close();
    (compact.matches?drawer:dock).append(sidebar);
    if(wasOpen&&!compact.matches)sidebar.querySelector("[aria-current]")?.focus();
  }
  opener.addEventListener("click",()=>{
    drawer.showModal();
    opener.setAttribute("aria-expanded","true");
    sidebar.querySelector("[aria-current]")?.focus();
  });
  $("nav-close").addEventListener("click",()=>drawer.close());
  drawer.addEventListener("close",()=>opener.setAttribute("aria-expanded",String(drawer.open)));
  drawer.addEventListener("click",e=>{
    if(e.target===drawer||e.target.closest("[data-view]"))drawer.close();
  });
  compact.addEventListener("change",placeSidebar);
  placeSidebar();
}
function resolveWorkspaceEntry(){
  // A shared library link may select a saved draft, never an account or a launch.
  const requested=location.hash.match(/^#strategies\/([-A-Za-z0-9_]{1,48})$/);
  if(requested){
    history.replaceState(null,"",location.pathname+location.search+"#strategies");
    if(!state.draft)state.requestedStrategy=requested[1];
    else if(!state.profileBusy){
      const item=libraryProfiles(state.profiles).find(p=>p.id===requested[1]);
      if(item&&confirmSwitch())editProfile(item);
      else if(!item){
        // A profile created in another tab may not be in our catalog yet.
        const current=state.draft.id,workspace=QuantDesk.workspace();
        fetchProfiles().then(()=>{
          if(location.hash!=="#strategies"||state.profileBusy||workspace!==QuantDesk.workspace()||state.draft?.id!==current)return;
          const saved=getLibraryProfile(requested[1]);
          if(saved){if(confirmSwitch())editProfile(saved);}
          else txt("library-feedback","当前工作区未找到该策略，请核对登录账号。");
        }).catch(error=>txt("library-feedback",error.message));
      }
    }
    return null;
  }
  const entry=location.hash.match(/^#(login|register|workspace|account)(?:\/(\w+))?$/);
  if(!entry)return null;
  const view=entry[2];
  const target=view==="backtest"&&state.researchPortal?"strategies":Object.hasOwn(viewTitles,view)?view:"overview";
  history.replaceState(null,"",location.pathname+location.search+"#"+target);
  if(entry[1]==="login"&&view==="backtest"&&state.researchPortal)return "research-login";
  return entry[1];
}
function openWorkspaceEntry(entry){
  if(entry==="research-login"){
    if(state.user){location.replace(state.researchPortal+"/");return;}
    state.returnToResearch=true;
    openWorkspaceUser();return;
  }
  if(entry==="account")openAccount();
  if(entry==="workspace"&&state.user)location.hash="settings";
  else if((entry==="login"||entry==="register")&&!state.user){
    openWorkspaceUser();
    if(entry==="register")chooseAuthTab("register");
  }
}
window.addEventListener("hashchange",()=>{
  if($("nav-drawer").open)$("nav-drawer").close();
  const enter=resolveWorkspaceEntry();
  view();
  openWorkspaceEntry(enter);
  window.scrollTo(0,0);
});
