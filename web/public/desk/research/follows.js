"use strict";

// The browser only observes a follow. Creating, pausing, resuming and saving
// are explicit user actions, independent of routing and visibility changes.
const ResearchFollows=(()=>{
  let rows=[],timer=0,revision=0,shown=null;
  const linked=()=>/^#auto=([a-f0-9]{32})$/.exec(location.hash)?.[1];
  const chosen=()=>rows.find(r=>r.id===linked());
  const owns=id=>rows.some(r=>r.id===id);
  const stopped=r=>["failed","cancelled"].includes(r?.phase);
  const verb=r=>r.enabled?"暂停":stopped(r)?"重试首轮":"继续";
  const source=r=>r.source==="sample"?"示例":"公开";
  const title=r=>({queued:"排队中",waiting:"排队中",loading:"准备行情",checking:"核对缓存",writing:"校验行情",
    running:"首轮计算",failed:"首轮失败",cancelled:"已取消",paused:"已暂停",retry:"等待重试",
    updating:"正在更新",following:"自动回测"})[r.phase]||"准备中";

  function button(write,restricted){
    const row=chosen(),target=$("follow-end");
    for(const item of document.querySelectorAll("#follow-list button,#follow-strip button"))item.disabled=state.busy;
    target.hidden=$("follow-note").hidden=!write||!row&&restricted;
    target.disabled=state.busy||!row&&(!profile()||!!linked());
    target.setAttribute("aria-pressed",String(!!row?.enabled));
    target.textContent=row?verb(row)+(stopped(row)?"":"自动回测"):"开启后台自动回测";
    $("follow-note").textContent=stopped(row)?"按首次设置重新准备行情，已缓存部分会复用。":row?
      (row.enabled?"关闭网页后继续。调整参数可另开回测，当前任务保留在回测记录中。":"继续后会从上次进度补齐收盘行情。"):
      "固定首次起点，每次收盘只计算新行情。关闭网页后继续，可在回测记录中暂停。";
  }

  function pill(r){
    const badge=node("span",title(r),"follow-phase");
    badge.dataset.state=r.error||stopped(r)?"warn":r.enabled?"on":"off";
    return badge;
  }

  function metric(label,value){
    const part=node("div",undefined,"follow-metric");
    part.append(node("small",label),node("b",value));
    return part;
  }

  function controls(row,compact){
    const actions=node("div",undefined,"follow-actions");
    const add=(text,key,handle)=>{
      const btn=node("button",text);
      btn.type="button";btn.dataset.action=key;btn.disabled=state.busy;
      btn.onclick=handle;actions.append(btn);
    };
    if(!compact){
      const same=row.source===QuantDesk.selected();
      add(same?"查看":"切至"+source(row)+"并查看","open",()=>{
        if(same)location.hash="#auto="+row.id;
        else{
          history.replaceState(null,"","#auto="+row.id);
          QuantDesk.onTape(row.source,row.exchange);
        }
      });
    }
    if(state.session?.can_write){
      const action=row.enabled?"pause":"resume";
      add(verb(row),action,()=>change(row,action));
      if(row.ready)add("保存报告","save",()=>change(row,"save"));
      if(!compact&&!row.enabled&&(row.ready||stopped(row))){
        add("移除","remove",()=>{
          if(window.confirm("移除此自动回测和首轮记录？已单独保存的报告将保留。"))removeJob(row.id);
        });
      }
    }
    return actions;
  }

  function failure(r){
    const delay=r.phase==="retry"?"下次重试 "+beijingClock(r.next_at)+" · ":"";
    return node("small",delay+displayNote(r.error),"follow-error");
  }

  function card(row){
    const item=node("article",undefined,"follow-row"),info=node("div",undefined,"follow-name");
    item.dataset.id=row.id;
    info.append(node("strong",row.name||row.symbol),pill(row),
      node("small",[QuantDesk.platform(row.exchange)+QuantExecution.groupNote(row),row.symbol,source(row)+"行情",row.sample_seconds+" 秒"].join(" · ")));
    const counts=row.ready?metric("累计新增","+"+number(row.added,0)+" 根"):
      metric("首轮准备",number((row.reused||0)+(row.fetched||0),0)+" 根");
    const ret=metric("净收益率",percent(row.return_pct));
    ret.dataset.sign=row.return_pct>0?"gain":row.return_pct<0?"loss":"flat";
    item.append(info,metric("固定起点",displayTime(row.start)),
      metric(row.ready?"最新收盘":"首轮结束",row.ready?stamp(row.cursor):displayTime(row.initial_end)),
      counts,ret,controls(row,false));
    if(row.error)item.append(failure(row));
    return item;
  }

  function paintList(){
    const count=rows.filter(r=>r.enabled).length;
    $("follow-count").hidden=!count;$("follow-count").textContent=count;
    $("follow-count").title=count+" 个后台自动回测";
    $("follow-history").hidden=!rows.length;
    $("follow-overview").textContent=count+" 个开启 · 北京时间";
    $("follow-list").replaceChildren(...rows.map(card));
    syncButtons();
  }

  function strip(row){
    const host=$("follow-strip");
    host.hidden=!row;
    if(!row){host.replaceChildren();return;}
    const headline=node("div",undefined,"follow-line");
    const info=stopped(row)?"首轮尚未完成":row.ready?
      row.added?"本次 +"+number(row.last_count,0)+" 根 · 累计 +"+number(row.added,0)+" 根":
        row.enabled?"首轮已完成 · 等待新收盘":"已保存首轮进度":
      row.phase==="paused"?"首轮继续，后续更新已暂停":"首轮结束后按收盘更新";
    const all=node("a","回测记录 ↗","text-link");all.href="#records";
    headline.append(pill(row),node("span",info,"follow-counts"),all);
    host.replaceChildren(headline,controls(row,true));
    host.dataset.added=row.added;
    if(row.error)host.append(failure(row));
  }

  function clear(){
    shown=null;state.followLatest=false;
    strip(null);
    if(state.job?.follow_id){
      blankViewer();state.toolbar?.resumeSelection();
    }
  }
  function detach(){
    if(!linked()&&!shown)return;
    ++revision;
    if(linked()){
      history.replaceState(null,"",location.pathname+location.search);
      state.routeHash=location.hash;
    }
    clear();plan();
  }
  function reset(){
    clearTimeout(timer);++revision;rows=[];shown=null;
    strip(null);$("follow-list").replaceChildren();
    $("follow-history").hidden=$("follow-count").hidden=true;
  }

  function render(row,job){
    const initial=state.job?.follow_id!==row.id;
    const tab=!initial&&!$("report-tabs").hidden&&document.querySelector('[data-report][aria-pressed="true"]')?.dataset.report;
    if(initial){
      stopPolling();state.orders?.attach(null);state.toolbar?.openJob(job.id);
      window.ResearchLayout?.reveal("tester");
      if(!row.ready)window.GateIntraday.latest({symbol:row.symbol,exchange:row.exchange});
    }
    state.selected=job.id;
    job.follow_id=row.id;job.cancellable=false;
    if(!initial)setInstant("end",job.end);
    renderJob(job);
    state.followLatest=row.enabled;
    if(tab&&job.result)showReport(tab);
    updateHint();
  }

  async function observe(row,valid){
    if(!row||row.source!==QuantDesk.selected()){
      clear();blankViewer();$("status").textContent="暂不可用";
      $("result").replaceChildren(node("p",row?"当前图表的行情来源不同，请从回测记录切换行情后查看。":"此自动回测已移除或不属于当前工作区。","form-note"));
      const link=node("a","回测记录 ↗","text-link");link.href="#records";$("result").append(link);
      return;
    }
    if(shown?.id!==row.id){
      stopPolling();state.toolbar?.cancel();
      $("status").textContent="读取中";
    }
    if(!row.ready||shown?.id!==row.id||shown?.cursor!==row.cursor){
      let job;
      if(row.ready){
        const data=await read("/api/follow?id="+row.id);
        if(!valid())return;
        row=data.follow;job=data.job;
        rows[rows.findIndex(r=>r.id===row.id)]=row;
      }else{
        job=await read("/api/job?id="+row.id);
        if(!valid())return;
        // The first report may have finished between the two reads. Fetch
        // the live projection next, never attach a mutable id to that report.
        if(job.status==="done")return;
      }
      if(job)render(row,job);
    }
    if(!valid())return;
    if(shown?.enabled!==row.enabled){
      state.followLatest=row.enabled;updateHint();
    }
    if(JSON.stringify(shown)!==JSON.stringify(row))strip(row);
    shown=row;
    const label=title(row);
    $("status").textContent=row.ready?"截至 "+stamp(row.cursor).slice(11):label;
    state.toolbar?.status(label,row.error||stopped(row)?"warn":row.enabled&&!row.ready?"busy":"ready",row.error||label);
    syncButtons();
  }

  function plan(){
    clearTimeout(timer);
    if(document.hidden||!state.session?.authenticated)return;
    const visible=linked()||state.section==="records";
    if(!visible&&!rows.length)return;
    const delay=visible&&rows.some(r=>r.enabled)?2500:12000;
    timer=setTimeout(()=>refresh(),delay);
  }
  async function refresh(autoOpen=false){
    clearTimeout(timer);
    const version=++revision,scope=state.scope;
    const valid=()=>revision===version&&scope===state.scope;
    try{
      const data=await read("/api/follows");
      if(!valid())return;
      if(state.section==="records")markRefreshed();
      const changed=JSON.stringify(rows)!==JSON.stringify(data.follows);
      rows=data.follows;
      if(changed){paintList();renderHistory();}
      if(autoOpen&&!location.hash&&state.tester&&!state.selected&&!state.draft&&!state.toolbar?.pending()){
        const row=rows.find(r=>r.enabled&&r.source===QuantDesk.selected());
        if(row){
          history.replaceState(null,"","#auto="+row.id);
          state.routeHash=location.hash;
        }
      }
      if(linked())await observe(chosen(),valid);
    }catch(error){
      if(valid()){
        $("message").textContent=error.message;
        if(linked())$("status").textContent="读取失败，稍后重试";
      }
    }finally{if(valid())plan();}
  }

  function route(){
    if(!state.session?.authenticated)return;
    if(shown?.id!==linked()){
      ++revision;clear();
    }
    if(linked()||state.section==="records")refresh();
    else plan();
  }

  async function change(row,action){
    await mutate(async scope=>{
      const original=location.hash;
      state.toolbar?.cancel();
      const data=action==="start"?await api("/api/follow",backtestBody()):
        await api("/api/follow/control",{id:row.id,action});
      if(scope!==state.scope)return;
      if(original===location.hash){
        if(action==="save")location.hash="#job="+data.id;
        else if(action==="start"||linked()===row.id&&data.id!==row.id)location.hash="#auto="+data.id;
      }
      await refresh();
      if(scope===state.scope&&(action==="start"||action==="save"||action==="resume"))await listJobs();
    });
    paintList();strip(chosen());
  }

  function bind(){
    $("follow-end").onclick=()=>{
      const row=chosen();
      change(row,!row?"start":row.enabled?"pause":"resume");
    };
  }
  return {button,reset,owns,linked,refresh,route,bind,detach};
})();
