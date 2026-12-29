"use strict";

function showReport(tab){
  if(tab!=="orders")state.orders?.closePrints?.();
  $("report-orders").hidden=tab!=="orders";
  for(const button of document.querySelectorAll("[data-report]")){
    button.setAttribute("aria-pressed",String(button.dataset.report===tab));
  }
  for(const part of $("result").children){
    if(part.matches("h3,.replay-range,.market-replacements"))continue;
    const group=part.matches(".work-details")?"metrics":part.matches(".qx-inspector,.qx-report-jump")?"evidence":part.matches(".dd-study:not(.equity-chart),.dd-missing")?"drawdown":
      part.matches("details,.replay-exports")?"data":"metrics";
    part.hidden=tab!==group;
    if(group==="evidence"&&tab===group&&part.matches("details"))part.open=true;
  }
}
function jobPhase(job){
  const preview=ResearchProgress.title(job);
  if(preview)return preview;
  if(job.profile?.projection){
    if(job.market?.phase==="loading"){
      const {reused,fetched}=job.market;
      if(job.signal_source&&reused+fetched<job.total_bars)return "读取历史行情";
      return "计算信号与校准模型";
    }
    if(job.market?.phase==="writing")return "校验撮合数据";
  }
  return ({waiting:"排队中",checking:"核对缓存",loading:"准备行情",writing:"校验行情"})[job.market?.phase]||
    (job.status==="queued"?"排队中":"计算中");
}
function marketSummary(job){
  const {reused=0,fetched=0}=job.market||{};
  return "复用 "+number(reused,0)+" 根 · "+(job.source==="sample"?"生成 ":"新增 ")+number(fetched,0)+" 根";
}
function summaryActions(job){
  state.orders?.attach(null);
  if(state.section==="replay"&&state.tester){
    window.GateIntraday?.open({archiveOmitted:true,summaryOnly:true,symbol:job.symbol,exchange:job.exchange});
  }
  $("status").textContent="历史汇总";
  const actions=node("div",undefined,"replay-exports");
  if(state.session?.can_write){
    const again=node("button","按原配置重新回测","button primary");
    again.type="button";
    again.onclick=()=>mutate(async scope=>{
      const selection=state.selection;
      again.disabled=true;
      try{
        const next=await api("/api/job/rerun",{id:job.id});
        if(state.scope!==scope||state.selection!==selection)return;
        if(!next.id||next.id===job.id)throw new Error("未能生成新的回测任务。");
        location.hash="#job="+next.id;
        listJobs().catch(()=>{});
      }finally{again.disabled=false;}
    });
    actions.append(again);
  }
  const save=node("button","下载汇总 JSON","button secondary");
  save.type="button";
  save.onclick=()=>downloadBlob(new Blob([JSON.stringify(job.result)],{type:"application/json"}),
    (job.exchange||"gate")+"-"+job.symbol+"-"+job.id+"-summary.json");
  actions.append(save);
  const box=$("result");
  box.insertBefore(actions,box.querySelector(".result-metrics"));
}
function renderJob(job){
  if(!active(job))ResearchProgress.clear(job.status!=="done");
  state.job=job;$("status").textContent=job.reused_report?"历史报告 · "+stamp(job.completed_at):titles[job.status]||job.status;
  $("fresh").hidden=!(job.reused_report);
  $("report-tabs").hidden=$("report-orders").hidden=true;
  state.toolbar?.render(job);
  if(job.status==="done"&&job.result){
    renderResult(job);
    if(job.summary_only)summaryActions(job);
    else if(job.result.kind!=="intrabar_gap_v1"){
      const actions=node("div",undefined,"replay-exports");
      const save=node("button","下载报告 JSON","button secondary");
      save.type="button";
      save.onclick=()=>downloadBlob(new Blob([JSON.stringify(job.result)],{type:"application/json"}),
        (job.exchange||"gate")+"-"+job.symbol+"-"+job.id+(job.result.mark_estimate?"-estimate":"")+".json");
      const box=$("result");
      if(job.result.order_fills?.length){
        const orders=node("button","导出成交订单","button secondary");
        orders.type="button";
        orders.onclick=()=>exportCSV(researchOrders.csv(job.result.order_fills),
          (job.exchange||"gate")+"-"+job.symbol+"-"+job.id+(job.result.mark_estimate?"-estimate":"")+"-orders.csv");
        actions.append(orders);
      }
      for(const group of box.querySelectorAll(".replay-exports")){
        actions.append(...group.children);
        group.remove();
      }
      actions.append(save);box.insertBefore(actions,box.querySelector("details"));
      $("report-tabs").hidden=false;
      state.orders?.attach(job,state.section==="replay"&&state.tester);
      showReport(state.toolbar?.reportTab()||(job.result.order_fills?.length?"orders":"metrics"));
    }
  }
  else if(active(job)){
    if(!ResearchProgress.sync(job))$("result").replaceChildren(ResearchProgress.render(job));
  }else{
    $("result").replaceChildren(node("p",displayNote(job.error||titles[job.status]||"报告暂不可用。"),"form-note"));
    if(calibrated(job.profile))$("result").prepend(node("h3",job.profile.name+" · "+job.symbol));
  }
  syncButtons();
}
function jobButton(row){
  const open=node("button",undefined,"job-row");
  open.type="button";open.classList.toggle("selected",row.id===state.selected);
  const label=node("span");
  const tag=row.summary_only?"仅汇总":row.estimated_marks?"临时估算":row.revised_from?"官方重算":"";
  label.append(node("b",(tag?tag+" · ":"")+(row.name||row.symbol)),node("small",row.symbol+QuantExecution.groupNote(row)+" · "+displayTime(row.start)+" → "+displayTime(row.end)+" 北京时间"));
  const metrics=row.result||row,completed=row.status==="done",hasReturn=completed&&Number.isFinite(metrics.return_pct);
  const value=node("strong",hasReturn?percent(metrics.return_pct):active(row)?jobPhase(row):titles[row.status]||row.status);
  if(active(row))value.dataset.direction="working";
  if(hasReturn)value.dataset.direction=metrics.return_pct>0?"gain":metrics.return_pct<0?"loss":"flat";
  const info=node("span",undefined,"job-info");
  info.append(value,node("small",active(row)?
    (row.market?.phase?marketSummary(row):row.progress):completed&&Number.isFinite(metrics.trades)?number(metrics.trades,0)+" 笔平仓":hasReturn?"净收益率":""));
  open.append(label,info,node("span","›","job-arrow"));
  open.onclick=()=>{location.hash="#job="+row.id;};
  return open;
}
function reportStart(){
  if(state.selected||state.toolbar?.ownsReport())return;
  const box=$("result"),recent=state.jobs.slice(0,3);
  box.replaceChildren(node("p",recent.length?"选择一份近期报告，或按当前设置运行回测。":
    "选择策略、合约和日期运行回测，完成后可查看绩效、研究回撤并导出报告。","form-note"));
  for(const row of recent)box.append(jobButton(row));
  if(recent.length){
    const link=node("a","查看回测记录 →","text-link");link.href="#records";box.append(link);
  }
}
function matchingJobs(jobs,query,status){
  const term=query.trim().toLowerCase();
  return jobs.filter(row=>(!status||(status==="active"?active(row):row.status===status))&&
    [row.name,row.symbol,displayTime(row.start),displayTime(row.end)].join(" ").toLowerCase().includes(term));
}
function renderHistory(){
  const list=$("history");list.replaceChildren();
  const rows=matchingJobs(state.jobs,$("history-query").value,$("history-status").value);
  $("history-count").textContent="显示 "+rows.length+" / 已加载 "+state.jobs.length;
  $("more-jobs").hidden=!state.moreJobs;
  $("more-jobs").disabled=state.listing;
  if(!rows.length)list.append(node("p",state.jobs.length?"已加载的记录中没有匹配项。":"暂无回测记录。","empty"));
  for(const row of rows){
    const item=node("div",undefined,"job-record");
    item.append(jobButton(ResearchFollows.owns(row.id)?{...row,name:"首轮 · "+(row.name||row.symbol)}:row));
    if(!active(row)&&!ResearchFollows.owns(row.id)&&state.session?.can_write){
      const del=node("button","删除","job-delete");del.type="button";del.setAttribute("aria-label","删除 "+(row.name||row.symbol)+" "+displayTime(row.start)+" 回测");
      del.disabled=state.busy;
      del.onclick=()=>{if(window.confirm("删除这份回测记录和报告？"))removeJob(row.id);};
      item.append(del);
    }
    list.append(item);
  }
  syncButtons();
}
let historyTimer;
function watchHistory(){
  clearTimeout(historyTimer);
  if(document.hidden||state.section!=="records"||!state.session?.authenticated||!state.jobs.some(active))return;
  const scope=state.scope;
  historyTimer=setTimeout(async()=>{
    if(scope!==state.scope||state.section!=="records"||document.hidden)return;
    // Preserve loaded pages and the current search when jobs leave the queue.
    const version=state.listRequest;
    const pending=state.jobs.filter(active).slice(0,8);
    await Promise.allSettled(pending.map(async row=>{
      const next=await read("/api/job/status?id="+encodeURIComponent(row.id));
      if(scope===state.scope&&version===state.listRequest)Object.assign(row,next);
    }));
    if(scope!==state.scope||version!==state.listRequest)return;
    renderHistory();watchHistory();
  },3000);
}
async function listJobs(more=false){
  const request=++state.listRequest,scope=state.scope;
  const offset=more?state.jobs.length:0;
  state.listing=true;$("more-jobs").disabled=true;
  try{
    const data=await read("/api/jobs"+(offset?"?offset="+offset:""));
    if(request!==state.listRequest||scope!==state.scope)return;
    const rows=data.research_jobs??[];
    state.moreJobs=rows.length===8;
    const combined=more?[...state.jobs,...rows]:rows;
    state.jobs=[...new Map(combined.map(row=>[row.id,row])).values()];
    renderHistory();reportStart();watchHistory();
  }finally{
    if(request===state.listRequest){state.listing=false;$("more-jobs").disabled=false;}
  }
}
async function poll(id,selection){
  if(selection!==state.selection)return;
  try{
    const job=await read("/api/job?id="+encodeURIComponent(id));
    if(selection!==state.selection)return;
    const wasRunning=active(state.job)||active(state.jobs.find(row=>row.id===id));
    renderJob(job);
    if(!active(job)){
      if(wasRunning)await listJobs();
      return;
    }
  }catch(error){
    if(selection!==state.selection)return;
    if([400,401,403,404].includes(error.status)){ResearchProgress.clear();$("status").textContent="无法读取";$("result").textContent=error.message;return;}
    $("status").textContent="读取报告失败 · "+error.message+"，正在重试";
  }
  if(selection===state.selection)state.timer=setTimeout(()=>poll(id,selection),document.hidden?5000:1000);
}
function view(id,job=null,automatic=false){
  if(!automatic)state.toolbar?.openJob(id);
  if(!automatic)window.ResearchLayout?.reveal("tester");
  stopPolling();state.selected=id;state.job=null;renderHistory();$("fresh").hidden=$("report-tabs").hidden=true;
  $("report-orders").hidden=true;
  if(!automatic)state.orders?.attach(null);
  state.toolbar?.summary(null);
  if(job){renderJob(job);if(!active(job))return;}
  else {$("status").textContent="读取中";$("result").textContent="正在读取所选任务…";}
  poll(id,state.selection);
}
async function mutate(run){
  if(!state.session?.can_write||state.busy)return;
  const scope=state.scope;
  state.busy=true;syncButtons();$("message").textContent="";
  try{await run(scope);}
  catch(error){
    if(scope===state.scope){
      if([401,403].includes(error.status))await session().catch(()=>{});
      $("message").textContent=error.message;
    }
  }finally{if(scope===state.scope){state.busy=false;renderHistory();}}
}
function backtestBody(fresh=false,allHistory=false,align=true){
  const p=profile();
  if(align)syncWindow();
  const start=instant("start"),end=instant("end");
  if(!p)throw new Error("请选择回测策略。");
  const issue=allHistory?"":checkDates(p);
  if(issue)throw new Error(issue);
  const symbol=contractFor(p)||$("symbol").value.trim().toUpperCase();
  if(!/^[A-Z0-9_]{1,40}$/.test(symbol))throw new Error("请填写有效的合约代码。");
  const exchange=researchExchange(),archive=p?.projection||frozenSource(p)||externalHistory(p)?null:QuantDesk.archive();
  if(archive&&archive.instrument.symbol!==symbol)throw Error("所选归档为 "+archive.instrument.symbol+"，请更换策略或行情。");
  const body={symbol,exchange,start,end,prefer_existing:!fresh};
  if(!clocks.group.box.hidden)Object.assign(body,clocks.group.params(true));
  if(!p.execution_modules?.calibrated)body.runtime=clocks.read();
  if(externalHistory(p))body.signal_source=exchange;
  else if(publicModel(p))body.workspace_snapshot=true;
  if(tradeArchive(p))body.trade_archive=tradeArchive(p).id;
  if(!archive)body.sample_seconds=Number(clocks.sample.value);
  const input=researchProfile(p);
  if(input===p&&$("profile").value!==DRAFT){
    if(!Number.isInteger(state.revision))throw new Error("未读取到策略库版本，请刷新后重试。");
    body.strategy_id=p.id;body.revision=state.revision;
  }else body.profile=input;
  const options=state.toolbar?.settings();
  if(options)body.research_settings=options;
  return body;
}
async function submit(event){
  event.preventDefault();
  if($("submit").disabled)return;
  if(state.toolbar)return state.toolbar.schedule({fresh:event.submitter?.id==="fresh",immediate:true});
  let body;
  try{body=backtestBody(event.submitter?.id==="fresh");}
  catch(error){$("message").textContent=error.message;return;}
  if(state.section==="replay")window.GateIntraday.pause();
  await mutate(async scope=>{
    const job=await api("/api/backtest",body);
    if(scope===state.scope){
      if(location.hash.startsWith("#job="))history.replaceState(null,"","#job="+job.id);
      view(job.id,job);await listJobs();
    }
  });
}
async function removeJob(id){
  await mutate(async scope=>{
    await api("/api/jobs/delete",{id});
    if(scope===state.scope){if(id===state.selected)blankViewer();await Promise.all([listJobs(),ResearchFollows.refresh()]);}
  });
}
async function cancel(){
  const id=state.selected;
  if(!active(state.job)||state.job.external||!state.job.cancellable)return;
  await mutate(async scope=>{
    const job=await api("/api/jobs/cancel",{id});
    if(scope===state.scope){if(id===state.selected)view(id,job);await listJobs();}
  });
}
function markRefreshed(){
  const now=new Date();
  $("updated-clock").dateTime=now.toISOString();
  $("updated-clock").textContent=beijingTime(now.getTime()/1000,true).slice(11);
}
let loading=false;
async function refresh(keepPages=false){
  if(loading)return;loading=true;
  try{
    const info=await session();
    if(!info.authenticated)return;
    const scope=state.scope;
    // Switching browser tabs must not discard the older pages being searched.
    const keepList=keepPages&&(state.listing||state.jobs.length>8);
    const [catalog]=await Promise.all([read("/api/profiles"),keepList?null:listJobs()]);
    if(scope!==state.scope)return;
    const oldRevision=state.revision;
    if(!state.samplingInitialized){
      state.samplingInitialized=true;
      const sample=$("bt-sampling"),network=QuantDesk.network();
      sample.value=network==="sample"?"10":"60";
      if(network==="archive"){
        sample.replaceChildren(new Option("使用归档周期","file"));
        sample.disabled=true;
      }
      const file=QuantDesk.archive();
      if(file){
        state.freeSymbol=$("symbol").value=file.instrument.symbol;
        sample.options[0].textContent=file.interval_secs+" 秒 · 归档周期";
      }
      setExchange(QuantDesk.venue());
      // One debounce for the whole group. Selecting a market should not close
      // the menu or start a separate job for each successive adjustment.
      const refresh=()=>{
        syncWindow();updateHint();
        const large=!state.customDates&&utcSeconds(instant("end"))-selectedStart()>31*86400;
        state.toolbar?.schedule({keepMenu:true,lookup:large});
      };
      sample.onchange=()=>{alignPublicPeriod();refresh();};
      clocks.evaluate.onchange=clocks.matching.onchange=refresh;
      clocks.group.box.onchange=()=>{syncArchivePeriod(profile());refresh();};
      clocks.signal.onchange=()=>{
        const p=profile();
        if(!p?.projection&&!frozenSource(p)&&QuantDesk.network()==="mainnet")setExchange(clocks.signal.value);
        if(!canFollow(p)){state.followLatest=false;state.tail=null;}
        const range=frozenSource(p);
        if(!state.customDates||range&&(selectedStart()<range.start||utcSeconds(instant("end"))>range.until))defaultDates(p);
        else alignPublicPeriod();
        refresh();
      };
    }
    state.componentSources=catalog.component_sources||[];state.profiles=catalogProfiles(catalog);state.equivalents=catalog.equivalent_profiles;state.revision=catalog.revision;
    state.defaults=catalog.research_defaults||{};state.archiveOnly=catalog.archive_only||[];
    const preferred=preferredResearchProfile(catalog.active?.id);
    renderProfiles(preferred);
    const linkedProfile=savedProfileEntry();
    await ResearchFollows.refresh(oldRevision==null&&!keepPages);
    if(scope!==state.scope)return;
    if(!state.selected||!state.job?.reused_report)updateHint();
    if(state.section==="replay"&&!ResearchFollows.linked()&&!state.selected&&!linkedProfile&&!state.toolbar?.ownsReport()){
      const linked=/^#job=([a-f0-9]{32})$/.exec(location.hash);
      const running=state.jobs.find(active);
      if(linked)view(linked[1]);else if(running)view(running.id);
    }
    receiveDraft();
    state.toolbar?.firstLoad(oldRevision,linkedProfile);
    if(!keepList)markRefreshed();
  }catch(error){$("message").textContent=error.message;}
  finally{loading=false;}
}
function start(){
  navigation();
  if(window.ResearchToolbar)state.toolbar=window.ResearchToolbar.create();
  window.ResearchLayout?.init();
  if(window.GateIntraday){
    state.orders=researchOrders.create(window.GateIntraday,$,node,()=>{
      if(!state.job?.result&&!ResearchProgress.showing())return;
      setTester(true,true);state.toolbar?.closeMenu();showReport("orders");
    },()=>{
      window.ResearchLayout?.reveal("chart");
      if(window.matchMedia("(max-width:900px)").matches)$("view-replay").scrollIntoView({block:"start"});
    });
  }
  ResearchFollows.bind();
  $("toggle-tester").onclick=()=>{
    if(!state.tester)window.GateIntraday.pause();
    setTester(!state.tester,true);
    if(state.tester)state.toolbar?.firstLoad(state.revision,false);
  };
  $("use-chart-day").onclick=useChartDay;
  function route(){
    if(!state.session)return;
    showSection();
    ResearchFollows.route();
    if(state.section==="records"&&state.session.authenticated){
      stopPolling();listJobs().catch(()=>{});
    }
    const linked=/^#job=([a-f0-9]{32})$/.exec(location.hash);
    if(ResearchFollows.linked())return;
    if(linked&&state.session?.authenticated)view(linked[1]);
    else if(state.session?.authenticated&&state.section==="replay"){
      const linkedProfile=savedProfileEntry();
      if(!linkedProfile&&active(state.job)&&state.selected&&!state.toolbar?.pending()){
        stopPolling();poll(state.selected,state.selection);
      }
      state.toolbar?.firstLoad(state.revision,linkedProfile);
    }
  }
  window.addEventListener("hashchange",route);
  route();
  for(const button of document.querySelectorAll("[data-report]"))button.onclick=()=>showReport(button.dataset.report);
  $("history-query").oninput=$("history-status").onchange=renderHistory;
  $("more-jobs").onclick=()=>listJobs(true).catch(error=>{$("message").textContent=error.message;});
  defaultDates(null);
  $("profile").onchange=()=>{
    $("chart-sync-note").textContent="";
    if(location.hash.startsWith("#job="))state.customDates=false;
    const userId=state.session?.user?.id;
    if(userId&&profile()&&$("profile").value!==DRAFT){
      try{localStorage.setItem("research-profile:"+userId,profile().id);}catch{}
    }
    if(location.hash.startsWith("#profile=")){
      history.replaceState(null,"",location.pathname);state.savedEntry=null;$("message").textContent="";
    }
    chooseProfile();
    state.toolbar?.changedProfile();
  };
  $("research-form").onsubmit=submit;
  $("refresh").onclick=()=>refresh();$("cancel").onclick=cancel;
  for(const button of document.querySelectorAll("#bt-period-presets button"))button.onclick=()=>{
    if(button.dataset.all)return selectAllHistory(button);
    if(adjustDays(button))state.toolbar?.schedule();
  };
  $("recent-live").onclick=$("reset-dates").onclick=()=>{
    $("chart-sync-note").textContent="";
    defaultDates(profile());updateHint();state.toolbar?.schedule();
  };
  $("strategy-fields").oninput=event=>{
    if(event.target.id==="profile")return;
    $("chart-sync-note").textContent="";
    if(["start","end","start-clock","end-clock"].includes(event.target.id))manualDates(event.target.id);
    updateHint();
    state.toolbar?.input(event.target);
  };
  // Only advance an unsubmitted selection. Report dates describe its frozen input.
  setInterval(()=>{
    if(document.hidden||!state.tail||!state.tester||state.section!=="replay"||state.selected||
        state.toolbar?.pending()||!$("bt-period-menu").hidden||$("strategy-fields").contains(document.activeElement))return;
    if(utcSeconds(instant("end"))!==lastClose()){syncWindow();checkDates(profile());}
  },2000);
  $("qx-basis").onchange=()=>state.toolbar?.schedule({immediate:true});
  $("research-win-rate").oninput=event=>{updateHint();state.toolbar?.input(event.target);};
  document.addEventListener("visibilitychange",()=>{
    watchHistory();
    if(!document.hidden&&!state.busy)refresh(true);
  });
  refresh();
}
