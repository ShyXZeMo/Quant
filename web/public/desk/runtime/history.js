"use strict";

// Browsing a historical account ledger must never retarget launch, stop,
// verification, or the chart. Project the selection only into the ledger.
const QuantLedgerHistory=(()=>{
  let source="",profile="",base="",anchor="",generation=0;
  let list=[],picked=null,activity=null,more=[],next=null,loading=false;
  const version=()=>$("activity-version"),ledger=()=>$("activity-source");
  const note=message=>txt("activity-version-note",message);
  const group=row=>row.strategy_fingerprint||"current";
  const prefix=row=>row.strategy_fingerprint?"#"+row.strategy_fingerprint.slice(0,10):"当前";
  function reset(){
    generation++;source=profile=anchor=base="";
    list=[];picked=activity=next=null;more=[];loading=false;
    $("activity-source-field").hidden=true;
    version().replaceChildren();ledger().replaceChildren();note("");
  }
  function describe(m,row){
    const account=m.accounts.find(a=>a.id===row.account_id);
    return (row.id===anchor?"当前任务 · ":"")+(account?.label||"历史账户")+" · "+row.symbol+" · "+
      (row.remote?"交易所":"模拟")+" · "+QuantEvidence.clock(row.touched)+" / "+row.id.slice(-6);
  }
  function choices(m){
    const groups=new Map();
    for(const row of list){
      const key=group(row);
      if(!groups.has(key))groups.set(key,[]);
      groups.get(key).push(row);
    }
    const key=picked?group(picked):base;
    const versions=version(),runs=ledger();
    versions.replaceChildren();runs.replaceChildren();
    if(!groups.has(base))versions.add(new Option(m.job?.strategy_fingerprint?"当前快照 #"+base.slice(0,10):"当前策略",base));
    for(const [hash,rows] of groups){
      const sample=rows.find(r=>r.id===(picked?.id||anchor))||rows[0];
      versions.add(new Option(prefix(sample)+(sample.revision==null?" · 快照":" · 库 v"+sample.revision)+" · "+rows.length+" 个账本",hash));
    }
    versions.value=key;versions.title=profile+" · "+key;
    versions.disabled=versions.options.length<2;
    if(key===base&&!anchor)runs.add(new Option(m.job?"当前回测":"当前策略预览",""));
    for(const row of groups.get(key)||[])runs.add(new Option(describe(m,row),row.id));
    runs.value=picked?.id||anchor;
    runs.disabled=runs.options.length<2;runs.title=runs.selectedOptions[0]?.textContent||"";
    $("activity-current").hidden=!picked;
    $("activity-current").textContent=anchor?"回到当前任务":"回到当前预览";
    $("activity-source-field").hidden=!list.length;
  }
  async function load(m,key){
    reset();source=key;profile=m.job?.profile?.id||m.task?.strategy_id||m.record?.profile_id||m.profile?.id;
    anchor=m.task?.id||"";
    const token=generation;
    try{
      const payload=await QuantDesk.read("runner/history?"+new URLSearchParams({strategy_id:profile}));
      if(token!==generation||payload.strategy_id!==profile)return;
      list=payload.tasks||[];
      const current=list.find(row=>row.id===anchor);
      if(anchor&&!current){list.unshift({...m.task,strategy_fingerprint:m.job?.strategy_fingerprint,revision:m.job?.revision});}
      base=current?group(current):m.job?.strategy_fingerprint||"current";
      choices(m);
    }catch(e){if(token===generation)note("读取历史版本失败 · "+e.message);}
  }
  async function readPage(older=false){
    const row=picked;
    if(!row||older&&(loading||next==null))return;
    const token=++generation;
    const params=new URLSearchParams({strategy_id:profile,task_id:row.id});
    if(older)params.set("before",next);
    loading=true;
    note("正在读取历史账本…");
    $("activity-more").disabled=true;
    try{
      const result=await QuantDesk.read("runner/history?"+params);
      if(token!==generation)return;
      if(result.task_id!==row.id||result.strategy_fingerprint!==group(row))throw Error("账本与所选策略版本不一致，请刷新。");
      if(older)more.push(...(result.activity?.steps||[]));
      else{activity=result.activity;more=[];}
      next=result.activity?.next??null;
      note("只读历史账本 · "+prefix(row)+" · "+(activity?"上方运行任务和执行账户未切换。":"该任务尚无成交账本。"));
    }catch(e){if(token===generation)note("无法读取历史账本 · "+e.message);}
    finally{
      if(token===generation){loading=false;$("activity-more").disabled=false;renderLedger();}
    }
  }
  function select(id){
    const m=QuantRun.view();
    generation++;loading=false;
    picked=id&&id!==anchor?list.find(row=>row.id===id)||null:null;
    activity=next=null;more=[];note("");
    $("activity-more").disabled=false;
    choices(m);renderLedger();
    if(picked)void readPage();
  }
  function init(){
    version().onchange=()=>{
      const m=QuantRun.view(),key=version().value;
      const pool=list.filter(row=>group(row)===key);
      const account=picked?.account_id||m.task?.account_id;
      const item=pool.find(row=>row.account_id===account&&row.symbol===(picked?.symbol||m.symbol))||
        pool.find(row=>row.account_id===account)||pool[0];
      select(key===base?anchor:item?.id);
    };
    ledger().onchange=()=>select(ledger().value);
    $("activity-current").onclick=()=>select(anchor);
  }
  function model(m){
    const id=m.job?.profile?.id||m.task?.strategy_id||m.record?.profile_id||m.profile?.id;
    const key=[QuantDesk.workspace(),id,m.task?.id,m.job?.id].join("/");
    if(source&&source!==key)reset();
    if(!$("terminal-fills").hidden&&id&&(!m.id||m.job)&&source!==key)void load(m,key);
    if(!picked)return m;
    return {...m,task:picked,account:m.accounts.find(a=>a.id===picked.account_id),symbol:picked.symbol,
      job:null,activity,more,next};
  }
  function reload(){
    if(picked)void readPage();
    else{reset();renderLedger();}
  }
  return {init,reset,model,reload,browsing:()=>!!picked,earlier:()=>readPage(true)};
})();
