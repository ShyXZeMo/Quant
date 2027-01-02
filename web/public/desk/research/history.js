"use strict";

// All report switches are read-only. Rerun and restore resolve the original
// server snapshot, independently of the profile selected in the editor.
const ResearchHistory=(()=>{
  let filterId="",filterVersion="",timer=0,serial=0,tab=null;
  const checked=new Set();
  const short=row=>row.strategy_fingerprint?.slice(0,10);
  function caption(row){
    const hash=short(row);
    if(!hash)return "";
    return "策略 #"+hash+(row.revision==null?" · 独立快照":" · 库 v"+row.revision);
  }
  function params(offset){
    const p=new URLSearchParams();
    if(offset)p.set("offset",String(offset));
    if(filterId)p.set("strategy_id",filterId);
    if(filterVersion)p.set("version",filterVersion);
    const term=$("history-query").value.trim();
    if(term)p.set("q",term);
    if($("history-status").value)p.set("status",$("history-status").value);
    return p.size?"?"+p:"";
  }
  function error(e){$("history-alert").textContent=e.message;}
  function sync(){
    const inputs=[...$("history").querySelectorAll("input[data-job]")];
    const visible=new Set(inputs.map(el=>el.dataset.job));
    for(const id of checked)if(!visible.has(id))checked.delete(id);
    const all=$("history-all"),del=$("history-remove");
    $("history-bulk").hidden=!inputs.length||!state.session?.can_write;
    all.checked=!!inputs.length&&checked.size===inputs.length;
    all.indeterminate=!!checked.size&&!all.checked;
    all.disabled=state.busy;
    del.textContent=checked.size?"删除所选 ("+checked.size+")":"删除所选";
    del.disabled=state.busy||!checked.size;
    const chip=$("history-scope");
    chip.hidden=!filterId;
    chip.textContent=filterId+(filterVersion?" · #"+filterVersion.slice(0,10):"")+" ×";
    chip.title="清除策略筛选";
  }
  function checkbox(row){
    const input=document.createElement("input");
    input.type="checkbox";input.className="history-check";input.dataset.job=row.id;
    input.checked=checked.has(row.id);input.disabled=state.busy;
    input.setAttribute("aria-label","选择回测 "+(row.name||row.symbol)+" "+displayTime(row.start)+" "+caption(row));
    input.onchange=()=>{
      if(input.checked&&checked.size>=100){
        input.checked=false;$("history-alert").textContent="一次最多选择 100 份。";return;
      }
      if(input.checked)checked.add(row.id);else checked.delete(row.id);
      sync();
    };
    return input;
  }
  function remove(ids,prompt){
    if(!ids.length||state.busy||!state.session?.can_write)return;
    if(!window.confirm(prompt||"从回测记录中移除 "+ids.length+" 份报告？移除后无法从这里调回。已保存的策略和交易账本会保留。"))return;
    mutate(async scope=>{
      try{
        await api("/api/jobs/delete",ids.length===1?{id:ids[0]}:{ids});
        if(scope!==state.scope)return;
        checked.clear();
        if(ids.includes(state.selected))blankViewer();
        $("history-alert").textContent="已移除 "+ids.length+" 份报告。";
        await Promise.all([listJobs(),ResearchFollows.refresh()]);
      }catch(e){if(scope===state.scope)error(e);throw e;}
    });
  }
  function search(delay=0){
    clearTimeout(timer);checked.clear();state.listRequest++;
    $("history-alert").textContent="";
    $("history").replaceChildren();$("history-count").textContent="正在搜索…";
    $("more-jobs").hidden=$("history-bulk").hidden=true;
    const stamp=state.listRequest;
    timer=setTimeout(()=>{
      if(stamp===state.listRequest)listJobs().catch(error);
    },delay);
  }
  function hide(){
    serial++;
    $("report-versions").hidden=true;
    $("snapshot-note").textContent="";
    $("snapshot-version").replaceChildren();$("snapshot-run").replaceChildren();
  }
  function reset(){
    clearTimeout(timer);hide();checked.clear();filterId=filterVersion="";tab=null;
    $("history-alert").textContent="";
    $("history-bulk").hidden=$("history-scope").hidden=true;
  }
  function takeTab(id){
    const t=tab;tab=null;return t?.id===id?t.name:null;
  }
  function showRecords(id,version=""){
    checked.clear();filterId=id;filterVersion=version;
    $("history-query").value=$("history-status").value="";
    $("history-alert").textContent="";
    if(location.hash==="#records")search();else location.hash="#records";
  }
  function init(){
    const url=new URL(location.href);
    const key=url.searchParams.get("history_profile"),digest=url.searchParams.get("history_version");
    if(location.hash==="#records"&&key&&/^[A-Za-z0-9_-]{1,64}$/.test(key)&&/^[a-f0-9]{64}$/.test(digest||"")){
      filterId=key;filterVersion=digest;
      url.searchParams.delete("history_profile");url.searchParams.delete("history_version");
      history.replaceState(null,"",url);
    }
    $("history-query").oninput=()=>search(180);
    $("history-status").onchange=()=>search();
    $("history-scope").onclick=()=>{filterId=filterVersion="";search();};
    $("history-all").onchange=()=>{
      checked.clear();
      for(const input of $("history").querySelectorAll("input[data-job]")){
        input.checked=$("history-all").checked&&checked.size<100;
        if(input.checked)checked.add(input.dataset.job);
      }
      $("history-alert").textContent=checked.size===100?"一次最多选择 100 份。":"";
      sync();
    };
    $("history-remove").onclick=()=>remove([...checked]);
  }
  function jump(id){
    if(!id||id===state.selected)return;
    const name=!$("report-tabs").hidden&&document.querySelector('[data-report][aria-pressed="true"]')?.dataset.report;
    tab={id,name:name||"orders"};
    location.hash="#job="+id;
  }
  function renderChoices(job,jobs){
    const versions=$("snapshot-version"),runs=$("snapshot-run");
    const groups=new Map();
    for(const row of jobs){
      if(!groups.has(row.strategy_fingerprint))groups.set(row.strategy_fingerprint,[]);
      groups.get(row.strategy_fingerprint).push(row);
    }
    versions.replaceChildren();runs.replaceChildren();
    for(const [hash,rows] of groups){
      const representative=rows.find(row=>row.id===job.id)||rows[0];
      option(versions,hash,caption(representative)+" · "+rows.length+" 份");
    }
    versions.value=job.strategy_fingerprint;
    versions.title=(job.profile_id||job.profile.id)+" · "+job.strategy_fingerprint;
    versions.disabled=groups.size<2;
    const current=groups.get(job.strategy_fingerprint)||[];
    for(const row of current){
      const range=displayTime(row.start)+" → "+displayTime(row.end);
      option(runs,row.id,(row.summary_only?"仅汇总 · ":"")+row.symbol+" · "+range+" · "+stamp(row.created_at)+" / "+row.id.slice(0,6));
    }
    runs.value=job.id;runs.disabled=current.length<2;
    runs.title="回测区间和创建时间均为北京时间";
    versions.onchange=()=>{
      const rows=groups.get(versions.value)||[];
      const comparable=rows.find(r=>!r.summary_only&&r.symbol===job.symbol&&r.exchange===job.exchange&&r.start===job.start&&r.end===job.end);
      jump((comparable||rows.find(r=>!r.summary_only)||rows[0])?.id);
    };
    runs.onchange=()=>jump(runs.value);
  }
  function report(job){
    hide();
    const key=job.profile_id||job.profile?.id;
    if(!key||!job.strategy_fingerprint||!/^[a-f0-9]{32}$/.test(job.id)||job.status!=="done")return;
    const request=serial,note=$("snapshot-note");
    const current=()=>serial===request&&state.job?.id===job.id;
    $("report-versions").hidden=false;
    renderChoices(job,[job]);
    $("snapshot-records").onclick=()=>showRecords(key);
    const restore=$("snapshot-restore"),again=$("snapshot-rerun");
    restore.hidden=!state.session?.can_write||key==="baseline";
    again.hidden=!state.session?.can_write||!!job.summary_only;
    restore.disabled=again.disabled=false;
    restore.onclick=()=>{
      if(!current()||state.busy||!window.confirm("将策略 "+key+" 恢复为这份回测的快照 #"+short(job)+"？只更新该策略，已有版本保留。运行中的交易任务不会切换。"))return;
      mutate(async scope=>{
        restore.disabled=true;
        try{
          const data=await api("/api/job/restore-profile",{id:job.id,revision:state.revision});
          if(state.scope!==scope)return;
          if(current())note.textContent=data.unchanged?"当前策略已经是这一版。":"已恢复 "+key+" · 策略库 v"+data.revision+"。";
          if(!data.unchanged)await refresh(true);
        }catch(e){if(current())note.textContent=e.message;throw e;}
        finally{if(current())restore.disabled=false;}
      });
    };
    again.onclick=()=>{
      if(!current()||state.busy)return;
      mutate(async scope=>{
        again.disabled=true;
        try{
          const next=await api("/api/job/rerun",{id:job.id});
          if(state.scope!==scope||!current())return;
          if(!next.id||next.id===job.id)throw Error("未能生成新的回测任务。");
          jump(next.id);listJobs().catch(error);
        }catch(e){if(current())note.textContent=e.message;throw e;}
        finally{if(current())again.disabled=false;}
      });
    };
    read("/api/job/versions?id="+encodeURIComponent(job.id)).then(data=>{
      if(!current()||data.profile_id!==key||!data.jobs?.some(r=>r.id===job.id))return;
      renderChoices(job,data.jobs);
    }).catch(e=>{if(current())note.textContent="无法读取其他版本 · "+e.message;});
  }
  return {init,reset,params,filtered:()=>!!params(0),checkbox,remove,error,sync,caption,report,hide,takeTab};
})();
