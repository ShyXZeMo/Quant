"use strict";
// One-off backtests use the desk job queue and saved revision. Never switch
// the workspace's market preference or launch an account / automatic replay.
window.QuantDaily=(()=>{
  const node=id=>document.getElementById("daily-"+id);
  const open=node("open"),dialog=node("dialog"),form=node("form");
  const submit=node("submit"),status=node("status"),report=node("report");
  const from=node("start"),to=node("end"),capital=node("capital"),sample=node("sample");
  const offset=8*3600,day=86400;
  const stamp=ts=>new Date(ts*1000).toISOString().slice(0,16);
  const local=ts=>stamp(ts+offset);
  const utc=v=>Date.parse(v+"Z")/1000-offset;
  let chosen=null,job=null,posting=false,timer=0,generation=0;
  function needsInterest(rule){
    return !!rule&&(rule.indicator_library?.some(row=>/\bOI_AT\s*\(/i.test(row.expression))||/\bOI_AT\s*\(/i.test(rule.qxs));
  }
  function busy(active){
    submit.disabled=active;
    for(const field of [from,to,capital,sample])field.disabled=active;
  }
  function saved(){
    const profile=state.draft&&!state.isNew&&getLibraryProfile(state.draft.id);
    if(!profile?.rules||profile.projection||profile.execution_modules||
      !["BTC_USDT","ETH_USDT"].includes(profile.rules.contract)||
      !Number.isInteger(+profile.rules.minutes)||+profile.rules.minutes<1||
      profile.rules.timing==="intrabar")return null;
    return profile;
  }
  function sync(){
    open.hidden=!saved()||!!state.readOnly;
    open.disabled=open.hidden||!!(state.dirty||state.profileConflict||state.profileBusy||!state.user?.id);
    open.title=open.disabled?"请先保存策略并解决版本冲突":"用币安官方日档回测已保存的策略";
  }
  function note(text,kind=""){
    status.textContent=text;
    status.dataset.error=String(kind==="error");
    status.dataset.done=String(kind==="done");
  }
  function firstOf(value,next=false){
    const s=String(value);
    if(!/^\d{4}(0[1-9]|1[0-2])$/.test(s))return null;
    return Date.UTC(+s.slice(0,4),+s.slice(4)-(next?0:1),1)/1000-offset;
  }
  function configure(){
    const rule=chosen.profile.rules,step=Number(sample.value);
    from.step=to.step=String(step);
    const period=rule.minutes*60;
    const latest=Math.floor(Date.now()/1000/day)*day;
    const oi=needsInterest(rule);
    const lastClose=Math.floor((latest-(oi?step:0))/period)*period;
    to.max=local(lastClose);
    from.max=local(lastClose-step);
    node("source").textContent="币安 USD-M 日档 · K 线"+(oi?"和合约持仓量":"")+"。仅支持已发布的完整 UTC 日，遇到缺口将停止。最晚可选 "+to.max.replace("T"," ")+"。"+(step===60?"完成后可按分钟逐笔复核。":"如需逐笔复核，请选 1 分钟。");
  }
  function ready(){
    return chosen&&chosen.workspace===QuantDesk.workspace()&&chosen.revision===state.profiles?.revision&&
      saved()?.id===chosen.profile.id&&!state.dirty&&!state.readOnly&&!state.profileConflict&&!state.profileBusy;
  }
  function reset(){
    clearTimeout(timer);
    ++generation;
    report.hidden=true;
    node("review").hidden=true;
    node("review").onclick=null;
    report.removeAttribute("href");
    job=null;
    note("");
  }
  function show(initial){
    sync();
    if(open.disabled||posting)return;
    const profile=saved(),rule=profile.rules,replay=rule.replay||{};
    const resume=chosen&&ready()&&job&&(initial==null||initial===capital.valueAsNumber||submit.disabled);
    chosen={profile,revision:state.profiles.revision,workspace:QuantDesk.workspace()};
    node("strategy").textContent=profile.name+" · "+rule.contract+" · "+rule.minutes+" 分钟 · "+rule.leverage+" 倍 · 策略库 v"+chosen.revision;
    node("costs").textContent=["fee_per_side_pct","slippage_per_side_pct","spread_full_pct"].every(k=>Number.isFinite(replay[k]))?
      "单边手续费 "+replay.fee_per_side_pct+"% · 单边滑点 "+replay.slippage_per_side_pct+"% · 全价差 "+replay.spread_full_pct+"%":"采用已保存的回测成本参数。";
    if(!resume){
      reset();
      const hasLine=rule.indicator_library?.some(v=>v.id==="protective_line");
      sample.value=rule.minutes%5||hasLine&&needsInterest(rule)?"60":"300";
      sample.options[0].disabled=rule.minutes%5!==0;
      configure();
      const last=utc(to.max),until=Math.min(firstOf(replay.end_month,true)??last,last);
      const first=firstOf(replay.start_month);
      from.value=local(first&&first<until?first:until-30*day);
      to.value=local(until);
      capital.value=String(initial||replay.capital_usdt||$("history-capital").valueAsNumber||10);
    }else{
      configure();
    }
    busy(!!resume);
    dialog.showModal();
    if(resume)void poll(job,generation);
  }
  function showJob(row){
    if(row.id!==job||row.source!=="binance-daily"||row.symbol!==chosen.profile.rules.contract)
      throw new Error("任务来源或合约不一致，请在回测记录中核对。");
    report.href=state.researchPortal+"/#job="+encodeURIComponent(job);
    report.hidden=false;
    const review=node("review");
    review.hidden=!window.QuantEntryReview.eligible(row)||!chosen.profile.rules.indicator_library?.length;
    review.onclick=()=>window.QuantEntryReview.open(row);
    const active=row.status==="queued"||row.status==="running";
    busy(posting||active);
    if(row.status==="done"){
      note("回测完成 · "+Number(row.completed_bars).toLocaleString()+" 根 K 线。打开报告查看逐笔成交和最大回撤。","done");
    }else if(active){
      const done=(row.market?.reused||0)+(row.market?.fetched||0);
      note(done&&!row.completed_bars?"已校验 "+done.toLocaleString()+" 根 K 线（含预热）":row.completed_bars?
        "已回测 "+row.completed_bars.toLocaleString()+" / "+row.total_bars.toLocaleString()+" 根 K 线":"任务已提交，正在准备币安历史行情…");
    }else note(row.error||"回测已停止。","error");
    return active;
  }
  async function poll(id,epoch){
    if(!dialog.open||id!==job||generation!==epoch||chosen.workspace!==QuantDesk.workspace())return;
    try{
      const row=await QuantDesk.read("job/status?id="+encodeURIComponent(id));
      if(!dialog.open||generation!==epoch||id!==job)return;
      if(showJob(row))timer=setTimeout(()=>poll(id,epoch),2200);
    }catch(e){
      if(generation===epoch){
        note("暂时无法更新进度，请打开任务查看。"+e.message,"error");
        timer=setTimeout(()=>poll(id,epoch),8000);
      }
    }
  }
  open.addEventListener("click",()=>show());
  node("close").onclick=()=>dialog.close();
  dialog.addEventListener("close",()=>{clearTimeout(timer);++generation;});
  sample.onchange=configure;
  form.oninput=()=>{if(!posting&&!submit.disabled&&job)reset();};
  form.onsubmit=async e=>{
    e.preventDefault();
    if(submit.disabled||posting)return;
    if(!ready())return note("版本或工作区已变更，请关闭并重新打开回测。","error");
    configure();
    if(!form.reportValidity())return;
    const start=utc(from.value),end=utc(to.value),step=Number(sample.value);
    if(!(start<end)||start%step||end%step)return note("开始时间须早于结束时间，且均须对齐采样周期。","error");
    const {profile,revision,workspace}=chosen;
    const body={exchange:"binance",symbol:profile.rules.contract,strategy_id:profile.id,revision,require_daily:true,
      start:stamp(start),end:stamp(end),sample_seconds:step,runtime:{evaluation:"close",matching:"bars"},
      research_settings:{initial_usdt:capital.valueAsNumber,leverage:profile.rules.leverage}};
    reset();
    posting=true;
    busy(true);
    note("正在提交已保存的策略…");
    try{
      const res=await QuantDesk.request("/api/backtest",{archive:"public",method:"POST",
        headers:{"Content-Type":"application/json"},body:JSON.stringify(body)});
      const row=await res.json();
      if(!res.ok)throw new Error(row.error||"提交失败。");
      if(workspace!==QuantDesk.workspace()||chosen.profile.id!==profile.id)return;
      if(!/^[a-f0-9]{32}$/.test(row.id)||row.profile?.id!==profile.id)throw new Error("未收到对应策略的任务编号。");
      job=row.id;
      posting=false;
      if(showJob(row)&&dialog.open)void poll(job,generation);
    }catch(error){note(error.message,"error");busy(false);}
    finally{posting=false;}
  };
  return {sync,needsInterest,openSavedInterest(){
    if(!needsInterest(saved()?.rules))return false;
    const input=$("history-capital");
    if(input.reportValidity())show(input.valueAsNumber);
    return true;
  }};
})();
