"use strict";

// The terminal can inspect an existing ledger, a report or a saved strategy.
// Direct starts use the selected library version and never auto-select a report.
const QuantRun=(()=>{
  const ui=()=>QuantTerminal;
  const selectedKey=()=>"qx.report."+QuantDesk.workspace();
  const selectedTask=()=>"qx.task."+QuantDesk.workspace();
  const m={tasks:[],accounts:[],directRuns:[],views:[],taskId:null,ownerConfirmation:false,runnerOnline:null,reports:[],id:null,profileId:null,task:null,activity:null,job:null,disabled:false,
    busy:false,reading:false,selection:0,more:[],next:null,side:"",filterSymbol:"",chartSymbol:"",candidate:null};
  let timer,requested=false;
  const active=t=>["running","starting"].includes(t?.state);
  const own=()=>m.directRuns.find(r=>r.id===m.id)||m.reports.find(r=>r.id===m.id);
  const catalogProfiles=(preferred,chart=false)=>QuantDesk.uniqueProfiles([...(state.profiles?.factor_profiles||[]),...(state.profiles?.profiles||[]),...(state.profiles?.managed_profiles||[])].filter(p=>(chart||!p.projection||state.profiles?.component_status?.[p.id]?.realtime)&&!p.execution_modules?.calibrated&&!state.profiles?.archive_only?.includes(p.id)&&(p.execution_modules?p.execution_modules.context:p.rules||p.score_only)),state.profiles?.equivalent_profiles,preferred||own()?.profile_id||m.profileId||state.profiles?.active?.id);
  const profile=()=>m.job?.profile||catalogProfiles().find(p=>p.id===(own()?.profile_id||m.profileId))||state.profiles?.active||catalogProfiles()[0];
  const symbol=()=>m.job?.symbol||own()?.symbol||profile()?.projection?.context?.contract||profile()?.rules?.contract||state.profiles?.paper_symbol||state.symbol;
  const context=preferred=>({...m,account:m.accounts.find(a=>a.id===m.task?.account_id),active:active(m.task),record:own(),profile:profile(),symbol:symbol(),profiles:catalogProfiles(preferred),chartProfiles:catalogProfiles(preferred,true)});
  const error=(message="")=>txt("terminal-account-error",message);
  // SSE carries only a commit notification. Balances and receipts always
  // come from the normal workspace-authorized read, also used after outages.
  let watchKey="",watchController=null,nextWatch=0;
  function stopFunding(){
    watchKey="";nextWatch=0;
    watchController?.abort();watchController=null;
  }
  function watchFunding(){
    const needed=m.taskId&&m.activity?.funding&&(active(m.task)||m.activity.funding.pending>0);
    if(!needed||!isRunView()||!state.user||leavingWorkspace||document.hidden||m.disabled){
      stopFunding();return;
    }
    const key=QuantDesk.workspace()+"/"+m.taskId;
    if(key!==watchKey){stopFunding();watchKey=key;}
    if(watchController||Date.now()<nextWatch)return;
    const controller=watchController=new AbortController(),id=m.taskId;
    const current=()=>watchController===controller&&!controller.signal.aborted&&m.taskId===id&&key===QuantDesk.workspace()+"/"+id;
    void (async()=>{
      try{
        const response=await QuantDesk.request("/api/runner/funding?"+new URLSearchParams({task_id:id}),{signal:controller.signal});
        if(!current()||!response.ok||!response.headers.get("content-type")?.includes("text/event-stream"))return;
        const reader=response.body.getReader(),decoder=new TextDecoder();
        let tail="";
        while(current()){
          const chunk=await reader.read();
          if(!current()||chunk.done)break;
          tail+=decoder.decode(chunk.value,{stream:true});
          if(tail.length>16384)break;
          const rows=tail.split("\n");tail=rows.pop();
          if(rows.some(line=>/^data:\s*refresh\s*$/.test(line)))void refresh();
        }
      }catch{
        // The existing status read still works with a separate runner or a buffering proxy.
      }finally{
        controller.abort();
        if(watchController===controller){watchController=null;nextWatch=Date.now()+3000;}
      }
    })();
  }
  function reset(id,profileId,taskId=null){
    stopFunding();
    m.taskId=taskId;
    if(taskId)sessionStorage.setItem(selectedTask(),taskId);else sessionStorage.removeItem(selectedTask());
    m.selection++;
    Object.assign(m,{id:id||null,profileId:profileId||null,job:null,task:m.tasks.find(t=>t.id===taskId)||null,activity:null,
      more:[],next:null,chartSymbol:"",side:"",filterSymbol:"",candidate:null});
    $("activity-side").value=$("activity-symbol").value="";
    if(id)sessionStorage.setItem(selectedKey(),id);else sessionStorage.removeItem(selectedKey());
    ui().reset();
    error();
  }
  function choose(id,taskId=null){
    if(m.busy)return;
    const r=m.directRuns.find(r=>r.id===id)||m.reports.find(r=>r.id===id);
    const t=m.tasks.find(t=>t.id===taskId&&t.job_id===id);
    if(t)QuantAccounts.select(t.account_id);
    if(!r&&!t)return;
    if(m.id===id&&m.taskId===taskId){render();return;}
    reset(id,r?.profile_id,t?.id);render();refresh();
  }
  function focus(task){
    QuantAccounts.select(task.account_id);
    sessionStorage.setItem("qx.fold."+task.account_id,"open");
    reset(task.job_id,null,task.id);
    refresh();
  }
  function selectProfile(id){
    if(m.busy||!id)return;
    reset(null,id);render();refresh();
  }
  function render(){
    if(!rt.ready)return;
    const view=context();
    ui().binding(view);ui().overview(view);
    if(isRunView())ui().render(view);
    ui().chart(view);
  }
  function schedule(){
    clearTimeout(timer);
    watchFunding();
    if(!document.hidden&&(m.tasks.some(active)||m.runnerOnline===false&&!m.disabled||m.activity?.funding?.pending>0&&!m.disabled)){
      const ms=m.task?.state==="starting"?1800:m.tasks.some(active)?5000:15000;
      timer=setTimeout(refresh,ms);
    }
  }
  function updateSnapshot(a){
    const existing=m.accounts.find(row=>row.id===a.id&&row.revision===a.revision);
    if(existing)existing.snapshot=a.snapshot;
    render();
  }
  async function refresh(){
    if(!rt.ready||!state.user||leavingWorkspace||document.hidden)return;
    if(m.reading){requested=true;return;}
    m.reading=true;requested=false;
    const id=m.id,token=m.selection;
    try{
      const query=new URLSearchParams();
      if(id)query.set("job_id",id);
      if(m.taskId)query.set("task_id",m.taskId);
      const listed=await QuantDesk.read("runners?"+query);
      if(token!==m.selection)return;
      Object.assign(m,{tasks:listed.tasks,accounts:listed.accounts,ownerConfirmation:listed.owner_confirmation,liveAccess:listed.live_access,runnerOnline:listed.runner_online,reports:listed.reports,directRuns:listed.direct_runs||[],disabled:listed.disabled});
      QuantVerification.onEntry(m.accounts);
      if(!own()&&!listed.selected_task){
        const last=!m.profileId&&m.tasks.find(t=>t.account_id===QuantAccounts.current());
        if(last){reset(last.job_id,null,last.id);requested=true;return;}
        if(id)reset(null,m.profileId);
      }
      if(m.tasks.length&&(!location.hash||location.hash==="#overview")){
        try{m.views=await api("/api/execution");m.viewError="";}
        catch(e){m.views=[];m.viewError="无法同步账户账本 · "+e.message;}
        if(token!==m.selection)return;
      }
      if(m.taskId!==(listed.selected_task||null)){
        m.more=[];m.next=null;m.activity=null;m.candidate=null;
      }
      m.task=m.tasks.find(t=>t.id===listed.selected_task)||null;
      if(m.task&&!m.taskId)QuantAccounts.select(m.task.account_id);
      m.taskId=m.task?.id||null;
      if(m.taskId)sessionStorage.setItem(selectedTask(),m.taskId);else sessionStorage.removeItem(selectedTask());
      if(m.activity && m.more.length && listed.activity?.steps?.length){
        const moment=s=>s?.observed_ms??s?.point.ts*1000;
        const latest=moment(listed.activity.steps[0]);
        if(latest!==moment(m.activity.steps[0])){
          // Keep loaded history only across overlapping pages. A busy
          // session may have advanced more than a full page while hidden.
          const cover=moment(listed.activity.steps.at(-1));
          if(cover<=moment(m.activity.steps[0]))m.more.push(...m.activity.steps.filter(x=>moment(x)<cover));
          else m.more=[];
        }
      }
      m.activity=listed.activity;
      if(!m.more.length)m.next=m.activity?.next;
      if(m.id&&!m.job){
        const detail=await QuantDesk.read("job?id="+encodeURIComponent(m.id));
        if(token!==m.selection)return;
        if(detail.id!==m.id||!detail.result)throw new Error("无法读取所选回测的完整报告。");
        m.job=detail;
        if(!own()&&!detail.direct)m.reports.push({id:detail.id,name:detail.name,source:detail.source,profile_id:detail.profile.id,
          symbol:detail.symbol,exchange:detail.exchange,start:detail.start,end:detail.end,sample_seconds:detail.sample_seconds});
      }
      txt('account-switch-message',m.viewError||'');error();render();
    }catch(e){
      if(token!==m.selection)return;
      if(e.status===404&&m.taskId){reset(id,m.profileId);requested=true;return;}
      error(e.message);txt("account-switch-message",e.message);
    }
    finally{
      m.reading=false;
      if(requested)void refresh();else schedule();
    }
  }
  async function earlier(){
    if(!m.next||!m.id||m.loadingMore)return;
    const token=m.selection;
    m.loadingMore=true;$("activity-more").disabled=true;
    try{
      const {activity}=await QuantDesk.read("runners?task_id="+encodeURIComponent(m.taskId)+"&before="+m.next);
      if(token!==m.selection)return;
      m.more.push(...(activity?.steps||[]));
      m.next=activity?.next;render();
    }catch(e){txt("activity-note",e.message);}
    finally{m.loadingMore=false;$("activity-more").disabled=false;}
  }
  async function control(follow=false){
    if(state.readOnly||m.busy)return;
    if(!m.id){QuantLaunch.open();return;}
    if(!m.job)return;
    const stop=active(m.task),job_id=m.id,t=m.task;
    const review=t?.state==="reconcile";
    if(review&&!confirm(t.isolation?
      "请在交易所核对 "+t.symbol+" 的委托、成交和仓位。确认该合约无持仓、挂单和保护委托，并只结束此任务？其他逐仓任务继续运行。":
      "请先在交易所核对委托、成交和仓位。确认交易所已无持仓和挂单，并结束此任务？"))return;
    if(stop&&t.remote&&!confirm("暂停发送新委托？已有仓位和保护单不会自动平仓或撤销。可在“监控与迭代”中核验后结束任务。"))return;
    if(!stop&&!review&&(m.job.direct||t?.remote||!t&&m.accounts.length||t&&!m.accounts.some(a=>a.id===t.account_id))){
      QuantLaunch.open(t?.account_id||QuantAccounts.current(),job_id);return;
    }
    m.busy=true;render();
    try{
      const route=review?"reconcile":stop?"stop":"start";
      const account=m.accounts.find(x=>x.id===t?.account_id);
      const data=review||stop?{task_id:t.id,generation:t.generation}:{job_id,follow,account_id:account?.id,revision:account?.revision};
      if(review)data.confirmation="已核对交易所:"+t.id;
      const task=await QuantDesk.read("runner/"+route,data);
      if(m.id!==job_id)return;
      QuantAccounts.select(task.account_id);
      m.selection++;m.task=task;m.taskId=task.id;m.more=[];m.next=null;
      sessionStorage.setItem(selectedTask(),task.id);
      m.tasks=[task,...m.tasks.filter(t=>t.id!==task.id)];
      error();await refresh();
    }catch(e){error(e.message);ui().message(e.message);}
    finally{m.busy=false;render();schedule();}
  }
  async function remove(t){
    if(state.readOnly||m.busy||!["stopped","failed"].includes(t.state))return;
    const label=t.state==="failed"?"异常":"已暂停";
    const name=QuantAccounts.taskRecord(m,t)?.name||t.symbol;
    if(!confirm("从账户任务中移除「"+name+"」的"+label+"记录？历史账本、回测和成交记录会保留。"))return;
    m.busy=true;render();
    try{
      await QuantDesk.read("runner/remove",{task_id:t.id,generation:t.generation});
      m.tasks=m.tasks.filter(row=>row.id!==t.id);
      if(m.taskId===t.id)reset(null,profile()?.id);
      await refresh();
    }catch(e){error(e.message);ui().message(e.message);}
    finally{m.busy=false;render();schedule();}
  }
  function init(){
    window.addEventListener("qx:leaving-session",stopFunding);
    window.addEventListener("pagehide",stopFunding);
    document.addEventListener("visibilitychange",watchFunding);
    window.addEventListener("hashchange",watchFunding);
    const saved=sessionStorage.getItem(selectedKey());
    if(/^(direct-)?[a-f0-9]{32}$/.test(saved||""))m.id=saved;
    const selected=sessionStorage.getItem(selectedTask());
    if(m.id&&/^[a-f0-9]{32}$/.test(selected||""))m.taskId=selected;
    window.addEventListener("storage",event=>{
      if(event.key!=="qx.account."+QuantDesk.workspace())return;
      const latest=m.tasks.find(t=>t.account_id===event.newValue);
      if(latest)choose(latest.job_id,latest.id);else refresh();
    });
    ui().init({choose,control,refresh,remove,selectProfile,
      selectChart:s=>{m.chartSymbol=s;render();},
      selectCandidate:key=>{m.candidate=key;ui().flow(context());}});
    QuantLedgerHistory.init();
    $("activity-more").onclick=()=>QuantLedgerHistory.browsing()?QuantLedgerHistory.earlier():earlier();
    $("activity-refresh").onclick=()=>{QuantLedgerHistory.reload();refresh();};
    $("activity-apply").onclick=()=>{
      m.side=$("activity-side").value;
      m.filterSymbol=$("activity-symbol").value.trim().toUpperCase();
      ui().ledger(context());
    };
  }
  return {init,focus,updateSnapshot,view:context,selectProfile,render,refresh,catalog:render,ledger:()=>ui().ledger(context()),
    chart:()=>ui().chart(context()),overview:()=>ui().overview(context()),binding:()=>ui().binding(context())};
})();
