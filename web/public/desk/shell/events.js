"use strict";
function eventRows(container,items,empty) {
  container.replaceChildren();
  if (!items.length) {container.append(el("p",empty,"empty"));return;}
  for(const item of items) {
    const row=el("article",undefined,"feed-row"),body=el("div"),kind=Object.hasOwn(biases,item.bias)?item.bias:"neutral";
    row.append(el("span",biases[kind],"bias "+kind));
    let url;
    try{url=new URL(item.url);}catch{url=null;}
    const live=url && ["https:","http:"].includes(url.protocol);
    const title=el(live?"a":"p",String(item.title||"来源未提供标题"),"feed-title");
    if(live){title.href=url.href;title.target="_blank";title.rel="noopener noreferrer";}
    const time=t=>timeFmt(t,{year:"numeric",month:"2-digit",day:"2-digit",hour:"2-digit",minute:"2-digit"});
    const details=[item.source,(item.historical?"历史 · ":"")+time(item.published_at)];
    if(container.id==="full-feed"&&item.seen)details.push("首次读取 "+time(item.seen));
    if(container.id==="full-feed"&&item.reason)details.push(item.reason);
    body.append(title,el("p",details.filter(Boolean).join(" · "),"feed-meta"));row.append(body);container.append(row);
  }
}
for(const b of all("[data-filter]")) b.addEventListener("click",()=>{
  state.filter=b.dataset.filter;
  for(const a of all("[data-filter]")){a.classList.toggle("selected",a===b);a.setAttribute("aria-pressed",String(a===b));}renderEvents();
});


let eventFeed=null,loadingEvents=false,eventPage=40;
const feedSource=$("event-source"),feedQuery=$("event-query");
function renderEvents(){
  const feed=eventFeed||state.overview?.events||{},items=feed.items||[];
  eventRows($("mini-feed"),items.slice(0,2),"暂无已采集的事件");
  if($("view-events").hidden)return;
  const q=feedQuery.value.trim().toLowerCase();
  const filtered=items.filter(r=>(state.filter==="all"||r.bias===state.filter)&&(!feedSource.value||feedSource.value===r.source)&&
    (!q||r.title.toLowerCase().includes(q)));
  eventRows($("full-feed"),filtered.slice(0,eventPage),loadingEvents?"正在读取…":"当前筛选下暂无事件");
  $("event-more").hidden=eventPage>=filtered.length;
  $("event-refresh").hidden=state.readOnly;
  $("event-refresh").disabled=loadingEvents;
  txt("event-updated",feed.updated_at?"上次读取 "+shortDate(feed.updated_at):"历史日历");
  const status=({ok:"公开来源已同步",partial:"部分来源未同步或已过期",history:"内置历史与本地采集"})[feed.status]||"正在读取";
  txt("event-status",status+" · "+filtered.length+" 条");
}
async function loadEvents(refresh=false){
  if(!state.user||loadingEvents)return;
  loadingEvents=true;renderEvents();
  txt("event-notice",refresh?"正在读取 Gate 公告、CoinDesk 和美联储公开来源…":"");
  try{
    const data=await QuantDesk.read(refresh?"events/refresh":"events",refresh?{}:undefined);
    eventFeed=data;
    const saved=feedSource.value;
    feedSource.replaceChildren(new Option("全部来源",""));
    for(const key of [...new Set(data.items.map(r=>r.source))].sort())feedSource.add(new Option(key,key));
    if([...feedSource.options].some(o=>o.value===saved))feedSource.value=saved;
    const missing=data.missing?.length?"未同步或已过期 · "+data.missing.join("、")+"。":"";
    txt("event-notice",missing+"历史日历包含 BLS 首发值和美联储利率决议。标题分类仅供查阅，策略使用回测快照中可核验的事件。");
  }catch(e){txt("event-notice",e.message);}
  finally{loadingEvents=false;renderEvents();}
}
feedQuery.oninput=feedSource.onchange=()=>{eventPage=40;renderEvents();};
$("event-refresh").onclick=()=>loadEvents(true);
$("event-more").onclick=()=>{eventPage+=40;renderEvents();};
