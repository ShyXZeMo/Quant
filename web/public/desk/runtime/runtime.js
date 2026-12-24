"use strict";

const rt = {mode:"paper",tab:"fills",ready:false,followStep:false,currentStep:null,viewedStep:"signal"};
const envLabel=()=>"本地模拟";
const runtimeExchangeName=()=>QuantDesk.platform(rt.exchange||QuantDesk.venue());
const runtimeQuantityUnit=()=>"张";
const isRunView=()=>location.hash==="#run";
const selectedAccount=()=>!!state.account&&state.account.mode===rt.mode;
const runStages={data:"数据输入",regime:"市场状态识别",signal:"交易信号",execution:"风险与执行",monitor:"监控与迭代"};
const stageOrder=Object.keys(runStages);
function selectLedgerType(type){
  if(!["fills","closed_trades","orders"].includes(type))return;
  for(const button of all("[data-ledger]")){
    const selected=button.dataset.ledger===type;
    button.classList.toggle("selected",selected);button.setAttribute("aria-pressed",String(selected));
  }
  if(rt.tab===type)return;
  rt.tab=type;
  renderLedger();
}
function setDeckZoom(enlarged){
  const expand=$("terminal-expand");
  expand.setAttribute("aria-pressed",String(enlarged));
  expand.title=enlarged?"恢复行情图":"放大流程与流水";
  expand.setAttribute("aria-label",expand.title);
}
function panelStorageKey(panel){
  return "gatequant.terminal."+panel+(window.matchMedia("(max-width:960px)").matches?".mobile":"");
}
function setTerminalFold(panel,closed,remember=true){
  const control=$("terminal-"+panel+"-toggle");
  const bench=control.closest(".terminal-workbench");
  if(closed)setDeckZoom(false);
  bench.classList.toggle("is-"+panel+"-folded",closed);
  control.setAttribute("aria-expanded",String(!closed));
  control.title=(closed?"展开":"收起")+(panel==="chart"?" K 线图":"交易流程与成交流水");
  control.setAttribute("aria-label",control.title);
  if(remember){
    try{localStorage.setItem(panelStorageKey(panel),closed?"folded":"open");}catch{}
  }
  if(panel==="deck"&&!closed&&rt.ready)window.refreshIntrabarScore?.();
}
function selectDeckTab(tab){
  const deck=$("terminal-deck"),flow=tab==="flow";
  if($("terminal-deck-toggle").getAttribute("aria-expanded")==="false")setTerminalFold("deck",false);
  deck.dataset.tab=tab;
  $("terminal-flow").hidden=!flow;
  $("terminal-fills").hidden=flow;
  for(const button of deck.querySelectorAll("[data-deck-tab]")){
    const selected=button.dataset.deckTab===tab;
    button.setAttribute("aria-selected",String(selected));button.tabIndex=selected?0:-1;
  }
  if(flow){syncRunStages();if(rt.ready)renderRuntime();}
  window.refreshIntrabarScore?.();
}
function selectFlowStep(key){
  if(!Object.hasOwn(runStages,key))return;
  rt.viewedStep=key;rt.followStep=false;
  syncRunStages();
  $("terminal-flow").scrollTop=0;
}
function initRunDeck(){
  const deck=$("terminal-deck");
  const tabs=Array.from(deck.querySelectorAll("[data-deck-tab]"));
  const choices=Array.from(deck.querySelectorAll("[data-deck-page]"));
  const expand=$("terminal-expand");
  expand.onclick=()=>setDeckZoom(expand.getAttribute("aria-pressed")!=="true");
  for(const panel of ["chart","deck"]){
    const control=$("terminal-"+panel+"-toggle");
    control.onclick=()=>setTerminalFold(panel,control.getAttribute("aria-expanded")==="true");
  }
  for(const button of tabs)button.onclick=()=>selectDeckTab(button.dataset.deckTab);
  for(const button of choices)button.onclick=()=>selectFlowStep(button.dataset.deckPage);
  for(const button of all("[data-ledger]"))button.onclick=()=>selectLedgerType(button.dataset.ledger);
  function bindKeys(buttons,previous,next){
    buttons.forEach((button,index)=>button.addEventListener("keydown",event=>{
      const count=buttons.length;
      const item=previous.includes(event.key)?(index+count-1)%count:next.includes(event.key)?(index+1)%count:
        event.key==="Home"?0:event.key==="End"?count-1:null;
      if(item===null)return;
      event.preventDefault();buttons[item].focus();buttons[item].click();
    }));
  }
  bindKeys(tabs,["ArrowLeft"],["ArrowRight"]);
  bindKeys(choices,["ArrowUp","ArrowLeft"],["ArrowDown","ArrowRight"]);
  bindFlowSwipe($("terminal-flow"),false);
  bindFlowSwipe(deck.querySelector(".terminal-deck-nav"),true);
  $("terminal-open-fills").onclick=()=>{
    selectDeckTab("fills");selectLedgerType("fills");
    $("terminal-fills").focus({preventScroll:true});deck.scrollIntoView({block:"nearest"});
  };
  selectDeckTab(deck.dataset.tab);
}
function bindFlowSwipe(surface,vertical){
  const adjacent=delta=>stageOrder[stageOrder.indexOf(rt.viewedStep)+Math.sign(delta)];
  function canSwipe(target){
    if(vertical)return true;
    if(target.closest("button,input,select,textarea,summary,a"))return false;
    for(let node=target;node&&node!==surface;node=node.parentElement){
      if(node.scrollWidth>node.clientWidth+1&&/auto|scroll/.test(getComputedStyle(node).overflowX))return false;
    }
    return true;
  }
  let contact=null;
  function travel(touch){
    const dx=contact.clientX-touch.clientX,dy=contact.clientY-touch.clientY;
    const main=vertical?dy:dx,cross=vertical?dx:dy;
    return Math.abs(main)>1.6*Math.abs(cross)?main:0;
  }
  surface.addEventListener("touchstart",event=>{
    contact=event.touches.length===1&&canSwipe(event.target)?event.touches[0]:null;
  },{passive:true});
  surface.addEventListener("touchmove",event=>{
    if(!contact||event.touches.length!==1)return;
    const delta=travel(event.touches[0]);
    if(event.cancelable&&Math.abs(delta)>7&&adjacent(delta))event.preventDefault();
  },{passive:false});
  surface.addEventListener("touchcancel",()=>{contact=null;},{passive:true});
  surface.addEventListener("touchend",event=>{
    if(!contact)return;
    const end=Array.from(event.changedTouches).find(t=>t.identifier===contact.identifier);
    const delta=end?travel(end):0;contact=null;
    if(!event.touches.length&&Math.abs(delta)>=45&&adjacent(delta)){
      if(event.cancelable)event.preventDefault();
      selectFlowStep(adjacent(delta));
    }
  },{passive:false});
  let lastWheel=0,distance=0,used=false;
  surface.addEventListener("wheel",event=>{
    if(event.ctrlKey||!canSwipe(event.target))return;
    const dx=event.shiftKey&&!event.deltaX?event.deltaY:event.deltaX,dy=event.shiftKey?0:event.deltaY;
    const main=vertical?dy:dx,cross=vertical?dx:dy;
    if(!main||Math.abs(main)<=Math.abs(cross)*1.6||!adjacent(main))return;
    if(event.cancelable)event.preventDefault();
    const now=performance.now();
    if(now-lastWheel>180){distance=0;used=false;}
    lastWheel=now;
    distance+=main*(event.deltaMode===1?16:event.deltaMode===2?surface.clientWidth:1);
    if(!used&&Math.abs(distance)>=42&&adjacent(distance)){used=true;selectFlowStep(adjacent(distance));}
  },{passive:false});
}
function initTerminalShell(){
  initRunDeck();
  const button=$("terminal-list-toggle"),list=$("terminal-list-body");
  const rail=list.closest(".terminal-rail"),compact=window.matchMedia("(max-width:960px)");
  const widthKey=()=>compact.matches?"gatequant.terminal.rail.mobile":"gatequant.terminal.rail";
  function fold(closed,remember=false){
    list.hidden=closed;
    rail.classList.toggle("is-slim",closed);
    button.setAttribute("aria-expanded",String(!closed));
    button.title=closed?"展开运行策略":"收起运行策略";
    button.setAttribute("aria-label",button.title);
    if(remember&&!window.matchMedia("(max-width:620px)").matches){
      try{localStorage.setItem(widthKey(),closed?"slim":"wide");}catch{}
    }
    if(!closed)list.querySelector('.rail-task-link[aria-pressed="true"]')?.scrollIntoView({block:"nearest",inline:"nearest"});
    list.dispatchEvent(new Event("railchange"));
  }
  function restore(){
    let saved;
    try{saved=localStorage.getItem(widthKey());}catch{}
    fold(window.matchMedia("(max-width:620px)").matches|| (saved?saved==="slim":compact.matches));
    for(const panel of ["chart","deck"]){
      let closed=false;
      try{closed=localStorage.getItem(panelStorageKey(panel))==="folded";}catch{}
      setTerminalFold(panel,closed,false);
    }
  }
  restore();
  compact.addEventListener("change",restore);
  button.addEventListener("click",event=>{
    fold(!list.hidden,true);
    if(!list.hidden&&event.detail===0){
      const target=list.querySelector('[aria-pressed="true"]')||rail.querySelector("button:not([hidden]):not(:disabled)");
      target?.focus({preventScroll:true});
    }
  });
  function closeRail(event){
    if(event.key==="Escape"&&!list.hidden){
      fold(true,true);button.focus({preventScroll:true});
    }
  }
  const narrow=window.matchMedia("(max-width:620px)");
  const dismissList=()=>{
    fold(true);
    button.focus({preventScroll:true});
  };
  $("terminal-list-close").onclick=$("terminal-list-shade").onclick=dismissList;
  rail.addEventListener("click",event=>{
    if(narrow.matches&&event.target.closest(".rail-task-link,.rail-account-add"))dismissList();
  });
  rail.addEventListener("keydown",closeRail);
  button.addEventListener("keydown",closeRail);
  document.addEventListener("visibilitychange",renderTerminalChart);
}
function syncRunStages(){
  if(rt.followStep&&rt.currentStep)rt.viewedStep=rt.currentStep;
  const deck=$("terminal-deck");
  if(deck.dataset.page!==rt.viewedStep){
    deck.dataset.page=rt.viewedStep;
    $("terminal-flow").scrollTop=0;
  }
  for(const button of all("[data-deck-page]")){
    const selected=button.dataset.deckPage===rt.viewedStep;
    button.setAttribute("aria-pressed",String(selected));button.tabIndex=selected?0:-1;
    if(button.dataset.deckPage===rt.currentStep)button.setAttribute("aria-current","step");else button.removeAttribute("aria-current");
    $(button.getAttribute("aria-controls")).hidden=!selected;
  }
  $("run-follow").setAttribute("aria-pressed",String(rt.followStep));
  window.refreshIntrabarScore?.();
}
function reviewRunStep(key){
  selectDeckTab("flow");
  selectFlowStep(key);
}
function jumpRunStep(key){
  if(!Object.hasOwn(runStages,key))return;
  reviewRunStep(key);
  const button=$("run-node-"+key);
  button.focus({preventScroll:true});
  button.scrollIntoView({block:"nearest",behavior:"instant"});
}
function initRunStages(){
  const board=$("flow-stages");
  for(const key of stageOrder){
    const header=$("run-stage-header").content.firstElementChild.cloneNode(true);
    header.querySelector("h3").textContent=runStages[key];
    $("run-stage-"+key).prepend(header);
  }
  board.addEventListener("focusin",event=>{
    if(rt.followStep&&event.target.closest("[data-run-panel]")){rt.followStep=false;syncRunStages();}
  });
  $("run-follow").onclick=()=>{
    rt.followStep=!rt.followStep;syncRunStages();
  };
}

function initRuntime(){
  initTerminalShell();
  initRunStages();
  rt.ready=true;
  QuantRun.init();
}
function refreshRuns(){return QuantRun.refresh();}
function renderLedger(){QuantRun.ledger();}
function renderRuntime(){QuantRun.render();}
function renderTerminalChart(){QuantRun.chart();}
function quantity(q){return numeric(q)?Number(q).toLocaleString("en-US",{maximumFractionDigits:12}):"—";}

function sizingConstraintLabel(key){
  const limits={slider:"开仓预算",launch_cap:"任务名义金额上限",system_cap:"系统名义金额上限",depth:"盘口可用深度",gate_risk_limit:"交易所风险限额",
    exchange_max:"交易所单笔最大数量",loss_budget:"单笔亏损预算",stop_collateral:"止损保证金"};
  return limits[key]||(typeof PositionSizing!=="undefined"&&PositionSizing.methods[key]?.title)||readableReason(key);
}
const unitSuffix={price:" USDT",usdt:" USDT",bps:" bp",get contracts(){return " "+runtimeQuantityUnit();},count:" 个",ratio:" 倍",fraction:"%"};
function measure(value,unit,derived=false){
  if(value===null||value===undefined)return "—";
  if(typeof value==="boolean")return value?"是":"否";
  if(typeof value==="string"&&!numeric(value))return ({fresh:"新鲜",stale:"过期",missing:"缺失",future:"时间异常",unavailable:"不可用"})[value]||value;
  if(!numeric(value))return "—";
  const n=Number(value)*(unit==="fraction"?100:1);
  const digits=unit==="price"&&!derived?15:unit==="count"?12:8;
  return n.toLocaleString("en-US",{maximumSignificantDigits:digits})+(unitSuffix[unit]||"");
}
function marketClock(stamp){
  return numeric(stamp)&&Number(stamp)>0?timeFmt(stamp,{month:"2-digit",day:"2-digit",hour:"2-digit",minute:"2-digit",second:"2-digit",timeZoneName:"short"}):"时间未记录";
}
const scoreValueFormat=new Intl.NumberFormat("zh-CN",{maximumFractionDigits:4});
const tinyScoreFormat=new Intl.NumberFormat("zh-CN",{maximumSignificantDigits:4,notation:"scientific"});
const scorePriceFormat=new Intl.NumberFormat("zh-CN",{maximumSignificantDigits:10});
const formatScoreValue=value=>Number.isFinite(value)?
  (value!==0&&Math.abs(value)<.00005?tinyScoreFormat:scoreValueFormat).format(value):"—";
const signedScore=value=>Number.isFinite(value)?(value>0?"+":"")+formatScoreValue(value):"—";
const scorePrice=value=>Number.isFinite(value)?scorePriceFormat.format(value)+" USDT":"—";
function kellyCostSummary(costs){
  if(!costs)return "";
  const fields=[];
  const venue=typeof runtimeExchangeName==="function"?runtimeExchangeName():"Gate";
  const fees={gate_account:venue+" 账户 Taker 费率",gate_contract:venue+" 合约公开 Taker 费率",
    configured_fallback:"备用估算费率",replay_model:"回测估算费率"};
  if(Number.isFinite(costs.fee_rate))fields.push((fees[costs.fee_source]||"估算费率")+" "+formatScoreValue(100*costs.fee_rate)+"%/边");
  if(Number.isFinite(costs.spread_bps))fields.push((costs.spread_source==="replay_model"?"回测设定点差":"盘口点差")+" "+formatScoreValue(costs.spread_bps)+" bp");
  for(const [key,label] of [["entry","预计开仓滑点"],["exit","预计平仓滑点"]]){
    const value=costs[key+"_slippage_bps"];
    if(!Number.isFinite(value))continue;
    const sources={gate_order_book:key==="entry"?"当前开仓侧盘口":"当前平仓侧盘口",
      configured_fallback:"备用估值",replay_model:"回测设定"};
    const source=sources[costs[key+"_slippage_source"]];
    fields.push(label+" "+formatScoreValue(value)+" bp"+(source?"（"+source+"）":""));
  }
  if(costs.entry_depth_limited&&Number.isFinite(costs.entry_fillable_contracts)&&Number.isFinite(costs.contracts)){
    const unit=typeof runtimeQuantityUnit==="function"?runtimeQuantityUnit():"张";
    fields.push("限价内当时可成交约 "+formatScoreValue(costs.entry_fillable_contracts)+" "+unit+" / 计划 "+formatScoreValue(costs.contracts)+" "+unit);
  }
  return fields.join(" · ");
}
function readableReason(raw){return QuantEvidence.reason(raw)||reasons[raw]||raw||"—";}
