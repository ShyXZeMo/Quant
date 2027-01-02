"use strict";

// A local direct launch needs one submission. Exchange orders and historical
// replays still require an explicit review of the frozen account parameters.
const QuantLaunch=(()=>{
  const get=id=>$("batch-"+id);
  const modal=get("launch-dialog"),form=get("launch-form"),send=get("submit");
  const profile=get("profile"),mode=get("mode"),follow=get("follow");
  const feedback=get("feedback"),ack=get("ack");
  const review=get("confirm"),accept=get("accept"),back=get("back"),reviewNote=get("confirm-note");
  const host=get("targets");
  let model,initial,detail,lookupError="",targets=[],ready=null,reviewId,adjustments=[],token=0,sending=false;
  const instant=()=>local()&&(direct()||resume());
  const preferred=()=>model.accounts.find(a=>a.id===initial);
  const plan=()=>get("plan");
  const policy=get("policy");
  const chosen=()=>targets.filter(t=>t.check.checked);
  const direct=()=>profile.value==="direct";
  const record=()=>direct()?detail:[...model.reports,...model.directRuns].find(r=>r.id===profile.value);
  const resume=()=>!direct()&&!!record()?.direct;
  const local=()=>mode.value==="paper";
  const real=()=>mode.value==="live";
  function clear(){
    ready=null;reviewId=undefined;adjustments=[];ack.checked=false;
    if(review.open)review.close();
    accept.disabled=true;plan().replaceChildren();reviewNote.textContent="";
    send.textContent=instant()?(resume()?"继续运行":"启动模拟"):real()?"核对实盘参数":direct()||resume()?"核对模拟盘参数":"核对回测与参数";
    for(const item of targets)item.note.textContent="";
    feedback.textContent="";
  }
  const modeName=QuantPosition.name;
  function positionChange(a){
    return local()?undefined:QuantPosition.change(a.snapshot?.mode,detail.result.position_mode);
  }
  function positionInfo(item){
    const change=positionChange(item.a);
    item.accountInfo.classList.toggle("batch-mode-change",!!change);
    item.accountInfo.textContent=QuantDesk.platform(item.a.exchange)+" · "+
      (change?modeName(change.from)+" → "+modeName(change.to):modeName(item.a.snapshot.mode)||"仅支持查看");
  }
  function marginCode(exchange){
    return detail?.profile?.margin_mode||(exchange==="gate"?null:exchange==="bitget"?detail?.profile?.bitget_margin_mode||"isolated":"isolated");
  }
  function marginName(exchange){
    const code=marginCode(exchange);
    return code==="crossed"?"全仓":code==="isolated"?"逐仓":"沿用合约设置";
  }
  // Render the same per-contract reservation policy used in the launch
  // transaction. Never count an unknown or legacy position as a peer.
  function reservations(a){
    const symbol=record()?.symbol||get("symbol").value;
    const tasks=model.tasks.filter(t=>t.account_id===a.id&&["starting","running","reconcile"].includes(t.state));
    const peers=tasks.filter(t=>t.remote&&t.symbol!==symbol);
    const amount=peers.reduce((sum,t)=>sum+(t.isolation?.budget||0),0);
    let reason="";
    const existing=tasks.find(t=>t.symbol===symbol);
    if(existing)reason=existing.state==="reconcile"?"该合约仍被占用，请到监控与迭代核验仓位和委托":"该合约已有运行中的任务";
    else if(!local()&&peers.length){
      if(marginCode(a.exchange)!=="isolated"||peers.some(t=>!t.isolation||!(t.isolation.budget>0)))
        reason="不同合约同时运行须全部使用逐仓";
      else if(peers.some(t=>t.isolation.mode!==detail.result.position_mode)||
        QuantAccounts.isFresh(a)&&positionChange(a))
        reason="并行任务须使用相同持仓模式";
    }
    const refreshable=!reason;
    if(refreshable&&!local()&&peers.length&&QuantAccounts.isFresh(a)&&!Number.isFinite(a.snapshot.equity))
      reason="请刷新核验账户权益";
    return {peers,amount,reason,refreshable};
  }
  function foreignPosition(a,peers){
    const wire=s=>a.exchange==="okx"?s.replace("_USDT","-USDT-SWAP"):a.exchange==="gate"?s:s.replace("_USDT","USDT");
    return a.snapshot.positions.some(p=>p.margin==="crossed"||!peers.some(t=>
      t.state!=="starting"&&t.isolation&&wire(t.symbol)===p.symbol));
  }
  function strategyHint(p){
    if(p?.rules?.events)return "当前策略含历史事件因子，只支持本地固定回放。";
    const ctx=p?.execution_modules?.context;
    const dual=ctx?!!(ctx.hedge||ctx.long_pct):!!p?.rules?.hedge;
    return "策略要求"+modeName(dual?"dual":"single")+"，如需切换将在启动前确认。";
  }
  function reasons(){
    const issues=[];
    const r=record();
    if(model.disabled)issues.push("此目录从备份恢复，执行已关闭。");
    else if(!model.runnerOnline)issues.push("执行端离线，暂时无法启动任务。");
    if(!local()){
      if(!window.isSecureContext)issues.push("交易所任务请在本机或 HTTPS 工作台启动。");

      if(!r&&QuantBasis.profile()?.rules?.events)issues.push(strategyHint(QuantBasis.profile()));
      if(!direct()&&(r?.source??QuantDesk.selected())!=="public")issues.push("请切换到公开行情，选择或生成公开行情回测。");
    }
    if(detail&&!targets.length)issues.push("请添加"+QuantAccounts.modes[mode.value]+"账户。");
    else if(detail&&!chosen().length&&targets.every(t=>t.check.disabled))issues.push("请查看账户旁的限制原因。");
    return issues;
  }
  // Budget is collateral. The notional cap and order size can legitimately
  // exceed the available collateral when leverage is used.
  function checkBalance(item){
    if(!item.funds)return false;
    const {a,capital,check,funds}=item;
    const amount=capital.valueAsNumber;
    const {amount:reserved}=reservations(a);
    const available=QuantAccounts.isFresh(a)?(reserved>0?
      Math.min(a.snapshot.available,a.snapshot.equity-reserved):a.snapshot.available):null;
    const known=Number.isFinite(available);
    capital.max=String(known?Math.min(1e12,Math.max(0,available)):1e12);
    const over=check.checked&&known&&Number.isFinite(amount)&&amount>available;
    capital.setAttribute("aria-invalid",String(over));
    funds.classList.toggle("conflict",over);
    funds.hidden=!known;
    const value=known?Math.max(0,available).toLocaleString("zh-CN",{maximumFractionDigits:12}):"";
    funds.textContent=known?"可用 "+value+" USDT"+(reserved>0?" · 其他逐仓已分配 "+Number(reserved.toFixed(8))+" USDT":"")+(available<Number(capital.min)?" · 余额不足":over?" · 预算超限":""):"";
    return over;
  }
  function validate(){
    if(!get("block").hidden){send.disabled=true;return;}
    const n=chosen().length,issues=reasons();
    let reading=false,conflict=false,overBudget=false,insufficient=false,invalidFields=false;
    for(const item of targets){
      const {leverage,check,range,limits,waiting}=item;
      if(item.principal){
        const q=QuantPrincipal.quote(item.principal,item.capital.valueAsNumber);
        const msg=q.error||q.summary;
        item.principalNote.textContent=msg;
        item.principalNote.classList.toggle("conflict",!!q.error);
        if(q.error&&check.checked&&!issues.includes(q.error))issues.push(q.error);
        if(!q.error){
          item.cap.max=String(q.ceiling??1e12);
          item.cap.placeholder=q.ceiling==null?"不设上限":String(Number(q.ceiling.toPrecision(12)));
        }
      }
      if(checkBalance(item))overBudget=true;
      if(check.checked&&item.funds&&Number(item.capital.max)<Number(item.capital.min))insufficient=true;
      if(item.fixed)item.fixed.max=String(item.cap.valueAsNumber>0?Math.min(Number(item.cap.max),item.cap.valueAsNumber):Number(item.cap.max));
      for(const field of [item.capital,leverage,item.cap,item.fixed]){
        if(!field||!check.checked||field.readOnly)continue;
        const invalid=!field.validity.valid;
        field.setAttribute("aria-invalid",String(invalid));
        invalidFields||=invalid;
      }
      if(!range)continue;
      const value=leverage.valueAsNumber;
      const invalid=!!(check.checked&&limits&&Number.isFinite(value)&&(value<limits.min||value>limits.max));
      leverage.setAttribute("aria-invalid",String(invalid||!leverage.validity.valid));
      range.classList.toggle("conflict",invalid);
      conflict||=invalid;
      reading||=!!(check.checked&&waiting);
    }
    if(insufficient)issues.push("所选账户可用余额不足最低预算，请刷新余额或取消选择该账户。");
    else if(overBudget)issues.push(resume()?"原任务资金超出可用余额。请选择「直接运行 · 当前策略」后调整本次预算。":"预算超过可用余额。点击箭头按上限填写，或输入更低金额。");
    if(conflict)issues.push(resume()?"原任务杠杆超出合约范围。请选择「直接运行 · 当前策略」后调整本次参数。":"请调整标出的杠杆。点击箭头可回到合约范围。");
    if(invalidFields&&!insufficient&&!overBudget&&!conflict)issues.push("请检查标出的金额与杠杆范围。");
    get("count").textContent="已选 "+n+" / "+targets.length;
    if(instant()&&direct()&&!sending)send.textContent=targets[0]?.a.provisional?"创建模拟账户并启动":"启动模拟";
    if(n>16)issues.push("单批最多选择 16 个账户。");
    const blocked=sending||reading||!detail||!n||issues.length>0||real()&&!model.ownerConfirmation;
    send.disabled=blocked||!!ready;
    accept.disabled=blocked||!ready||!ack.checked;
    back.disabled=ack.disabled=sending;
    if(issues.length)feedback.textContent=issues.join(" ");
    else if(!sending&&!ready&&detail&&!n)feedback.textContent="请选择账户";
  }
  // A saved default can be above today's limit. Show it until the user edits
  // this field. Either arrow brings an out-of-range value to the near bound.
  function number(parent,title,value,min,max,step="any",required=true){
    const wrap=el("div",null,"batch-number"),label=el("label",title),input=el("input");
    const controls=el("div",null,"batch-stepper");
    Object.assign(input,{id:"batch-field-"+host.children.length+"-"+parent.children.length,
      type:"number",value:value??"",min,max,step,required,placeholder:required?"":"沿用策略",readOnly:resume()});
    label.htmlFor=input.id;
    controls.append(input);wrap.append(label,controls);parent.append(wrap);
    if(input.readOnly)return input;
    const adjust=direction=>{
      if(input.disabled||sending||ready)return;
      const lo=Number(input.min),hi=Number(input.max),current=input.valueAsNumber;
      if(hi<lo)return;
      const next=!Number.isFinite(current)||current<lo?lo:current>hi?hi:
        Number((current+direction).toPrecision(15));
      input.value=String(Math.min(hi,Math.max(lo,next)));
      input.dispatchEvent(new Event("input",{bubbles:true}));
    };
    for(const direction of [1,-1]){
      const up=direction===1,b=el("button",null,up?"batch-up":"batch-down");
      b.type="button";b.title=(up?"增加":"减少")+title.split(" · ")[0];
      b.setAttribute("aria-label",b.title);b.setAttribute("aria-controls",input.id);
      b.onclick=()=>adjust(direction);controls.append(b);
    }
    input.onkeydown=e=>{
      if(e.key==="ArrowUp"||e.key==="ArrowDown"){
        e.preventDefault();adjust(e.key==="ArrowUp"?1:-1);
      }
    };
    input.oninput=()=>{
      const hi=Number(input.max);
      if(input.disabled||sending||ready)return;
      input.dataset.edited="true";
      if(hi>=Number(input.min)&&input.valueAsNumber>hi)input.value=String(hi);
    };
    return input;
  }
  // Group only the visible live accounts. Late replies from a prior
  // strategy, symbol or mode cannot change the current form.
  function loadLimits(symbol){
    const rows=targets,groups=new Map();
    for(const item of rows){
      if(!item.range)continue;
      const venue=item.a.exchange;
      if(!groups.has(venue))groups.set(venue,[]);
      groups.get(venue).push(item);
    }
    for(const [exchange,items] of groups){
      const query=new URLSearchParams({exchange,symbol});
      QuantDesk.read("runner/limits?"+query).then(reply=>{
        if(targets!==rows||!modal.open)return;
        const limit=reply.limits;
        if(reply.exchange!==exchange||reply.symbol!==symbol||!Number.isInteger(limit?.min)||!Number.isInteger(limit?.max)||limit.min<1||limit.max<limit.min)throw Error();
        for(const item of items){
          item.limits={min:limit.min,max:Math.min(200,limit.max)};
          item.leverage.min=String(limit.min);
          item.leverage.max=String(item.limits.max);
          // A user may have edited while the exchange range was in flight.
          if(item.leverage.dataset.edited&&!item.leverage.readOnly)item.leverage.oninput();
          item.range.textContent="合约 "+limit.min+"–"+item.limits.max+"×";
        }
      }).catch(()=>{
        if(targets===rows)for(const item of items)item.range.textContent="提交时重查范围";
      }).finally(()=>{
        if(targets!==rows||!modal.open)return;
        for(const item of items)item.waiting=false;
        validate();
      });
    }
  }
  function row(a){
    const box=el("div",null,"batch-target has-limit");
    const check=el("input"),title=el("label",null,"check");
    const report=record(),r=detail.result;
    const {peers,reason:busy,refreshable}=reservations(a);
    const fresh=QuantAccounts.isFresh(a);
    const reason=busy?busy:
      !local()&&report.source!=="public"?"需要公开行情回测":
      !local()&&!fresh?"":
      !local()&&!modeName(r.position_mode)?"请重新加载回测，持仓模式未确认":
      !local()&&a.snapshot.mode==="view"?"该账户配置仅支持查看":
      !local()&&!modeName(a.snapshot.mode)?"持仓模式未知，请刷新核验":
      !local()&&foreignPosition(a,peers)?"请先核对当前合约或未知持仓":
      !["public","sample"].includes(report.source)&&report.exchange!==a.exchange?"归档平台不匹配":"";
    check.type="checkbox";check.disabled=!!reason;check.checked=!reason&&(initial===a.id||resume());
    check.dataset.account=a.id;
    const text=el("span",a.label);
    const accountInfo=el("small",QuantDesk.platform(a.exchange)+" · "+(reason||(local()?"本地模拟":!fresh?"核对时刷新账户":modeName(a.snapshot.mode))));
    text.append(accountInfo);
    const extra=r.aggregate_exchanges||report.aggregate_exchanges||[];
    const sources=r.data_sources||report.data_sources;
    const usesInterest=!!sources?.open_interest||!!r.open_interest_coverage?.points||
      QuantExecution.needsInterest(QuantExecution.signalRule(detail.profile));
    if(!reason&&report.source==="public"&&(r.realtime||r.signal_source&&r.signal_source!=="account"||extra.length||sources||usesInterest)){
      const market=r.signal_source&&r.signal_source!=="account"?r.signal_exchange:a.exchange;
      const fill=market===a.exchange?"":" · 成交 "+QuantDesk.platform(a.exchange);
      const group=extra.length?" · 持仓量 "+QuantExecution.marketLabel(market,extra):"";
      const overview=sources||usesInterest&&!extra.length?
        QuantExecution.describe({data_sources:sources},QuantDesk.platform(market),usesInterest,QuantDesk.platform(a.exchange))+" · 成交 "+QuantDesk.platform(a.exchange):
        "信号 · "+QuantDesk.platform(market)+fill+group;
      text.append(el("span",overview,"batch-signal-market"));
    }
    title.append(check,QuantVisual.venue(a),text);box.append(title);
    const budget=!local()&&!resume()&&!direct()?r.strategy_capital??r.capital:r.capital;
    const capital=number(box,local()?"期初资金 · USDT":"资金预算 · USDT",budget,0.01,1e12);
    const leverage=number(box,"杠杆 · 倍",r.leverage,1,200,1);
    const config=QuantPrincipal.policy(detail.profile);
    const principal=config?.allocation?.principal?config:null;
    const initialCap=principal&&!resume()?detail.research_settings?.max_notional_usdt||null:r.max_notional_usdt;
    const cap=number(box,principal?"本次名义上限 · USDT":"名义上限 · USDT",initialCap,0.01,r.max_notional_usdt??1e12,"any",false);
    const fixed=!principal&&r.sizing?.method==="fixed"?number(box,"每笔金额 · USDT",r.sizing.notional_usdt,0.01,1e12):null;
    if(fixed)box.classList.add("has-fixed");
    const item={a,check,capital,leverage,cap,fixed,accountInfo,note:el("p",null,"batch-result")};
    if(principal){
      item.principal=principal;
      item.principalNote=el("small",null,"batch-signal-market");
      text.append(item.principalNote);
      cap.title="留空沿用等比模块。填写金额仅用于进一步限制本次名义上限。";
    }
    if(!local()&&!reason){
      if(fresh)positionInfo(item);
      const funds=el("span","","batch-funds");
      funds.id="batch-available-"+a.id;
      capital.setAttribute("aria-describedby",funds.id);
      item.funds=funds;
      text.append(funds);
    }
    if(!local()&&!reason){
      const margin=el("span",marginName(a.exchange),"contract-setting");
      margin.classList.toggle("crossed",marginCode(a.exchange)==="crossed");
      margin.title="来自策略的保证金设置，账户不符时会先列出差异。";
      text.append(margin);
    }
    if(real()&&!reason&&model.ownerConfirmation&&a.exchange!=="binance"){
      item.waiting=true;
      item.range=el("span","查询合约范围…","batch-leverage-range");
      item.range.title="交易所公布的合约杠杆范围。实际账户可用范围可能更小。";
      text.append(item.range);
    }
    function enabled(){
      for(const field of [capital,leverage,cap,fixed])if(field)field.disabled=!check.checked;
      for(const b of box.querySelectorAll(".batch-stepper button"))b.disabled=!check.checked;
    }
    check.onchange=()=>{enabled();validate();};enabled();
    if(!local()&&refreshable){
      const button=el("button",null,"wallet-action batch-refresh");
      button.append(QuantVisual.icon("refresh"));button.title="刷新核验";button.setAttribute("aria-label","刷新核验");
      button.type="button";
      button.onclick=async()=>{
        if(sending)return;
        clear();lock(true);
        const id=++token;
        try{
          item.note.textContent="正在读取交易所账户…";
          const next=await QuantAccounts.verify(a);
          if(id===token){lock(false);accountAdded(next);validate();}
        }catch(e){if(id===token)item.note.textContent=e.message;}
        finally{if(id===token)lock(false);}
      };
      box.append(button);
    }
    box.append(item.note);host.append(box);
    return item;
  }
  // Show a strategy-wide restriction once, before requesting account checks.
  function blocked(problem){
    const edit=get("edit");
    get("block").hidden=!problem;
    get("description").hidden=!!problem&&direct();
    get("reload").hidden=!lookupError;
    edit.hidden=true;
    if(!problem)return false;
    // A historical report can reference a research-only strategy excluded
    // from the current launch picker. Offer an editor only for a saved ID.
    const id=get("strategy").value;
    const saved=state.profiles&&libraryProfiles(state.profiles).find(p=>p.id===id);
    const snapshot=detail?.profile;
    const history=snapshot?.execution_modules?.calibrated||snapshot?.projection&&!detail?.direct;
    get("block-title").textContent=history?"当前配置仅支持历史回测":
      lookupError?"无法读取本次启动参数":"当前策略不能提交交易所";
    get("block-reason").textContent=problem;
    if(saved){edit.href="#strategies/"+encodeURIComponent(id);edit.hidden=false;}
    get("accounts-heading").parentElement.hidden=true;
    get("risk").hidden=true;
    get("links").hidden=false;
    send.disabled=true;
    return true;
  }
  function sitePolicy(){
    const locked=real()&&!model.ownerConfirmation&&model.runnerOnline&&!model.disabled;
    const box=get("access");
    box.hidden=!locked;
    policy.hidden=!real();
    if(!real())return;
    const allowed=model.ownerConfirmation&&model.runnerOnline&&!model.disabled;
    policy.dataset.enabled=String(allowed);
    policy.replaceChildren(QuantVisual.icon("verified"),document.createTextNode(allowed?"所有者确认":"实盘锁定"));
    if(!locked)return;
    const [title,help]={
      runner_disabled:["执行端已关闭实盘","请由部署管理员检查执行端的 QUANTXZEMO_ENABLE_LIVE 设置。"],
      web_disabled:["本站已关闭实盘","需要部署管理员在服务器启用 QUANTXZEMO_ENABLE_LIVE。无需重新绑定 API。"],
      read_only:["共享工作区只读","请切回本人工作区管理账户。"],
    }[model.liveAccess]||["本站未开放实盘","请联系部署管理员检查网页和执行端的实盘设置。"];
    get("access-title").textContent=title;
    get("access-detail").textContent=help;
  }
  async function checkAccess(){
    const button=get("access-refresh");
    if(sending||button.disabled||!modal.open||!real())return;
    const current=model,user=state.user?.id;
    button.disabled=true;
    try{
      const info=await QuantDesk.read("runners");
      if(current!==model||!modal.open||!real()||leavingWorkspace||state.readOnly||user!==state.user?.id)return;
      Object.assign(model,{accounts:info.accounts,runnerOnline:info.runner_online,ownerConfirmation:info.owner_confirmation,
        liveAccess:info.live_access,disabled:info.disabled});
      await lookup(true);
    }catch(error){
      if(current===model&&modal.open&&real())get("access-detail").textContent="读取服务状态失败，请重试。";
    }finally{button.disabled=false;}
  }
  function render(){
    clear();host.replaceChildren();targets=[];
    modal.dataset.mode=mode.value;
    const r=record(),p=detail?.result;
    sitePolicy();
    const allowed=!direct()&&!resume()&&local()&&["public","sample"].includes(r?.source);
    if(!allowed)follow.value=local()&&!direct()&&!resume()?"fixed":"follow";
    follow.options[1].textContent=local()&&!direct()&&!resume()?"回放后跟随新行情":"从启动时刻跟随新行情";
    follow.disabled=!allowed;
    get("description").textContent=r&&!direct()&&!resume()?[r.symbol,QuantDesk.platform(r.exchange),r.start+" 至 "+r.end+" UTC",r.sample_seconds+" 秒"].join(" · "):"请先选择一份已完成的回测。";
    get("risk").textContent=local()?"":(modeName(p?.position_mode)||"")+" · 启动合约须空仓且无挂单，逐仓可并行不同合约"+(real()?" · 实盘使用真实资金":" · 交易所模拟盘");
    QuantBasis.describe(r,detail);
    if(blocked(lookupError||(!local()&&p?.exchange_block)))return;
    if(!local()&&!r&&!direct()&&QuantBasis.profile())get("description").textContent+=strategyHint(QuantBasis.profile());
    if(p){
      targets=model.accounts.filter(a=>a.environment===mode.value&&(!resume()||a.id===r.account_id)).map(row);
      if(real())loadLimits(r.symbol);
      if(instant()&&direct()&&!targets.length){
        const exchange=QuantDesk.venue();
        targets.push(row({id:"new-paper",exchange,environment:"paper",label:"默认模拟",provisional:true}));
      }
      if(targets.length===1&&!targets[0].check.disabled){
        targets[0].check.checked=true;targets[0].check.onchange();
      }
    }
    validate();
    if(!r&&!feedback.textContent)feedback.textContent=direct()?"正在核对策略参数…":"生成回测不会启动任何交易任务。";
  }
  let runtimeEdits=null;
  async function lookup(keep=false){
    if(keep===true&&targets.length)runtimeEdits=new Map(targets.map(t=>[t.a.id,{
      selected:t.check.checked,values:[t.capital,t.leverage,t.cap,t.fixed].map(f=>f?.value),
    }]));
    if(keep!==true)runtimeEdits=null;
    const id=++token;
    lookupError="";detail=null;render();
    if(!record()&&!direct())return;
    try{
      const selected=direct()?await QuantDesk.read("runner/preview",QuantBasis.direct()):model.job?.id===profile.value?model.job:await QuantDesk.read("job?id="+profile.value);
      if(id!==token){return;}
      detail=selected;render();
      if(runtimeEdits){
        for(const t of targets){
          const prior=runtimeEdits.get(t.a.id);
          if(!prior||t.check.disabled)continue;
          t.check.checked=prior.selected;
          [t.capital,t.leverage,t.cap,t.fixed].forEach((field,i)=>{
            if(field&&prior.values[i]!=null)field.value=prior.values[i];
          });
          t.check.onchange();
        }
        validate();
      }
    }catch(e){if(id===token){lookupError=e.message||"启动参数读取失败";render();}}
  }
  async function open(id,jobId){
    if(state.readOnly||sending||modal.open)return;
    if(!state.profiles){
      const request=++token,user=state.user?.id;
      try{await fetchProfiles();}
      catch(e){if(request===token)notice("读取策略失败 · "+e.message);return;}
      if(request!==token||sending||leavingWorkspace||state.readOnly||user!==state.user?.id||!state.profiles)return;
    }
    model=QuantRun.view();
    const account=id||QuantAccounts.current();
    const fallback=model.accounts.length===1?model.accounts[0].id:null;
    const environments=new Set(model.accounts.map(a=>a.environment));
    const environment=environments.size===1?model.accounts[0].environment:"paper";
    show(model.accounts.some(a=>a.id===account)?account:fallback,jobId||null,environment);
  }
  // A saved strategy is a selection, never an instruction to start. Open
  // the same dialog as the terminal with fresh reports and account revisions.
  async function configure(profileId,environment,symbol){
    if(state.readOnly||sending)return;
    const latest=await QuantDesk.read("runners");
    const view=QuantRun.view(profileId),profile=view.profiles.find(p=>p.id===profileId);
    if(!profile)throw Error("当前策略仅可查阅，不能分配交易账户。");
    model={...view,profile,symbol,accounts:latest.accounts,reports:latest.reports,directRuns:latest.direct_runs||[],tasks:latest.tasks,
      runnerOnline:latest.runner_online,ownerConfirmation:latest.owner_confirmation,liveAccess:latest.live_access,disabled:latest.disabled};
    show(null,null,environment);
  }
  function show(id,jobId,environment){
    initial=typeof id==="string"?id:null;
    const chosenAccount=preferred();
    const retry=jobId&&model.task?.job_id===jobId&&model.task.state==="failed";
    get("heading").textContent=retry?"重新运行":jobId?.startsWith("direct-")?"继续运行":"启动策略";
    mode.value=chosenAccount?.environment||environment;
    follow.value=jobId?$("qx-run-follow").value||"fixed":"follow";
    if(!modal.open)modal.showModal();
    get("scroll").scrollTop=0;
    QuantBasis.setup(model,chosenAccount,jobId,lookup);
  }
  async function createReport(){
    if(sending||!form.reportValidity())return;
    const id=++token;
    lock(true);
    try{
      feedback.textContent="正在准备行情与回测…";
      let job=await QuantDesk.read("backtest",QuantBasis.request());
      while(id===token&&job.status!=="done"){
        if(!["queued","running"].includes(job.status))throw Error(job.error||"回测未完成，请检查回测记录。");
        feedback.textContent="正在生成开仓依据 · "+job.progress;
        await new Promise(done=>setTimeout(done,1000));
        if(id!==token)return;
        job=await QuantDesk.read("job/status?id="+job.id);
      }
      if(id!==token)return;
      const {reports}=await QuantDesk.read("runners?job_id="+encodeURIComponent(job.id));
      if(id!==token)return;
      if(!reports.some(r=>r.id===job.id))throw Error("回测列表已变化，请重新打开本窗口。");
      model.reports=reports;
      lock(false);
      QuantBasis.populate(job.id);
    }catch(e){if(id===token)feedback.textContent=e.message;}
    finally{if(id===token)lock(false);}
  }
  function lock(yes){
    sending=yes;get("create").disabled=yes;get("options").disabled=yes;get("close").disabled=yes&&!!ready;
    validate();
  }
  async function refreshSelected(list,id){
    if(local())return;
    for(const item of list){
      if(id!==token)return;
      if(QuantVerification.checking(item.a)||!QuantAccounts.isFresh(item.a)){
        item.note.textContent="正在核验 "+QuantDesk.platform(item.a)+" · "+item.a.label+"…";
        let next;
        try{next=await QuantAccounts.verify(item.a);}
        catch(error){item.note.textContent="核验失败";throw Error(item.a.label+" · "+error.message);}
        if(id!==token)return;
        item.a=next;
        model.accounts=model.accounts.map(a=>a.id===next.id?next:a);
        positionInfo(item);
        item.note.textContent="";
      }
      const a=item.a,s=a.snapshot,{peers,reason:busy}=reservations(a);
      const reason=!QuantAccounts.isFresh(a)||!Number.isFinite(s.available)?"账户余额未更新，请刷新核验":!modeName(detail.result.position_mode)?"策略持仓模式未知，请重新核对":
        !modeName(s.mode)?"账户持仓模式未知或仅支持查看":
        busy?busy:foreignPosition(a,peers)?"请先核对当前合约或未知持仓":checkBalance(item)?"资金预算超出可用余额":"";
      if(reason)throw Error(a.label+" · "+reason);
    }
  }
  async function prepare(){
    if(real()&&!model.ownerConfirmation)return;
    const id=++token;
    const list=chosen();
    lock(true);feedback.textContent="正在为 "+list.length+" 户核对策略快照和行情…";
    try{
      if(instant()&&direct()&&list.length===1&&list[0].a.provisional){
        const {exchange,environment,label}=list[0].a;
        const saved=await QuantDesk.read("accounts/save",{exchange,environment,label});
        if(id!==token)return;
        list[0].a=saved;initial=saved.id;model.accounts=[...model.accounts,saved];
        list[0].check.dataset.account=saved.id;
      }
      await refreshSelected(list,id);
      if(id!==token)return;
      const changes=new Map(list.map(t=>[t.a.id,positionChange(t.a)]));
      const switching=list.some(t=>changes.get(t.a.id));
      const input=list.map(t=>({account_id:t.a.id,revision:t.a.revision,initial_usdt:t.capital.valueAsNumber,
        leverage:t.leverage.valueAsNumber,max_notional_usdt:t.cap.value?t.cap.valueAsNumber:null,
        fixed_notional_usdt:t.fixed?.valueAsNumber}));
      const spec=direct()?{direct:QuantBasis.direct()}:{job_id:profile.value};
      const jobs=resume()?list.map(t=>({job_id:profile.value,account_id:t.a.id,exchange:t.a.exchange,revision:t.a.revision})):
        await QuantDesk.read("runner/prepare",{...spec,targets:input,review_position_changes:switching||undefined});
      if(id!==token)return;
      if(jobs.length!==list.length||!list.every(row=>jobs.some(j=>j.account_id===row.a.id&&j.revision===row.a.revision)))throw Error("账户或版本已变化，请刷新后重试。");
      while(!direct()&&!resume()&&id===token){
        let count=0;
        const statuses=new Map();
        for(const target of jobs){
          const row=list.find(t=>t.a.id===target.account_id);
          if(!statuses.has(target.job_id))statuses.set(target.job_id,await QuantDesk.read("job/status?id="+target.job_id));
          const job=statuses.get(target.job_id);
          if(id!==token)return;
          const success=job.status==="done";
          if(success)count++;
          const summary=success?" · 收益率 "+job.result.return_pct.toFixed(2)+"% · 最大回撤 "+job.result.max_drawdown_pct.toFixed(2)+"%":" · "+job.progress;
          const href=el("a",QuantDesk.platform(target.exchange)+" · "+(success?"回测已完成":"回测中")+" ↗","text-link");
          href.href="/research/#job="+target.job_id;href.target="_blank";href.rel="noopener";
          row.note.replaceChildren(href,document.createTextNode(summary));
          if(["failed","cancelled"].includes(job.status))throw Error(row.a.label+" · "+(job.error||"回测已取消"));
        }
        if(count===list.length)break;
        feedback.textContent="准备回测依据 · "+count+" / "+list.length+" 已完成";
        await new Promise(r=>setTimeout(r,1200));
      }
      if(id!==token)return;
      for(const job of jobs)job.position_change=changes.get(job.account_id);
      if(!local()){
        feedback.textContent="正在核对交易所持仓、保证金模式与杠杆…";
        const challenge=await QuantDesk.read("runner/review",{targets:jobs.map(startTarget),inspect_settings:true});
        if(id!==token)return;
        if(!challenge.review_id||!Array.isArray(challenge.settings_changes))throw Error("启动核对未完成，请刷新窗口。");
        if(challenge.checked_modes){
          for(const item of list){
            const actual=challenge.checked_modes[item.a.id];
            if(!modeName(actual))throw Error("账户持仓模式核对不完整，请重试。");
            if(actual===item.a.snapshot.mode)continue;
            item.a={...item.a,snapshot:{...item.a.snapshot,mode:actual}};
            model.accounts=model.accounts.map(a=>a.id===item.a.id?item.a:a);
            jobs.find(j=>j.account_id===item.a.id).position_change=positionChange(item.a);
            positionInfo(item);
          }
        }
        QuantPosition.validate(challenge.settings_changes,list,detail.result.position_mode,get("symbol").value,marginCode);
        adjustments=challenge.settings_changes;
        reviewId=challenge.review_id;
      }
      ready=jobs;
      if(instant()){await start();return;}
      review.dataset.mode=mode.value;
      get("confirm-mode").textContent=QuantAccounts.modes[mode.value];
      plan().replaceChildren(el("strong",get("symbol").value+" · "+(detail.name||get("strategy").selectedOptions[0]?.text)),
        el("span",get("description").textContent));
      for(const item of list){
        const line=el("div",null,"approval-account");
        const setting=local()?"":" · "+marginName(item.a.exchange);
        line.append(el("span",QuantDesk.platform(item.a.exchange)+" · "+item.a.label+setting),
          el("b",(local()?"期初资金 ":"预算 ")+item.capital.value+" USDT · "+item.leverage.value+"×"+(item.cap.value?" · 名义上限 "+item.cap.value+" USDT":"")+(item.fixed?" · 每笔 "+item.fixed.value+" USDT":"")));
        if(item.principalNote)line.append(el("small",item.principalNote.textContent));
        const {peers,amount}=reservations(item.a);
        if(!local()&&peers.length)line.append(el("small","并行逐仓 · "+peers.map(t=>t.symbol).join("、")+" 已分配 "+Number(amount.toFixed(8))+" USDT"));
        const signal=item.accountInfo.parentElement.querySelector(".batch-signal-market");
        if(signal)line.append(el("small",signal.textContent));
        const sources=jobs.find(job=>job.account_id===item.a.id)?.market_sources||detail.result?.market_sources||detail.market_sources;
        if(sources)line.append(el("small","自定义行情接口 · "+sources));
        plan().append(line);
      }
      if(!local()&&list.some(t=>marginCode(t.a.exchange)!=="isolated")){
        const inherit=list.some(t=>!marginCode(t.a.exchange));
        plan().append(el("span",(inherit?"Gate 沿用合约设置。":"")+"全仓可能使用本次预算之外的账户保证金。","contract-review"));
      }
      get("ack-text").textContent=real()?"已核对 "+jobs.length+" 个实盘账户及本次参数":"已核对 "+jobs.length+" 个账户和运行参数";
      accept.textContent=adjustments.length?"核对交易所设置":real()?"确认并启动实盘":"启动所选账户";
      reviewNote.textContent=(real()?"实盘使用真实资金，仅授权本次任务。":"")+
        (adjustments.length?"有 "+adjustments.length+" 户需要另行确认交易所设置。":local()?"本次仅在本地模拟。":"");
      feedback.textContent="";
      review.showModal();
      plan().scrollTop=0;
      requestAnimationFrame(()=>{if(ready&&review.open)back.focus({preventScroll:true});});
    }catch(e){if(id===token)feedback.textContent=e.message;}
    finally{if(id===token)lock(false);}
  }
  function startTarget(t){
    return {job_id:t.job_id,account_id:t.account_id,revision:t.revision,follow:follow.value==="follow",position_change:t.position_change};
  }
  async function start(){
    if(!ready||real()&&!model.ownerConfirmation||!instant()&&(!review.open||!ack.checked||sending||accept.disabled))return;
    const id=++token;
    lock(true);
    try{
      const accounts=chosen();
      await refreshSelected(accounts,id);
      if(id!==token||!modal.open)return;
      let switching=false;
      for(const job of ready){
        const a=accounts.find(t=>t.a.id===job.account_id)?.a;
        const current=a&&positionChange(a);
        if(!a||a.revision!==job.revision||current?.from!==job.position_change?.from||current?.to!==job.position_change?.to)
          throw Error("账户或持仓模式已变化，请重新核对。");
        if(current)switching=true;
      }
      if(adjustments.length){
        QuantPosition.validate(adjustments,accounts,detail.result.position_mode,get("symbol").value,marginCode);
        const changes=adjustments.map(change=>({...change,a:accounts.find(t=>t.a.id===change.account_id).a}));
        const accepted=await QuantPosition.confirm(changes,ready.length,real(),detail.name||get("strategy").selectedOptions[0]?.text);
        if(id!==token||!modal.open)return;
        if(!accepted){
          ack.checked=false;
          reviewNote.textContent="已取消交易所设置变更，本批未启动。";
          requestAnimationFrame(()=>{if(ready&&review.open)back.focus({preventScroll:true});});
          return;
        }
      }
      feedback.textContent="正在提交任务…";
      if(review.open)reviewNote.textContent=feedback.textContent;
      const list=ready.map(t=>({...startTarget(t),
        confirmation:mode.value==="demo"?["确认模拟盘下单",t.account_id,t.job_id].join(":"):undefined}));
      const tasks=await QuantDesk.read("runner/batch",{targets:list,review_id:reviewId,confirm_position_changes:switching||undefined,confirm_settings:adjustments.length?adjustments:undefined});
      if(review.open)review.close();
      modal.close();
      location.hash="run";
      QuantRun.focus(tasks[0]);
    }catch(e){
      clear();feedback.textContent=e.message;
    }finally{lock(false);get("close").disabled=false;}
  }
  function updateSnapshot(a){
    if(!modal.open||!detail||sending)return;
    if(targets.some(t=>t.a.id===a.id&&t.a.revision===a.revision))accountAdded(a);
  }
  function accountAdded(account){
    if(!modal.open||!detail)return;
    // Re-render the available accounts without discarding budgets already
    // typed for other accounts. Any prior confirmation must be repeated.
    const drafts=new Map(targets.map(t=>[t.a.id,t]));
    model.accounts=model.accounts.some(a=>a.id===account.id)?
      model.accounts.map(a=>a.id===account.id?account:a):[...model.accounts,account];
    if(!drafts.has(account.id))initial=account.id;
    render();
    for(const item of targets){
      const prior=drafts.get(item.a.id);
      if(!prior||prior.a.revision!==item.a.revision||item.check.disabled)continue;
      for(const key of ["capital","leverage","cap","fixed"]){
        if(item[key]&&prior[key])item[key].value=prior[key].value;
      }
      item.check.checked=prior.check.checked;
      item.check.onchange();
    }
    validate();
    if(account.environment!==mode.value&&initial===account.id){
      mode.value=account.environment;
      if(direct())void lookup();else render();
    }
    else targets.find(t=>t.a.id===account.id)?.note.parentElement.scrollIntoView({block:"nearest"});
  }
  get("add-account").onclick=()=>QuantAccounts.open("",{mode:mode.value,exchange:direct()?QuantDesk.venue():record()?.exchange||QuantDesk.venue(),done:accountAdded});
  get("close").onclick=()=>modal.close();
  function revise(){
    if(sending||!review.open)return;
    clear();validate();
    send.focus({preventScroll:true});
  }
  back.onclick=revise;
  review.oncancel=e=>{e.preventDefault();revise();};
  ack.onchange=validate;
  accept.onclick=()=>{if(!accept.disabled)void start();};
  modal.addEventListener("cancel",e=>{if(sending&&ready)e.preventDefault();});
  modal.addEventListener("close",()=>{++token;QuantPosition.cancel();clear();lock(false);void QuantRun.refresh();});
  get("reload").onclick=lookup;
  get("access-refresh").onclick=checkAccess;
  get("create").onclick=createReport;mode.onchange=()=>direct()?lookup():render();
  form.oninput=e=>{
    clear();
    if(e.target===get("symbol")&&direct()){++token;detail=null;}
    validate();
  };
  form.onsubmit=e=>{e.preventDefault();if(!get("create").hidden)void createReport();else if(!send.disabled&&!ready)void prepare();};
  $("qx-run-accounts").onclick=()=>{ $("terminal-config").hidden=true;$("qx-params").setAttribute("aria-expanded","false");open(); };
  return {open,configure,strategyHint,updateSnapshot};
})();
