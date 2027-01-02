"use strict";

const QuantTerminal = (()=>{
  const E=QuantEvidence;
  const {facts,num,clock,dir}=E;
  const preparation={warming:"准备行情",aligning:"对齐行情",checking:"核对设置",adjusting:"修改设置",verifying:"复核设置",verified:"复核通过"};
  const runLabel=t=>({reconcile:"需核查委托",starting:preparation[t?.feed_state]||(t?.direct||t?.remote?"启动中":"回放中"),running:t?.feed_state==="recovering"?"行情恢复中":t?.remote?"运行中":t?.follow?"跟随中":"回放中",finished:"已核对",stopped:"已暂停",failed:"运行异常"})[displayState(t)]||"待启动";
  const environment=m=>QuantAccounts.modes[m.account?.environment]||(m.task?.remote?"交易所账户":"本地模拟");
  const getSignals=m=>{
    const signals=new Map();
    if(!m.task)for(const s of m.job?.result?.signals||[])signals.set(key(s),s);
    for(const row of steps(m))if(row.signal){
      const signal={...row.signal,observed_ms:row.observed_ms};
      signals.set(key(signal),signal);
    }
    return [...signals.values()].sort((a,b)=>(b.observed_ms??b.ts*1000)-(a.observed_ms??a.ts*1000));
  };
  const key=s=>(s.observed_ms??s.ts*1000)+"-"+s.side;
  const decisionTime=s=>clock(s.ts)+(s.observed_ms!=null?"."+String(s.observed_ms%1000).padStart(3,"0"):"");
  const steps=m=>{
    if(!m.more.length)return m.activity?.steps||[];
    const rows=new Map();
    for(const s of [...m.more,...(m.activity?.steps||[])])rows.set([s.observed_ms??s.point.ts*1000,s.orders?.[0]?.id,s.fills?.[0]?.order_id,s.signal?.side].join("/"),s);
    return [...rows.values()].sort((a,b)=>(b.observed_ms??b.point.ts*1000)-(a.observed_ms??a.point.ts*1000));
  };
  const inputs=p=>p?.rules||p?.decision_rules||{};
  const study=m=>"/research/#profile="+encodeURIComponent(m.profile?.id||"")+"&symbol="+encodeURIComponent(m.symbol)+"&exchange="+encodeURIComponent(m.record?.exchange||m.account?.exchange||QuantDesk.venue());
  const report=id=>"/research/#job="+encodeURIComponent(id);
  const link=(label,href)=>{const a=el("a",label,"text-link");a.href=href;return a;};
  const note=text=>el("p",text,"form-note");
  const latest=m=>getSignals(m)[0];
  let callbacks,strategyKey="",railKey="",menuKey="",settingsKey="",renderKey="",feedback="";
  function reset(){
    QuantLedgerHistory.reset();
    railKey=menuKey=settingsKey=renderKey=feedback="";
    $("qx-run-follow").value="fixed";
    txt("terminal-feedback","");
    txt("terminal-financing","");
    $("terminal-financing").title="";
    txt("terminal-advice","");
    recoveryLog(null);
    $("account-menu").hidden=true;
    $("account-heading-button").setAttribute("aria-expanded","false");
  }
  function init(cb){
    $("qx-run-name").onchange=e=>cb.selectProfile(e.target.value);
    callbacks=cb;
    const toggle=(open)=>{
      $("terminal-config").hidden=!open;
      $("qx-params").setAttribute("aria-expanded",String(open));
      if(open){
        const bounds=$("terminal-config-pane").getBoundingClientRect();
        const room=window.innerHeight-bounds.bottom;
        $("terminal-config").classList.toggle("qx-above",room<220&&bounds.top>room);
        $("terminal-config").style.setProperty("--config-room",Math.max(160,(room<220&&bounds.top>room?bounds.top-60:room)-14)+"px");
      }
    };
    $("qx-params").onclick=()=>toggle($("terminal-config").hidden);
    $("qx-run-report").onchange=e=>cb.choose(e.target.value);
    $("qx-run-follow").onchange=()=>QuantRun.render();
    const action=()=>{
      toggle(false);feedback="";
      if(QuantRun.view().task?.state==="reconcile"){
        jumpRunStep("monitor");
        $("terminal-review").scrollIntoView({block:"nearest"});return;
      }
      cb.control($("qx-run-follow").value==="follow");
    };
    $("terminal-review-confirm").onclick=()=>{
      const current=QuantRun.view().task;
      if(current?.state==="reconcile"&&$("terminal-review").dataset.task===current.id+"/"+current.generation)cb.control();
    };
    $("terminal-task-control").onclick=$("qx-run-confirm").onclick=action;
    $("account-heading-button").onclick=()=>{
      const show=$("account-menu").hidden;
      $("account-menu").hidden=!show;
      $("account-heading-button").setAttribute("aria-expanded",String(show));
    };
    const dismiss=e=>{
      const escape=e.key==="Escape";
      if(!e.target.closest?.("#terminal-config-pane")||escape)toggle(false);
      if(!e.target.closest?.("#account-picker")||escape){
        $("account-menu").hidden=true;
        $("account-heading-button").setAttribute("aria-expanded","false");
      }
    };
    document.addEventListener("click",dismiss);
    document.addEventListener("keydown",e=>{if(e.key==="Escape")dismiss(e);});
  }
  function rail(m){
    const stamp=JSON.stringify([m.id,m.busy,m.runnerOnline,m.task?.id,m.accounts,QuantAccounts.current(),m.profile?.id,m.directRuns.map(r=>r.id),m.reports,m.tasks.map(t=>[t.id,t.generation,t.state,t.feed_state,t.error,t.unresolved_order]),state.profiles?.revision]);
    if(stamp===railKey)return;
    railKey=stamp;
    QuantAccounts.rail(m,callbacks,runLabel);
  }
  function feedStatus(m){
    const key=m.task?.feed_state;
    if(!key||m.runnerOnline===false||m.task?.error)return null;
    if(m.task?.state==="starting"&&preparation[key]){
      const label=preparation[key];
      return {key,label,detail:label+" · 尚未进入运行状态"};
    }
    if(m.task?.state!=="running")return null;
    const job=m.job,step=job?.sample_seconds,at=m.activity?.view?.last_ts;
    const rate=QuantExecution.frequency(job);
    const close=at&&step?"下次收盘 "+clock(at+step) :"首根采样尚未收盘";
    const detail=[step?QuantExecution.time(step)+" K 线":"",rate+"评估",QuantExecution.matching(job,m.task.remote)].filter(Boolean).join(" · ");
    const state={
      recovering:["恢复中","自动重连和补读中，暂停开仓和加仓，保留风控核对"],
      connecting:["连接中","连接行情 · "+close],
      aligning:["对齐中","对齐行情时间 · "+close],
      idle:["待成交","等待新成交 · "+close],
      streaming:[rate,detail],
    }[key];
    return state?{key,label:state[0],detail:state[1]}:null;
  }
  function config(m){
    const r=m.job?.result,t=m.task,p=m.profile;
    const name=p?.name||m.record?.name||"正在读取策略…";
    const source=m.record?.source||QuantDesk.selected(),mismatch=source!==QuantDesk.selected();
    const stateLabel=m.id?m.job?runLabel(t):"载入中":"待启动";
    txt("qx-run-state",stateLabel);
    const selectStrategy=$("qx-run-name"),currentId=p?.id||m.record?.profile_id||"";
    const choices=new Map(m.profiles.map(row=>[row.id,row.name]));
    if(currentId)choices.set(currentId,name);
    const signature=JSON.stringify([...choices]);
    if(strategyKey!==signature){
      strategyKey=signature;
      selectStrategy.replaceChildren(...Array.from(choices,([id,label])=>new Option(label,id)));
    }
    selectStrategy.value=currentId;selectStrategy.title=name+" · 切换策略";
    selectStrategy.disabled=m.busy||choices.size<2;
    selectStrategy.style.setProperty("--name-width",Math.min(30,Math.max(8,Array.from(name).reduce((n,c)=>n+(c.charCodeAt(0)>255?1:.61),0)+2.6))+"em");
    txt("qx-run-symbol",[QuantDesk.platform(m.record?.exchange||QuantDesk.venue()),m.symbol,m.account?.label,m.account&&environment(m)].filter(Boolean).join(" · "));
    const feed=feedStatus(m);
    const summary=!m.id||m.job?.direct||feed?facts([["杠杆",num(r?.leverage??p?.rules?.leverage??p?.custom_position?.leverage)+"×"],[t?.state==="starting"?"启动阶段":"评估",feed?.label||(r?QuantExecution.frequency(m.job):"启动时选")],["任务权益",num(m.activity?.point?.equity)],["成交",num(m.activity?.view?.fills)]]):facts([["杠杆",num(r?.leverage??p?.rules?.leverage??p?.custom_position?.leverage)+"×"],["收益率",pct(r?.return_pct,true)],
      ["最大回撤",pct(r?.max_drawdown_pct)],["成交",r?.fills??"—"]]);
    if(feed){
      const cell=summary.children[1];
      cell.dataset.feed=feed.key;cell.title=feed.detail;
      cell.lastElementChild.setAttribute("aria-label",feed.label+" · "+feed.detail);
    }
    $("qx-run-summary").replaceChildren(...summary.children);
    const follow=$("qx-run-follow");
    const canFollow=!!r&&!m.job?.direct&&["public","sample"].includes(source);
    follow.options[1].disabled=!canFollow;
    if(!canFollow||m.active||t?.follow)follow.value=t?.follow||!m.id?"follow":"fixed";
    follow.options[1].textContent=m.job?.direct||!m.id?"从启动时刻跟随行情":"回放后跟随行情";
    follow.disabled=t?.follow||m.active||!r||m.busy||!canFollow;
    const review=t?.state==="reconcile";
    const label=review?(userPaused(t)?"查看暂停状态":"查看委托异常"):m.active?t?.remote?"停止交易所任务":"停止模拟任务":m.job?.direct?"继续运行":t?.remote||t&&!m.account||!t&&r&&m.accounts.length?"选择执行账户":!m.id?"启动策略":!r?"读取回测中":follow.value==="follow"?"回放后跟随行情":t?.state==="finished"?"复核模拟账本":"启动模拟回放";
    const main=$("terminal-task-control");
    main.disabled=m.busy||!p||m.runnerOnline===null||state.readOnly||!!m.id&&!r||(m.disabled||m.runnerOnline===false)&&!m.active&&t?.state!=="reconcile";
    main.setAttribute("aria-label",label);main.title=label;
    main.classList.toggle("launch-cta",!t||t.state==="stopped"||t.state==="failed");
    main.textContent=main.classList.contains("launch-cta")?(t?.state==="stopped"?"继续运行":!m.id?"启动策略":m.job?.direct?"重新运行":"使用回测"):"";main.classList.toggle("danger",m.active);
    $("qx-run-confirm").disabled=main.disabled;txt("qx-run-confirm",label);
    $("terminal-review").hidden=!review;
    $("terminal-review").dataset.task=review?t.id+"/"+t.generation:"";
    $("terminal-review-confirm").disabled=main.disabled;
    if(review){
      main.classList.add("launch-cta");main.textContent=label;
      const outstanding=t.unresolved_order||m.activity?.view?.pending;
      const held=m.activity?.view?.long_lots||m.activity?.view?.short_lots||m.activity?.legs?.some(l=>l.position?.lots);
      txt("terminal-pause-note",(outstanding?"有委托回执需要核查。":held?"任务账本仍有仓位。":"")+
        "已停止发送新委托。暂停不会平仓或撤销保护单。核验交易所仓位和委托后才能释放任务占用。");
    }
    $("qx-run-report").disabled=m.busy||!m.reports.length;
    const opts=JSON.stringify([m.id,m.reports]);
    if(opts!==menuKey){
      menuKey=opts;
      const select=$("qx-run-report");
      select.replaceChildren();
      if(!m.id||m.job?.direct)select.add(new Option(m.job?.direct?"直接启动的任务":"直接运行当前策略",""));
      for(const row of m.reports)select.add(new Option((row.matches_current?"":"历史快照 · ")+row.name+(row.strategy_fingerprint?" · #"+row.strategy_fingerprint.slice(0,10):"")+" · "+QuantDesk.platform(row.exchange)+" · "+E.source(row.source)+" · "+shortDate(row.end+"Z")+" · "+row.sample_seconds+"s",row.id));
      select.value=m.job?.direct?"":m.id||"";
    }
    $("qx-run-original").hidden=!m.id||!!m.job?.direct;
    $("qx-run-original").href=report(m.id);
    $("qx-run-backtest").href=study(m);
    $("qx-run-edit").href=p?.id?"#strategies/"+encodeURIComponent(p.id):"#strategies";
    $("qx-run-source").hidden=!mismatch;
    $("qx-run-source").onclick=()=>QuantDesk.onTape(source);
    const current=m.profiles.find(x=>x.id===p?.id);
    const changed=r&&JSON.stringify(p)!==JSON.stringify(current);
    const stamp=JSON.stringify([p?.id,m.job?.id,t?.id,m.account?.id,!!changed,mismatch,state.profiles?.revision]);
    if(settingsKey!==stamp){
      settingsKey=stamp;
      const box=$("qx-run-settings");
      box.replaceChildren(facts([["行情来源",E.source(source)],["策略周期",inputs(p).minutes+" 分钟"],["基础 K 线",r?m.job.sample_seconds+" 秒":"启动时选"],["评估频率",r?QuantExecution.frequency(m.job):"启动时选"],["撮合方式",r?QuantExecution.matching(m.job,m.task?.remote):"启动时选"],
        ["初始资金",num(r?.capital)],["杠杆",num(r?.leverage??p?.rules?.leverage??p?.custom_position?.leverage)+"×"],["手续费",r?.simulation?r.simulation.fee_bps+" bp":"—"],
        ["止损 · 多",p?.rules?.risk?.stop_long],["止损 · 空",p?.rules?.risk?.stop_short],["开仓比例公式",p?.rules?.risk?.size]]));
      if(changed)box.append(note("策略库已更新或该版本来自草稿。此任务沿用已保存的策略快照。"));
      if(!r)box.append(note("选择账户和资金预算即可启动，也可以在上方选择已有回测。"));
      else{
        const info=t?.remote?"仅从启动时刻跟随新行情。停止不会自动平仓或撤销保护单。":t?"停止后保留仓位和账本，继续时不会重复撮合。":"每个账户按自己的平台和参数核对回测依据。";
        box.append(note("策略快照 #"+(m.job.strategy_fingerprint||r.fingerprint||m.id).slice(0,10)+(m.job.revision==null?"":" · 库 v"+m.job.revision)+" · "+(t?environment(m)+" · ":"")+info));
      }
    }
    const warning=(t?.state!=="stopped"&&t?.error)||(t?.unresolved_order?"有委托回执尚未确认，请到监控与迭代核查。":m.disabled?"此工作区已禁用执行。":m.runnerOnline===false?"执行端离线，账本显示最后一次同步。":mismatch?"当前图表与任务行情不同，请在参数中切换行情。":"");
    txt("terminal-feedback",warning||feedback);
    recoveryLog(t);
    const advice=t?.diagnostic;
    txt("terminal-advice",advice?[advice.summary,advice.check].filter(Boolean).join(" · "):"");
    const f=t&&m.activity?.funding;
    const delayed=f?.pending>0&&(f.oldest?.delayed||["identity","conflict"].includes(f.oldest?.waiting));
    const running=t?.state==="running"&&!t.error&&m.runnerOnline!==false&&!m.disabled;
    txt("terminal-financing",delayed?pendingFunding(m.activity,t.remote)+(running?" · 策略仍在运行":""):"");
    $("terminal-financing").title=delayed?"资金费单独核对，核实后写入原任务账本。已停止的任务不会自动恢复。":"";
  }
  function recoveryLog(task){
    const box=$("terminal-recovery");
    const rows=task?.recovery?.filter(r=>r.generation===task.generation)||[];
    const pending=task?.state==="running"&&task.feed_state==="recovering";
    box.hidden=!rows.length;
    const key=task?task.id+"/"+task.generation:"";
    if(box.dataset.task!==key)box.open=false;
    box.dataset.task=key;
    box.dataset.pending=String(pending);
    const latest=rows.at(-1);
    box.querySelector("summary").textContent=pending?
      "正在恢复 · 暂停开仓和加仓 · "+(latest?.cause||"补读中"):
      "行情恢复日志"+(latest?" · "+clock(Math.floor(latest.ms/1000))+" "+latest.cause:"");
    const ms=t=>clock(Math.floor(t/1000))+"."+String(t%1000).padStart(3,"0");
    box.querySelector("ol").replaceChildren(...rows.reverse().map(r=>{
      const parts=[ms(r.ms),r.venue+" "+r.symbol,r.stage,r.cause,"行情时点 "+ms(r.market_ms),
        "延迟 "+r.lag_ms+" ms","耗时 "+r.elapsed_ms+" ms"];
      if(r.attempts)parts.push("重试 "+r.attempts+" 次");
      if(r.retry_ms)parts.push(r.retry_ms+" ms 后重试");
      if(r.repaired_prints)parts.push("补读 "+r.repaired_prints+" 笔成交");
      if(r.replayed_windows)parts.push("追赶 "+r.replayed_windows+" 个窗口");
      if(r.skipped)parts.push("跳过 "+r.skipped+" 笔");
      return el("li",parts.join(" · "));
    }));
  }
  function pendingFunding(activity,remote){
    const f=activity?.funding;
    if(!(f?.pending>0))return "";
    const parts=[(remote?"资金流水核对中":"模拟资金费核对中")+" "+f.pending+" 期"];
    if(f.oldest?.at)parts.push((f.pending>1?"最早 ":"")+clock(f.oldest.at));
    const reason={conflict:"同一期流水已归属其他任务，未重复记账",identity:"账户授权已变更，请核对原账户",unavailable:"数据源暂不可用",history:"历史数据未齐",mark:"结算标记价未齐"};
    if(reason[f.oldest?.waiting])parts.push(reason[f.oldest.waiting]);
    return parts.join(" · ");
  }
  function postedFunding(activity,remote){
    const f=activity?.funding;
    const paid=v=>(v>0?"支出 ":v<0?"收入 ":"")+Math.abs(v).toFixed(8)+" USDT";
    const texts=[];
    const pending=pendingFunding(activity,remote);
    if(pending)texts.push(pending);
    if(Number.isFinite(f?.partial?.amount))texts.push("已核实部分流水 "+clock(f.partial.at)+" "+paid(f.partial.amount));
    const last=f?.last;
    if(Number.isFinite(last?.amount)){
      const label={account_push:"账户推送",account_book:"账户流水",rate_push:"模拟费率推送",rate_history:"模拟历史费率"};
      const rate=Number.isFinite(last.rate)?" "+(last.rate*100).toFixed(6)+"%":"";
      texts.push("最近资金费 "+clock(last.at)+" "+(label[last.source]||"")+rate+" "+paid(last.amount));
    }
    const total=activity?.stats?.funding;
    if((last||f?.partial)&&Number.isFinite(total))texts.push("资金费累计"+paid(total));
    const signals=activity?.requirements?.signal_funding_pending;
    if(signals>0)texts.push("信号模型资金费核对中 "+signals+" 期");
    return texts.length?" · "+texts.join(" · "):"";
  }
  function chart(m){
    if(!window.GateTerminalChart)return;
    if(!isRunView()||document.hidden){window.GateTerminalChart.update({active:false});return;}
    const p=m.profile,symbol=m.chartSymbol||m.symbol,r=m.job?.result,scope=m.task?.id||m.id||p?.id;
    const exchange=m.record?.exchange||QuantDesk.venue();
    rt.exchange=exchange;
    const fillMarket=m.task?(m.account?.environment||(m.task.remote?"remote":"paper")):"report";
    let fills=[];
    if(r&&m.job.source===QuantDesk.selected()){
      const rows=m.activity?steps(m).flatMap(s=>s.fills).map(f=>({...f,ts:f.at,qty:f.units})):m.task?[]:r.order_fills||[];
      fills=rows.map((f,i)=>({symbol:m.symbol,source:fillMarket,execution_id:String(i),order_id:String(f.order_id),ts:f.ts,
        price:f.price,qty:f.qty/(r.instrument?.contract_size||1),kind:["open","add"].includes(f.action)?"entry":"exit",
        action:f.action,side:f.side,reason:f.reason}));
    }
    const end=m.job?.end;
    const until=end?Date.parse(end+(end.includes("T")?"Z":"T00:00Z"))/1000:null;
    const historical=!m.job?.direct&&m.job?.source===QuantDesk.selected()&&symbol===m.symbol&&!(m.task?.follow&&m.active);
    const frozen=historical&&!m.task?.follow?{id:m.job.id,seconds:m.job.sample_seconds,archive:r.archive,
      start:Date.parse(m.job.start+(m.job.start.includes("T")?"Z":"T00:00Z"))/1000,end:until}:null;
    const reportEnd=historical?(m.task?.follow&&m.activity?.view?.last_ts||until||null):null;
    const extra=m.job?.aggregate_exchanges??r?.aggregate_exchanges;
    const sources=m.job?.data_sources??r?.data_sources;
    const profile=p&&(sources||Array.isArray(extra))?{...p,data_sources:sources||undefined,aggregate_exchanges:sources?undefined:extra}:p;
    window.GateTerminalChart.update({active:true,exchange,symbol,reportEnd,frozen,symbols:[...state.symbols],running:m.active,profile,
      taskScope:scope,replayScope:scope,indicator_library:inputs(p).indicator_library||p?.indicator_library||[],
      chartSources:m.chartProfiles.map(q=>({id:q.id,name:q.name,profile:q,library:inputs(q).indicator_library||q.indicator_library||[]})),
      workspaceId:state.user?.id,profileId:p?.id,fills,fillMarket,
      readRecorded:(id,start,end,controller)=>api("/api/job/signals?"+new URLSearchParams({id,start,end}),undefined,controller),
      readDirections:chartDirectionReader(exchange,symbol),
      onSymbolChange:callbacks.selectChart});
  }
  const replays=new Set();
  function replayButton(m){
    const button=el("button","按此版本回放近 24 小时","text-link");
    button.type="button";button.classList.add("qx-replay-day");
    button.title="沿用当前回测的策略快照、资金、杠杆、平台和采样。只生成报告。";
    button.disabled=replays.has(m.id);
    button.onclick=async()=>{
      const {id,job}=m;
      if(replays.has(id))return;
      replays.add(id);
      feedback="正在用当前版本回放最近 24 小时…";
      txt("terminal-feedback",feedback);
      button.disabled=true;
      try{
        const result=await QuantBasis.recent(job);
        if(QuantRun.view().id===id&&isRunView())location.assign(report(result.id));
      }catch(error){
        if(QuantRun.view().id===id)txt("terminal-feedback",feedback=error.message);
      }finally{
        replays.delete(id);
        if(QuantRun.view().id===id)for(const el of all(".qx-replay-day"))el.disabled=false;
      }
    };
    return button;
  }
  function tools(m){
    const links=el("div",undefined,"qx-actions qx-tools");
    links.append(link("运行回测 ↗",study(m)));
    if(m.id&&!m.job?.direct)links.append(link("查看回测与回撤 ↗",report(m.id)));
    if(!m.job?.direct&&m.job?.profile&&!state.readOnly&&m.job.source===QuantDesk.selected())links.append(replayButton(m));
    if(m.profile)links.append(link("策略工作台 ↗","#strategies/"+encodeURIComponent(m.profile.id)));
    return links;
  }
  function stage(key,title,detail,...content){
    const panel=$("run-stage-"+key),header=panel.querySelector(".flow-stage-head"),tab=$("run-node-"+key);
    header.dataset.step=String(stageOrder.indexOf(key)+1).padStart(2,"0");
    header.querySelector("strong").textContent=title;
    header.querySelector("small").textContent=detail;
    tab.querySelector(".stage-status").textContent=title;
    tab.querySelector(".stage-value").textContent=detail;
    panel.querySelector(".qx-stage")?.remove();
    const body=el("div",undefined,"qx-stage");
    body.append(...content);header.after(body);
  }
  function positions(m){
    const box=el("div",undefined,"qx-legs");
    const positions=m.activity?.legs||[];
    for(const [i,leg] of positions.entries()){
      const p=leg.position;
      if(!p||!p.lots)continue;
      box.append(facts([[i?"空头手数":"多头手数",p.lots],["开仓均价",num(p.avg)],["止损",num(p.stop)],["目标",num(p.target)],
        ["加仓",p.adds+" 次"],["开仓时间",clock(p.opened_at)]]));
    }
    return box;
  }
  function conditionState(m){
    const v=m.activity?.requirements,t=m.task;
    if(!t)return m.id?"历史区间":"待启动";
    if(!m.active)return runLabel(t);
    if(t.error)return t.error;
    if(t.state==="starting")return runLabel(t);
    if(!v)return "等待首次采样";
    if(v.source==="projection"){
      if(v.matching?.pending)return "等待"+E.action(v.matching.pending)+"回执";
      const sides=v.allocations||[v.allocation].filter(Boolean);
      if(sides.some(p=>p.wait_until))return "延后退出中";
      if(sides.filter(p=>p.lots).length===2)return "双向持仓";
      if(sides.some(p=>p.lots))return "持仓监控";
      if(v.references?.length||v.reference)return "跟踪参照仓位";
      return "等待入场信号";
    }
    if(v.liquidating||v.paused)return "风控暂停开仓";
    if(v.long.pending||v.short.pending)return "等待委托回执";
    if(v.flagged)return "异常影线过滤";
    if(!v.warmed)return "指标预热中";
    if(!v.valid)return v.timing==="close"?"等待主周期收盘":"等待有效行情";
    if(!v.ready)return "等待关联行情";
    if(v.long.lots||v.short.lots)return "持仓监控";
    if(v.long.direction&&v.short.direction)return "多空同时满足，跳过";
    for(const side of ["long","short"]){
      const q=v[side];
      if(!q.direction)continue;
      if(!q.market)return dir(side)+"等待市场过滤通过";
      if(q.cooldown>v.ts)return dir(side)+"冷却中";
      return dir(side)+"等待策略确认";
    }
    return "等待开仓条件";
  }
  const definitions=m=>m.job?.result?.indicators||inputs(m.profile).indicator_library||m.profile?.indicator_library||[];
  function requirements(m,g,market){
    const v=m.activity?.requirements;
    const list=el("div",null,"qx-requirements");
    const head=el("div",null,"qx-requirement-time");
    head.append(el("span",m.task?(market?"当前过滤":"当前条件"):"入场规则"),el("time",v?clock(v.ts)+" · "+num(v.price):""));
    list.append(head);
    if(v?.source==="projection"){
      const refs=v.references||[v.reference].filter(Boolean),x=v.recent;
      const side=n=>n===1?"做多":n===-1?"做空":"—";
      if(!market)list.append(QuantFlow.projection(v));
      if(market||refs.length)list.append(facts(market?[["采样收盘",num(v.price)],["标记价",num(v.mark)],["最近候选",clock(x?.at)],
        ["候选方向",side(x?.side)],["方向样本",num(v.progress?.direction?.samples)],["恢复样本",num(v.progress?.recovery?.samples)]]:
        refs.flatMap(r=>[[side(r.side)+"参照",clock(r.at)],[side(r.side)+"保护价",num(r.stop)]])));
      return list;
    }
    const sides=["long","short"];
    const same=market&&(!v||v.long.market===v.short.market&&JSON.stringify(v.long.market_checks)===JSON.stringify(v.short.market_checks));
    const lanes=el("div",null,"flow-lanes");
    for(const side of same?["long"]:sides){
      const name=market?(same?"市场过滤":dir(side)+"过滤"):dir(side)+"条件";
      const group=g?.[market?"market":side],row=v?.[side];
      const values=market?row?.market_checks:row?.conditions,pass=market?row?.market:row?.direction;
      const measured=v?.valid&&v.warmed;
      lanes.append(QuantFlow.conditions(group,measured?values:null,measured?pass:null,name,
        same?null:side,market?"无额外市场过滤":"按策略内置信号判断",definitions(m)));
    }
    list.append(lanes);
    return list;
  }
  function executionPositions(m,order){
    const a=m.activity,req=a?.requirements,b=req?.shared_budget,r=m.job.result;
    const list=req?.allocations||[req?.allocation].filter(Boolean);
    const panel=el("div",null,"qx-position-budget");
    const cap=b?.cap??r.max_notional_usdt,used=b?.notional;
    const dual=r.position_mode==="dual";
    const head=el("div",null,"qx-requirement-time");
    head.append(el("strong",dual?"双向共享预算":"单向持仓"),el("span",num(used)+" / "+num(cap)+" USDT"));
    panel.append(head);
    if(Number.isFinite(used)&&cap>0){
      const meter=el("meter");meter.min=0;meter.max=cap;meter.value=Math.min(used,cap);
      meter.setAttribute("aria-label","持仓与待成交委托占用名义金额");
      panel.append(meter);
    }
    panel.append(facts([["剩余名义额度",num(used==null?null:Math.max(0,cap-used))],
      ["已占风险预算",num(b?.reserved_risk)],["待成交",num(a?.view?.pending)],
      [m.task?.remote?"已确认成交":"模拟首价补位",num(m.task?.remote?a?.view?.fills:req?.matching?.fallbacks)]]));
    const cards=el("div",null,"qx-position-cards");
    const sides=dual?["long","short"]:[list[0]?.side||null];
    for(const side of sides){
      const pos=list.find(x=>x.side===side)||(!dual?list[0]:null);
      const leg=a?.legs?.[side==="short"?1:0];
      const card=el("section",null,"qx-position-card");
      card.dataset.side=side||"flat";
      const row=el("div",null,"qx-requirement-time");
      row.append(el("strong",side==="long"?"多头":side==="short"?"空头":"持仓"),
        el("span",leg?.order?"待"+E.action(leg.order.action):pos?.wait_until?"延后退出":pos?.lots?"持有 "+pos.lots+" 手":"无持仓"));
      card.append(row);
      if(pos)card.append(facts([["开仓均价",num(leg?.position?.avg)],["计划手数",num(pos.planned??order?.plan_lots)],
        ["下次回踩价",num(pos.pullback)],["已减手数",num(pos.released??0)],
        ["保护止损",num(pos.stop)],["净收益目标价",num(pos.target)],
        ...(pos.wait_until?[["延后截止",clock(pos.wait_until)]]:[])]));
      cards.append(card);
    }
    panel.append(cards);return panel;
  }
  function flow(m){
    const r=m.job?.result,p=m.profile,t=m.task,a=m.activity;
    const signals=getSignals(m);
    const s=signals.find(x=>key(x)===m.candidate)||signals[0],e=s?.evidence;
    const g=r?.rules||inputs(p).groups;
    const status=runLabel(t),point=a?.point,feed=feedStatus(m);
    const sample=r?QuantExecution.time(m.job.sample_seconds):"启动时选";
    const time=point?.ts||(!m.task?r?.end_ts:null);
    const current=QuantFlow.checkpoint(m);
    rt.currentStep=current;
    syncRunStages();
    const source=E.source(m.record?.source||QuantDesk.selected());
    const title=p?.name||"请选择策略";
    const route=QuantFlow.routing(p);
    const body=m.job?.direct?facts([["交易合约",m.symbol],["基础 K 线",m.job.sample_seconds+" 秒"],
      ["行情来源",m.job.source==="sample"?"示例行情":QuantDesk.platform(a?.requirements?.signal_exchange||r.signal_exchange||m.job.exchange)],
      ["执行平台",QuantDesk.platform(m.job.exchange)],["评估频率",QuantExecution.frequency(m.job)],
      ["撮合方式",QuantExecution.matching(m.job,m.task?.remote)],
      ["最新评估",clock(a?.requirements?.ts||time)],["最新价",num(a?.requirements?.price??point?.close)],["收盘样本",num(a?.view?.samples)]])
      :facts([["交易合约",m.symbol],["K 线周期",inputs(p).minutes?inputs(p).minutes+" 分钟":"—"],["采样",sample],
      ["数据行",num(r?.samples)],["起始 · 北京",clock(r?.start_ts)],["截止 · 北京",clock(r?.end_ts)],
      ["最新收盘",num(point?.close)],["数据版本",r?.data_version?.slice(0,18)]]);
    stage("data",source,sample,body,...(r?.notes||[]).map(note),tools(m));
    if(!r){
      for(const [name,which] of [["regime","market"],["signal","long"]]){
        const listing=el("div",null,"flow-lanes");
        for(const k of name==="signal"?["long","short"]:[which]){
          const market=k==="market";
          listing.append(QuantFlow.conditions(g?.[k],null,null,market?"市场过滤":dir(k)+"条件",
            market?null:k,market?"无额外市场过滤":"按策略内置信号判断",definitions(m)));
        }
        stage(name,title,"策略预览",...(route&&name==="signal"?[route]:[]),listing,tools(m));
      }
      stage("execution","待启动","尚未运行",facts([["策略杠杆",p?.rules?.leverage],["仓位公式",p?.rules?.risk?.size],
        ["多头止损",p?.rules?.risk?.stop_long],["空头止损",p?.rules?.risk?.stop_short]]),tools(m));
      stage("monitor","待启动","暂无账本",note("启动后可在此查看任务权益、持仓和成交。"),tools(m));
      return;
    }
    const menu=el("select",null,"qx-candidates");
    menu.setAttribute("aria-label","选择运行信号");
    for(const row of signals)menu.add(new Option(decisionTime(row)+" · "+dir(row.side)+" · "+E.label(row),key(row)));
    if(s)menu.value=key(s);
    menu.onchange=()=>callbacks.selectCandidate(menu.value);
    const waiting=conditionState(m),stamp=a?.requirements?clock(a.requirements.ts):title;
    const precise=!!r.realtime;
    if(precise)stage("regime","实时信号",stamp,requirements(m,g,true),tools(m));
    else stage("regime",e?E.passes(e.market):"市场过滤",s?decisionTime(s):stamp,
      e?QuantFlow.conditions(g?.market,e.market_checks,e.market,"市场过滤",null,"无额外市场过滤",definitions(m)):requirements(m,g,true),e?E.indicators(s,{...p,computed:r.indicators}):tools(m));
    const measured=t&&a?.requirements;
    const signalBody=route?[route]:[];
    if(measured||!s)signalBody.push(requirements(m,g,false));
    if(s)signalBody.push(el("h4","信号记录","flow-record"),menu,QuantFlow.decision(s),E.details(s,{...p,computed:r.indicators},g));
    else signalBody.push(tools(m));
    stage("signal",measured||!s?waiting:dir(s.side),measured||!s?stamp:E.label(s),...signalBody);
    const ord=e?.order;
    if(precise)stage("execution",waiting,QuantExecution.matching(m.job,t?.remote),
      executionPositions(m,ord),tools(m));
    else stage("execution",ord?"已生成委托":s?"未委托":m.activity?.view?.pending?"回执核对中":"暂无新委托",ord?"#"+ord.id:s?E.label(s):waiting,
      facts([["信号时间",clock(s?.ts)],["下单手数",num(ord?.lots)],["合约乘数",num(r.instrument?.contract_size)],["每手张数",num(r.instrument?.lot_size)],
        ["滑点",r.simulation?r.simulation.slippage_bps+" bp":"—"],["杠杆",r.leverage+"×"],["仓位公式",p?.rules?.risk?.size],
        ["止损距离",pct(ord?.stop_pct)],["止盈距离",pct(ord?.take_pct)],["委托原因",ord?E.reason(ord.reason):s?E.label(s):"—"]]),
      positions(m),tools(m));
    stage("monitor",t?status:"回测结果",clock(time),
      facts([["初始资金",num(r.capital)],...(m.job.direct?[]:[["回测期末",num(r.ending)],["回测收益",pct(r.return_pct,true)],["最大回撤",pct(r.max_drawdown_pct)],
        ["平仓胜率",pct(r.win_rate_pct)],["回测成交",r.fills+" 次"]]),...(feed?[["行情评估",feed.detail]]:[]),["任务现金",num(point?.cash)],["任务权益",num(point?.equity)],
        ["任务回撤",pct(point?.drawdown_pct)],...(a?.funding?.last?[["累计资金费支出（负数为收入）",num(a.stats.funding,8)]]:[]),["任务成交",num(a?.view?.fills)],["待成交",num(a?.view?.pending)],["最后同步",clock(t?.touched)]]),
      positions(m),t?.error?note(t.error):note(t?.remote?environment(m)+" · 任务账本按已确认回执计算。账户快照见交易总览。":t?.state==="finished"?"模拟现金、成交次数和多空手数与原始回测一致。":t?"本地模拟任务不向交易所发单。":"请选择执行账户并核对回测。"));
  }
  function ledger(m){
    m=QuantLedgerHistory.model(m);
    const r=m.job?.result,rows=steps(m),real=!!m.activity;
    const fills=m.activity?rows.flatMap(s=>s.fills).map(f=>({...f,ts:f.at,qty:f.units,pnl:f.trade_net??f.realized,closed:f.trade_net!=null})):m.task?[]:r?.order_fills||[];
    const filter=f=>(!m.side||f.side===m.side)&&(!m.filterSymbol||m.filterSymbol===m.symbol);
    const executed=fills.filter(filter).sort((a,b)=>b.ts-a.ts||b.order_id-a.order_id);
    const closed=executed.filter(f=>real?f.closed:f.action==="close");
    const orders=rows.flatMap(s=>s.orders).filter(filter);
    const type=rt.tab;
    let list=type==="orders"?orders:type==="closed_trades"?closed:executed;
    const now=m.task?environment(m)+" · "+(m.account?.label||"已移除账户"):"回测记录";
    const pnl="平仓净额 / 减仓毛额";
    const reportWins=closed.filter(f=>f.pnl>0).length;
    const wins=real&&!m.side&&!m.filterSymbol?m.activity.stats.wins:reportWins;
    const count=real&&!m.side&&!m.filterSymbol?m.activity.stats.completed:closed.length;
    txt("activity-win-rate","胜率 "+(count?pct(100*wins/count):"—"));
    txt("activity-note",now+" · "+m.symbol+" · 北京时间 · "+list.length+" 条"+(m.next?" · 可继续载入":"")+(type==="orders"&&!m.task?" · 模拟启动后记录委托，原始回测委托可在报告中下载。":"")+postedFunding(m.activity,m.task?.remote));
    const headers=type==="orders"?["委托时间","委托编号","方向","操作","手数","止损距离","原因"]:
      ["成交时间","编号","方向","操作","成交价","数量","手续费",pnl,"现金余额","原因"];
    const content=type==="orders"?list.map(o=>[clock(o.signal_at),o.id,dir(o.side),E.action(o.action),o.lots,pct(o.stop_pct),E.reason(o.reason)]):
      list.map(f=>[clock(f.ts),f.order_id,dir(f.side),E.action(f.action),num(f.price),num(f.qty),num(f.fee),
        ["close","reduce"].includes(f.action)?num(f.pnl):"—",num(f.cash),E.reason(f.reason)]);
    const box=$("activity-table");
    box.replaceChildren(list.length?E.table(headers,content):note("无符合筛选条件的记录。"));
    $("activity-more").hidden=!m.next;txt("activity-more","载入更早的记录");
    $("activity-summary").replaceChildren(...facts([["已平笔数",count],["盈利笔数",wins],["胜率",count?pct(wins*100/count):"—"],
      ["当前列表手续费",num(executed.reduce((s,f)=>s+f.fee,0))]]).children);
  }
  function binding(m){
    const name=m.record?.name||m.profile?.name||"尚未选定策略",desc=m.task?runLabel(m.task)+" · "+clock(m.task.touched):"选择策略后可分配一个或多个运行账户。";
    txt("library-private-env",m.task?environment(m):m.id?"回测预览":"策略预览");txt("library-private-name",name);
    txt("library-private-detail",desc);txt("library-receipt",m.task?runLabel(m.task):"未启动");
    txt("library-receipt-detail",m.task?m.symbol+" · "+clock(m.task.touched):"暂无运行回执");
  }
  function overview(m){
    if(!state.user)return;
    const r=m.job?.result,a=m.activity,p=a?.point,s=latest(m),view=a?.view;
    txt("paper-title",m.task?environment(m)+" · "+(m.account?.label||m.symbol):"账户账本");
    txt("overview-account-tag",m.task?(m.account?.environment||(m.task.remote?"API":"paper")).toUpperCase():"未启动");
    $("account-open").hidden=state.readOnly;
    QuantSummary.render(m,callbacks,runLabel);
    txt("paper-equity",num(p?.equity));txt("paper-count",num(p?.cash));txt("paper-dd",pct(p?.drawdown_pct));
    txt("paper-health",m.task?runLabel(m.task):"未启动");
    txt("paper-position",view?view.long_lots||view.short_lots?"多 "+view.long_lots+" · 空 "+view.short_lots+" 手":"空仓":"—");
    $("paper-legs").replaceChildren(positions(m));
    txt("overview-account-note",view?environment(m)+" · "+(m.account?.label||"已移除账户")+" · "+m.symbol+" · "+clock(view.last_ts):"在交易运行页选择策略，启动后可在此查看对应账户的权益和持仓。");
    txt("signal-title",m.symbol.replace("_USDT","")+" · "+(m.task?environment(m):"回测策略"));
    txt("active-name",m.profile?.name||"未选策略");txt("signal-side",s?dir(s.side):conditionState(m));
    const v=m.activity?.requirements;
    const detail=v&&v.valid&&v.warmed?["long","short"].map(k=>dir(k)+" "+(v[k].direction?E.passes(v[k].market):E.passes(v[k].direction))).join(" · "):"";
    txt("signal-why",s?decisionTime(s)+" · "+E.label(s):m.task?[m.record?.name,detail,v&&clock(v.ts)].filter(Boolean).join(" · ")||runLabel(m.task):r?"本期未触发入场条件":"选择策略可查看开仓条件");
    const n=Number($("market-direction-horizon").value);
    const bars=(state.overview?.market?.candles||[]).slice(-n);
    const body=$("market-direction-body");
    if(!bars.length)return;
    const open=bars[0].open,price=bars.at(-1).close,ret=100*(price/open-1);
    body.replaceChildren(facts([["起始价",num(open)],["最新收盘",num(price)],["区间涨跌",pct(ret,true),ret>=0?"positive":"negative"],
      ["最高",num(Math.max(...bars.map(b=>b.high)))],["最低",num(Math.min(...bars.map(b=>b.low)))],["五分钟线",bars.length+" 根"]]));
  }
  function render(m){
    rail(m);config(m);
    const stamp=JSON.stringify([m.id,m.task?.id,m.job?.id,m.profile?.id,state.profiles?.revision,m.task?.state,m.task?.feed_state,m.task?.error,m.task?.recovery?.at(-1)?.ms,m.runnerOnline,m.task?.touched,m.activity?.view?.last_ts,m.activity?.requirements?.at_ms,m.activity?.view?.fills,m.activity?.funding,m.activity?.requirements?.signal_funding_pending,m.more.length,m.candidate]);
    if(renderKey!==stamp){
      renderKey=stamp;flow(m);ledger(m);
    }
  }
  return {init,reset,message:x=>{feedback=x;},chart,render,flow,ledger,overview,binding};
})();
