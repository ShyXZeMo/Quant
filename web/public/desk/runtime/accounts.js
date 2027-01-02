"use strict";

// View selection is scoped to a workspace. Switching a view never changes a
// task, and a dialog never echoes a saved credential into an input.
const QuantAccounts=(()=>{
  const modes={paper:"本地模拟",demo:"交易所模拟盘",live:"主网实盘"};
  const platform=QuantDesk.platform;
  const name=a=>[platform(a.exchange),a.label,modes[a.environment]].join(" · ");
  const key=()=>"qx.account."+QuantDesk.workspace();
  const current=()=>localStorage.getItem(key())||"";
  const select=id=>{if(id) localStorage.setItem(key(),id);else localStorage.removeItem(key());};
  const balance=n=>Number.isFinite(n)?n.toLocaleString("zh-CN",{maximumFractionDigits:4}):"—";
  const {verify,fresh:isFresh}=QuantVerification;
  const available=a=>isFresh(a)?balance(a.snapshot.available):"—";
  const field=id=>$("account-"+id);
  const dialog=field("dialog"),form=field("form"),selector=field("selector");
  const secret=[$("api-key"),$("api-secret"),$("api-passphrase")];
  let accounts=[],active=null,busy=false,version=0,callback=null,preferred="";
  function message(text="",error=false){
    field("result").textContent=text;
    field("result").classList.toggle("negative",error);
  }
  function clear(){for(const input of secret)input.value="";}
  function describe(){
    const venue=field("platform").value,mode=field("mode").value,external=mode!=="paper";
    const pass=external&&["okx","bitget"].includes(venue);
    field("passphrase-label").hidden=!pass;
    field("secret-fields").hidden=!external;
    secret.forEach((input,i)=>{
      const used=external&&(i!==2||pass);
      input.disabled=!used;
      input.required=used&&!active;
      input.placeholder=active?"留空保留原凭据":"";
      if(!used)input.value="";
    });
    const note=mode==="paper"?"本地独立记账，使用 "+platform(venue)+" 行情。":
      (venue==="gate"?"Gate API v4 需开通永续合约读取权限，核对出口 IP 白名单。":"请使用对应环境的 API 凭据。")+
      "绑定后自动只读核验，请勿授予提币权限。";
    field("environment-note").textContent=note;
    field("verify").hidden=!active||!external;
    field("delete").hidden=!active;
    field("delete").textContent=external?"解绑账户":"移除账户";
    field("verify").disabled=!!active&&external&&!QuantVerification.available(active);
    field("submit").textContent=active?"保存更改":external?"绑定并核验":"添加账户";
  }
  function populate(id="",exchange="",mode=""){
    clear();message();
    active=accounts.find(a=>a.id===id)||null;
    selector.replaceChildren(new Option("＋ 添加账户",""));
    for(const a of accounts)selector.add(new Option(name(a),a.id));
    $("gate-saved-modes").hidden=!accounts.length;
    selector.value=active?.id||"";
    field("title").textContent=active?"管理交易账户":"添加交易账户";
    field("platform").value=active?.exchange||exchange||QuantDesk.venue();
    field("mode").value=active?.environment||mode||"paper";
    field("alias").value=active?.label||"";
    field("platform").disabled=field("mode").disabled=!!active;
    describe();
    renderDetails();
    if(!active)field("alias").focus();
  }
  function updateSnapshot(a){
    if(!dialog.open||busy||active?.id!==a.id||active.revision!==a.revision)return;
    active.snapshot=a.snapshot;
    renderDetails();
  }
  function renderDetails(){
    field("details").replaceChildren();
    if(!active||active.environment==="paper")return;
    if(QuantVerification.error(active)&&!isFresh(active))message(QuantVerification.error(active),true);
    if(active.snapshot){
      const s=active.snapshot;
      const date=new Date(s.checked_at*1000).toLocaleString("zh-CN",{hour12:false});
      const mode=s.mode==="single"?"单向持仓":s.mode==="dual"?"双向持仓":"仅查看";
      const line=el("div",null,"wallet-check");
      const tag=el("span",isFresh(active)?"已核验":"上次快照",isFresh(active)?"positive":"wallet-expired");
      tag.prepend(QuantVisual.icon(isFresh(active)?"verified":"alert"));
      line.append(tag,el("time",date),el("span",mode+" · "+(s.positions.length?s.positions.length+" 项持仓":"空仓")));
      field("details").append(line,QuantSummary.funds(s,isFresh(active)?"":"is-stale"));
      if(active.exchange==="gate"&&s.equity===null)field("details").append(el("p","Gate 未返回保证金模式，暂不计算总权益。","form-note"));
    }
  }
  async function open(id,options={}){
    if(state.readOnly)return;
    if(busy)return;
    const token=++version;
    callback=options.done||null;
    preferred=options.mode||"";
    clear();message("正在读取交易账户…");form.hidden=true;
    $("gate-saved-modes").hidden=true;field("details").replaceChildren();
    if(!dialog.open)dialog.showModal();
    try{
      const data=await QuantDesk.read("accounts");
      if(token!==version)return;
      accounts=data.accounts;
      form.hidden=false;
      populate(id??(current()||accounts[0]?.id),options.exchange,options.mode);
    }catch(e){if(token===version)message(e.message,true);}
  }
  async function submit(action){
    if(busy)return;
    if(action==="verify"&&secret.some(input=>input.value)){
      message("新凭据尚未保存。请先保存更改再核验，或清空密钥输入框以核验已保存的凭据。",true);
      return;
    }
    const data=active?{id:active.id,revision:active.revision}:{};
    if(action==="save"){
      data.exchange=field("platform").value;data.environment=field("mode").value;
      data.label=field("alias").value.trim();
      if(data.environment!=="paper"&&(!active||secret.some(x=>x.value))){
        if(!window.isSecureContext){message("请在本机或 HTTPS 页面绑定密钥。",true);return;}
        if(active&&!confirm("确认替换 "+name(active)+" 的整组 API 凭据？"))return;
        data.credentials={key:secret[0].value.trim(),secret:secret[1].value.trim(),passphrase:secret[2].value.trim()};
      }
    }else if(action==="remove"&&!confirm("移除 "+name(active)+"？历史回测与成交流水将保留。"))return;
    busy=true;
    if(action==="verify"){
      active.snapshot=null;
      field("details").replaceChildren();
    }
    message(action==="verify"?"正在核对交易所身份、权益与持仓…":"正在保存…");
    const controls=[...dialog.querySelectorAll('button,input,select')].filter(x=>!x.disabled);
    for(const node of controls)node.disabled=true;
    try{
      let result=action==="verify"?await verify(active):await QuantDesk.read("accounts/"+action,data);
      const binding=!!data.credentials;
      delete data.credentials;clear();
      if(action==="remove"){
        accounts=accounts.filter(a=>a.id!==data.id);
        if(current()===data.id)select("");
      }else{
        accounts=accounts.filter(a=>a.id!==result.id).concat(result);
        select(result.id);
      }
      let failure="";
      if(binding){
        message("已保存，正在核验 "+platform(result.exchange)+" 账户…");
        try{result=await verify(result);}
        catch(e){failure="已保存，核验失败 · "+e.message;}
        accounts=accounts.map(row=>row.id===result.id?result:row);
      }
      for(const node of controls)node.disabled=false;
      populate(action==="remove"?accounts[0]?.id:result.id);
      message(failure||(action==="verify"?"核验成功，已读取账户快照。":action==="remove"?"已移除，原账本已保留。":
        binding?"核验成功 · "+name(result):"已保存 "+name(result)+"。"),!!failure);
      await QuantRun.refresh();
      if(!failure&&callback&&(action==="save"||action==="verify")){
        const done=callback;dialog.close();done(result);
      }
    }catch(e){
      message(e.message,true);
      if(action==="verify")void QuantRun.refresh();
    }
    finally{
      busy=false;delete data.credentials;clear();
      if(dialog.open){
        for(const node of controls)node.disabled=false;
        field("platform").disabled=field("mode").disabled=!!active;
        describe();
      }
    }
  }
  form.onsubmit=e=>{e.preventDefault();void submit("save");};
  field("close").onclick=()=>dialog.close();
  dialog.addEventListener("cancel",e=>{if(busy)e.preventDefault();});
  dialog.addEventListener("close",()=>{version++;clear();callback=null;});
  field("delete").onclick=()=>submit("remove");
  field("verify").onclick=()=>submit("verify");
  selector.onchange=()=>populate(selector.value);
  field("add").onclick=()=>populate("",field("platform").value,preferred||field("mode").value);
  field("platform").onchange=field("mode").onchange=()=>{clear();describe();};

  function button(text,fn,cls="text-link"){
    const b=el("button",text,cls);b.type="button";b.onclick=fn;return b;
  }
  function removeButton(task,m,cb,style){
    if(state.readOnly||!["failed","stopped"].includes(task.state))return null;
    const label=task.state==="failed"?"移除异常任务":"移除已暂停任务";
    const remove=button("×",()=>cb.remove(task),style);
    remove.title=label;
    remove.setAttribute("aria-label",label+" "+task.symbol+" "+(taskRecord(m,task)?.name||""));
    remove.disabled=!!m.busy;
    return remove;
  }
  function rail(m,cb,runLabel){
    const content=document.createDocumentFragment(),selected=m.task?.account_id||current();
    const rail=$("terminal-accounts"),viewport=$("terminal-list-body"),offset=viewport.scrollTop;
    // Accounts are already in creation order. Selection only changes highlighting.
    for(const account of m.accounts){
      const tasks=m.tasks.filter(t=>t.account_id===account.id);
      const host=el("section",null,"rail-account"+(selected===account.id?" is-current":""));
      host.dataset.account=account.id;
      const title=button("",toggle,"rail-account-toggle");
      const storage="qx.fold."+account.id;
      const head=el("span",null,"rail-account-heading");
      head.append(el("strong",account.label),el("small",modes[account.environment],"rail-environment"));
      const meta=el("span",null,"rail-account-meta");
      meta.append(el("span",platform(account.exchange)),
        el("span",account.environment==="paper"?tasks.length+" 任务":"可用 "+available(account)+" U","rail-available"));
      title.append(el("i",null,"terminal-chevron"),QuantVisual.venue(account),head,meta);
      title.title=name(account);
      const body=el("div",null,"rail-account-body");
      function toggle(){
        body.hidden=!body.hidden;title.setAttribute("aria-expanded",String(!body.hidden));
        sessionStorage.setItem(storage,body.hidden?"closed":"open");
      }
      body.hidden=sessionStorage.getItem(storage)==="closed";
      title.setAttribute("aria-expanded",String(!body.hidden));
      for(const task of tasks){
        const report=taskRecord(m,task);
        const jump=button("",()=>cb.choose(task.job_id,task.id),"rail-task-link");
        jump.dataset.task=task.id;
        jump.setAttribute("aria-pressed",String(task.id===m.task?.id));
        jump.dataset.state=displayState(task);
        const line=el("span",null,"rail-task-line");
        line.append(el("strong",task.symbol),el("span",runLabel(task),"task-status"));
        jump.append(line,el("span",report?.name||"原任务 · "+task.job_id.slice(-6),"terminal-card-name"));
        jump.title=task.error||name(account);
        const card=el("div",null,"rail-task");
        card.append(jump);
        const remove=removeButton(task,m,cb,"rail-task-remove");
        if(remove)card.append(remove);
        body.append(card);
      }
      if(!state.readOnly){
        const actions=el("div",null,"rail-account-actions");
        const manage=button("",()=>open(account.id),"wallet-action");
        manage.title="管理账户";manage.setAttribute("aria-label","管理账户");manage.append(QuantVisual.icon("manage"));
        actions.append(button("启动策略",()=>QuantLaunch.open(account.id),"rail-account-add"),manage);
        body.append(actions);
      }
      host.append(title,body);content.append(host);
    }
    if(!state.readOnly)content.append(button("＋ 添加账户",()=>open(""),"rail-account-add"));
    const fromRail=rail.contains(document.activeElement);
    rail.replaceChildren(content);
    if(viewport.scrollTop!==offset)viewport.scrollTop=offset;
    const chosen=rail.querySelector('[aria-pressed="true"]');
    const changed=rail.dataset.selected!==chosen?.dataset.task;
    rail.dataset.selected=chosen?.dataset.task||"";
    // A selection from the overview may be outside the rail. Never scroll
    // the document, or move the list for a click within the rail.
    if(changed&&chosen&&!fromRail&&chosen.getClientRects().length){
      const rect=chosen.getBoundingClientRect(),view=viewport.getBoundingClientRect();
      if(rect.bottom<=view.top)viewport.scrollTop+=rect.top-view.top;
      else if(rect.top>=view.bottom)viewport.scrollTop+=rect.bottom-view.bottom;
    }
  }
  const taskRecord=(m,t)=>m.directRuns.find(r=>r.id===t.job_id)||m.reports.find(r=>r.id===t.job_id);
  return {open,updateSnapshot,verify,modes,name,rail,select,current,available,isFresh,balance,button,taskRecord,removeButton};
})();
