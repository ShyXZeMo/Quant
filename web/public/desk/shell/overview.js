"use strict";

// The chart may show an in-progress trade price. Keep the closed snapshot
// consumed by indicators and position sizing untouched.
const overviewStream=(()=>{
  let key="",stop=null,tick=null,mode="";
  function render(){
    if(!tick||$("view-overview").hidden)return;
    const {bar,as_of}=tick,m=state.overview?.market;
    const stale=mode==="stale",pill=$("sync-status");
    txt("market-price",quoteFmt(bar.close));
    txt("price-unit","USDT · "+(stale?"上次价格":mode==="sample"?"示例价":"最新价"));
    txt("updated-clock",timeFmt(as_of));
    pill.className="status-pill "+(stale?"warn":"ok");
    const label=stale?"行情重连中":mode==="sample"?"示例行情":mode==="rest"?"行情补读中":"实时行情";
    if(pill.textContent!==label)pill.replaceChildren(el("i"),document.createTextNode(label));
    if(m?.symbol!==tick.symbol||m.exchange!==tick.exchange)return;
    const first=m.candles?.[0];
    if(first?.ts===bar.ts-86400&&first.open>0){
      const change=(bar.close/first.open-1)*100;
      txt("price-change",pct(change,true)+" · 24h");signStyle($("price-change"),change);
    }
    if(numeric(m.high_24h))txt("m-high",quoteFmt(Math.max(bar.high,m.high_24h)));
    if(numeric(m.low_24h))txt("m-low",quoteFmt(Math.min(bar.low,m.low_24h)));
  }
  function sync(){
    const symbol=state.symbol,exchange=QuantDesk.venue();
    const id=state.user&&!$("view-overview").hidden&&QuantDesk.network()!=="archive"?
      [QuantDesk.selected(),exchange,symbol].join("/"):"";
    if(key===id)return;
    stop?.();key=id;tick=stop=null;mode="";
    if(!key)return;
    stop=QuantLive.watch({symbol,exchange,interval:"5m"},next=>{
      if(key!==id)return;
      const rolled=tick&&next.bar.ts>tick.bar.ts;
      tick=next;render();drawChart();
      if(rolled)setTimeout(()=>{if(key===id)refreshOverview();},3000);
    },next=>{mode=next;if(next==="stale")render();});
  }
  return {sync,render,bar:()=>tick?.bar};
})();
function renderOverview() {
  const data = state.overview || {};
  const m = data.market || {}, q = m.quote || {};
  const bars = m.candles || [];
  const price = numeric(q.mark_price) ? q.mark_price : numeric(q.bid) && numeric(q.ask) ? (Number(q.bid) + Number(q.ask))/2 : bars.at(-1)?.close;
  const priceType=numeric(q.mark_price)?"标记价":numeric(q.bid)&&numeric(q.ask)?"盘口中间价":bars.length?"收盘价":"";
  txt("market-platform",QuantDesk.platform()+" · "+QuantDesk.label()+" · USDT 本位永续");
  txt("instrument-name",state.symbol.replace(/_USDT$/," / USDT"));
  const coin=$("coin-mark");coin.classList.toggle("other-coin",state.symbol!=="ETH_USDT");
  if(state.symbol==="ETH_USDT")coin.replaceChildren(el("i"));else coin.textContent=Array.from(state.symbol.replace(/_USDT$/,"")).slice(0,2).join("");
  txt("market-price",quoteFmt(price));txt("price-unit","USDT"+(priceType?" · "+priceType:""));
  txt("price-change", pct(m.change_24h_pct,true) + (numeric(m.change_24h_pct) ? " · 24h" : "")); signStyle($("price-change"),m.change_24h_pct);
  txt("m-high",quoteFmt(m.high_24h));txt("m-low",quoteFmt(m.low_24h));
  txt("m-funding", numeric(q.funding_rate) ? fmt(q.funding_rate*100,4)+"%" : "—");
  $("m-funding").title = q.next_funding ? "下次结算 " + shortDate(q.next_funding) : "";
  txt("m-oi",numeric(q.oi) ? Intl.NumberFormat("zh-CN",{notation:"compact",maximumFractionDigits:2}).format(q.oi) : "—");
  txt("m-oi-unit",runtimeQuantityUnit(state.symbol));
  $("m-oi").title = numeric(q.oi) ? fmt(q.oi,1)+" "+runtimeQuantityUnit(state.symbol) : "";
  renderTradingOverview();
  const current = !m.stale && numeric(q.ts) && Date.now()/1000 - Number(q.ts) < 90;
  const pill = $("sync-status");
  pill.className = "status-pill " + (current ? "ok" : "warn");
  pill.replaceChildren(el("i"),document.createTextNode(QuantDesk.network()==="mainnet"?(current ? "行情已连接" : bars.length ? "历史行情" : "等待行情"):QuantDesk.label()));
  txt("updated-clock",timeFmt(q.ts || data.now));
  overviewStream.sync();overviewStream.render();
  renderPaperBinding();renderEvents();renderRuntime();drawChart();
}

function renderTradingOverview(){QuantRun.overview();}
$("market-direction-horizon").onchange=renderTradingOverview;

async function refreshOverview() {
  overviewStream.sync();
  if (state.marketFlight) return;
  const controller=new AbortController(), selected=state.symbol;
  state.marketFlight=controller; $("refresh").disabled = true;
  try {
    const config=runPreviewRiskConfig();
    const data=await api(riskOverviewUrl(selected,config),undefined,controller);
    if(controller!==state.marketFlight||selected!==state.symbol)return;
    if((data.market?.symbol||"ETH_USDT")!==selected)throw new Error("返回的行情合约不匹配");
    state.overview=data;
    renderOverview();notice("");
  } catch (error) {
    if(controller!==state.marketFlight)return;
    notice("行情同步失败 · "+error.message);
    $("sync-status").className = "status-pill warn";
    $("sync-status").replaceChildren(el("i"),document.createTextNode("同步中断"));
    overviewStream.render();
    if (!state.overview) txt("chart-empty","行情暂时不可用，请稍后刷新。");
  } finally { if(controller===state.marketFlight){state.marketFlight=null;$("refresh").disabled=false;updateDraftAtrPreview();} }
}
function recognizedSymbol(input){
  const value=input.value.trim();
  const symbol=state.symbols.has(value)?value:value.toUpperCase();
  if(state.symbols.has(symbol)){input.value=symbol;input.setCustomValidity("");return symbol;}
  input.setCustomValidity("请选择当前平台合约列表中的 USDT 永续合约");input.reportValidity();return null;
}
let nextCatalogRefresh=0;
async function loadSymbols(){
  if($("symbol-retry").disabled)return;
  $("symbol-retry").disabled=true;
  nextCatalogRefresh=Date.now()+30000;
  try {
  const venue=QuantDesk.venue();
  const data=await api("/api/symbols?exchange="+encodeURIComponent(venue));
  if(venue!==QuantDesk.venue()||data.exchange!==venue)return;
  if(!Array.isArray(data.symbols)||!data.symbols.length)throw new Error("合约目录暂不可用");
  const symbols=data.symbols.filter(s=>typeof s==="string"&&s.endsWith("_USDT"));
  if(!symbols.length)throw new Error("合约目录为空");
  state.symbols=new Set(symbols);
  configureContract($("paper-symbol").value||"ETH_USDT");
  if(symbols.length>3)nextCatalogRefresh=Date.now()+600000;
  const fragment=document.createDocumentFragment();
  for(const s of state.symbols){const op=el("option");op.value=s;fragment.append(op);}
  $("symbol-catalog").replaceChildren(fragment);
  updateDraftAtrPreview();
  if(state.account)renderAccount();
  $("symbol-retry").hidden=!data.fallback;
  }catch(error){$("symbol-retry").hidden=false;throw error;}
  finally{$("symbol-retry").disabled=false;}
}
$("symbol-retry").addEventListener("click",()=>loadSymbols().catch(error=>notice(error.message)));
function selectMarket(symbol){
  if(!state.symbols.has(symbol))return;
  $("market-symbol").value=symbol;
  if(state.symbol===symbol)return;
  state.marketFlight?.abort();state.marketFlight=null;
  state.symbol=symbol;state.chartIndex=null;state.chartArea=null;
  state.overview={...state.overview,market:{symbol,candles:[]}};
  $("chart").setAttribute("aria-label",symbol+" 五分钟蜡烛图及成交量");
  txt("chart-inspect","正在加载 "+symbol);renderOverview();renderAccount();refreshOverview();
}
$("market-symbol").addEventListener("input",()=>$("market-symbol").setCustomValidity(""));
$("market-form").addEventListener("submit",e=>{e.preventDefault();const symbol=recognizedSymbol($("market-symbol"));if(symbol)selectMarket(symbol);});
$("market-symbol").addEventListener("change",()=>{const value=$("market-symbol").value.trim();if(state.symbols.has(value))selectMarket(value);});
$("refresh").addEventListener("click",async()=>{
  await refreshOverview();
  try{
    if(!state.csrf)setSession(await api("/api/session"));
    refreshRuns();
    if(!state.profileBusy)await fetchProfiles();
    await loadSymbols();
  }catch(error){notice("刷新未完成 · "+error.message);}
});

function selectedBars() {
  const rows = (state.overview?.market?.candles || []).filter(b=>[b.ts,b.open,b.high,b.low,b.close,b.volume].every(numeric));
  const forming=overviewStream.bar();
  if (!rows.length) return [];
  if(forming?.ts===Number(rows.at(-1).ts)+300)rows.push(forming);
  const end = Number(rows.at(-1).ts)+300;
  return rows.filter(b=> Number(b.ts) >= end-state.range*3600);
}
const overviewTip=createCandleTip("overview-candle-tip",undefined,{escape:dismissOverview,
  leave:e=>{if(e.relatedTarget!==$("chart"))dismissOverview();}});
$("chart-wrap").append(overviewTip.box);
const overviewPress=chartLongPress(inspectOverview);
function inspectOverview(ev){
  const area=state.chartArea;
  if(!area||overviewTip.floating.dragging)return;
  const x=ev.clientX-$("chart").getBoundingClientRect().left;
  state.chartIndex=x<area.left||x>=area.right?null:Math.floor((x-area.left)/(area.right-area.left)*area.count);
  drawChart();
}
function dismissOverview(ev){
  if(overviewTip.floating.contains(ev?.relatedTarget)||ev?.pointerType==="touch"&&ev.type==="pointerleave")return;
  overviewPress.cancel();overviewTip.floating.cancel();delete overviewTip.box.dataset.edge;
  if(state.chartIndex!==null){state.chartIndex=null;drawChart();}
}
function drawChart() {
  const canvas = $("chart"); const rect = canvas.getBoundingClientRect();
  if (!rect.width || !rect.height) return;
  const width = rect.width, height = rect.height, dpr = Math.min(window.devicePixelRatio || 1, 3);
  const pixelW = Math.round(width*dpr), pixelH = Math.round(height*dpr);
  if (canvas.width !== pixelW || canvas.height !== pixelH) {canvas.width=pixelW;canvas.height=pixelH;}
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  ctx.setTransform(dpr,0,0,dpr,0,0);ctx.clearRect(0,0,width,height);
  const bars=selectedBars();$("chart-empty").hidden=!!bars.length;
  overviewTip.box.hidden=true;canvas.removeAttribute("aria-describedby");
  if (!bars.length) {state.chartArea=null;txt("chart-empty","暂无可用的已收盘 K 线");return;}
  const labelWidth=Math.max(62,fmt(bars.at(-1).close).length*6.3+10);
  const left=6,right=width-labelWidth,top=13,bottom=height-20,priceBottom=top+(bottom-top)*.74;
  const count=bars.length, span=right-left, slot=span/count, body=Math.max(1,Math.min(slot*.72,13));
  const low=Math.min(...bars.map(b=>Number(b.low))),high=Math.max(...bars.map(b=>Number(b.high)));
  const padding=Math.max((high-low)*.1,high*.0001,Number.EPSILON),lo=low-padding,hi=high+padding;
  const vol=Math.max(1,...bars.map(b=>Number(b.volume)));
  const px=(i)=>left+(i+.5)*slot,py=(p)=>priceBottom-(p-lo)/(hi-lo)*(priceBottom-top);
  const drawLine=(x1,y1,x2,y2,color,width=1)=>{ctx.beginPath();ctx.strokeStyle=color;ctx.lineWidth=width;ctx.moveTo(x1,y1);ctx.lineTo(x2,y2);ctx.stroke();};
  ctx.font="10px Consolas, monospace";ctx.textBaseline="middle";
  for(let i=0;i<5;i++){const y=top+(priceBottom-top)*i/4;drawLine(left,y,right,y,"#2a2e29");ctx.fillStyle="#899185";ctx.fillText(fmt(hi-(hi-lo)*i/4),right+5,y);}
  for(let i=0;i<count;i++) {
    const b=bars[i],up=Number(b.close)>=Number(b.open),color=up?"#b2db83":"#dc827e",x=px(i);
    drawLine(x,py(b.high),x,py(b.low),color,Math.max(1,Math.min(body/5,1.5)));
    ctx.fillStyle=color;ctx.fillRect(x-body/2,Math.min(py(b.close),py(b.open)),body,Math.max(1,Math.abs(py(b.close)-py(b.open))));
    const vh=(bottom-priceBottom-8)*b.volume/vol;ctx.fillStyle=up?"#51663e":"#6c4742";ctx.fillRect(x-body/2,bottom-vh,body,Math.max(1,vh));
  }
  drawLine(left,priceBottom+5,right,priceBottom+5,"#373d35");
  const ticks=Math.min(count,width<500?4:6);
  for(let i=0;i<ticks;i++){const idx=Math.round((count-1)*i/Math.max(1,ticks-1)),x=px(idx);ctx.textAlign=i===0?"left":i===ticks-1?"right":"center";ctx.fillStyle="#90998b";ctx.fillText(timeFmt(bars[idx].ts,{hour:"2-digit",minute:"2-digit"}),x,bottom+12);}
  ctx.textAlign="left";
  const last=bars.at(-1),y=py(last.close);
  ctx.setLineDash([3,3]);drawLine(left,y,right,y,"#839759");ctx.setLineDash([]);
  ctx.fillStyle="#c4f75a";ctx.fillRect(right,y-8,labelWidth,16);ctx.fillStyle="#1b220f";ctx.fillText(fmt(last.close),right+3,y);
  state.chartArea={left,right,count};
  if (state.chartIndex!==null) {
    const i=Math.max(0,Math.min(count-1,state.chartIndex)),b=bars[i],x=px(i);ctx.setLineDash([3,3]);drawLine(x,top,x,bottom,"#b1b8ac");ctx.setLineDash([]);
    overviewTip.show(b,{left,right,top,bottom},x,py(b.close),overviewPress.held);
    canvas.setAttribute("aria-describedby",overviewTip.box.id);
  }
  const forming=last===overviewStream.bar();
  txt("chart-inspect",QuantDesk.platform()+" · "+(forming?(count-1)+" 根已收盘 · 末根形成中":count+" 根已收盘 K 线")+
    " · "+(state.overview?.market?.candles_stale?"历史数据 · ":"")+shortDate(last.ts));
  canvas.setAttribute("aria-label",state.symbol+" "+state.range+" 小时五分钟 K 线，区间最高 "+fmt(high)+"，最低 "+fmt(low)+"。方向键逐根查看。");
}
for (const button of all("[data-range]")) button.addEventListener("click",()=>{
  state.range=Number(button.dataset.range);state.chartIndex=null;
  for(const b of all("[data-range]")){b.classList.toggle("selected",b===button);b.setAttribute("aria-pressed",String(b===button));}
  drawChart();
});
$("chart").addEventListener("pointerdown",e=>{
  if(e.pointerType==="touch"){dismissOverview();overviewPress.arm(e);}
});
$("chart").addEventListener("pointermove",e=>e.pointerType==="touch"?overviewPress.move(e):inspectOverview(e));
$("chart").addEventListener("pointerup",e=>{if(e.pointerType==="touch"){if(overviewPress.held)overviewPress.cancel();else dismissOverview();}});
document.addEventListener("pointerdown",e=>{if(!overviewTip.box.hidden&&e.target!==$("chart")&&!overviewTip.floating.contains(e.target))dismissOverview();});
for(const event of ["pointerleave","pointercancel","blur"])$("chart").addEventListener(event,dismissOverview);
$("chart").addEventListener("contextmenu",e=>{if(e.pointerType==="touch"||overviewPress.held)e.preventDefault();});
$("chart").addEventListener("keydown",e=>{if(e.key==="Escape")dismissOverview();if(e.key!=="ArrowLeft"&&e.key!=="ArrowRight")return;
  e.preventDefault();const n=selectedBars().length;state.chartIndex=Math.max(0,Math.min(n-1,(state.chartIndex??n-1)+(e.key==="ArrowLeft"?-1:1)));drawChart();});
if (window.ResizeObserver) new ResizeObserver(drawChart).observe($("chart-wrap")); else window.addEventListener("resize",drawChart);
