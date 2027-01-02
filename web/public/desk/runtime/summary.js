"use strict";

const QuantVisual=(()=>{
  const paths={
    wallet:"M19 8V5H6a3 3 0 0 0 0 6h15v9H5a2 2 0 0 1-2-2V8 M21 14h-4v3h4",
    pulse:"M2 12h5l3-8 4 16 3-8h5",
    pause:"M9 8v8m6-8v8M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0Z",
    alert:"M4 20h16a1.5 1.5 0 0 0 1.3-2.2L13.4 4a1.6 1.6 0 0 0-2.8 0L2.7 17.8A1.5 1.5 0 0 0 4 20ZM12 10v4m0 3v.2",
    refresh:"M20 9a8.5 8.5 0 0 0-15-3L3 9m0-5v5h5M4 15a8.5 8.5 0 0 0 15 3l2-3m0 5v-5h-5",
    manage:"M3 7h5m5 0h8M3 17h9m5 0h4M13 7a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0ZM17 17a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0Z",
    plus:"M12 5v14m-7-7h14",play:"M6 4v16l13-8Z",chevron:"m9 6 6 6-6 6",
    verified:"M12 2 4 5v6c0 5 3 8 8 11 5-3 8-6 8-11V5ZM8.5 12l2.5 2.5 5-5",
    layers:"m2 7 10-5 10 5-10 5ZM2 12l10 5 10-5M2 17l10 5 10-5",
    gate:"M21 11h-9v4h4.5A6 6 0 1 1 17 9h4.3a10 10 0 1 0-.3 6ZM17 3h4v4h-4Z",
    binance:"m12 1 7 7-2.6 2.6L12 6.2l-4.4 4.4L5 8ZM1 12l2.6-2.6L6.2 12l-2.6 2.6ZM12 9l3 3-3 3-3-3ZM17.8 12l2.6-2.6L23 12l-2.6 2.6ZM12 23l-7-7 2.6-2.6 4.4 4.4 4.4-4.4L19 16Z",
    okx:"M2 2h6v6H2ZM16 2h6v6h-6ZM9 9h6v6H9ZM2 16h6v6H2ZM16 16h6v6h-6Z",
    bitget:"M1 7h14l-4-4h5l7 7H9l-4 4H1l4-4H1Zm22 10H9l4 4H8l-7-7h14l4-4h4l-4 4h4Z"
  };
  function icon(name){
    const ns="http://www.w3.org/2000/svg",svg=document.createElementNS(ns,"svg"),path=document.createElementNS(ns,"path");
    svg.setAttribute("viewBox","0 0 24 24");
    svg.setAttribute("aria-hidden","true");
    svg.setAttribute("class","qx-icon");
    path.setAttribute("d",paths[name]||paths.wallet);
    svg.append(path);
    return svg;
  }
  function venue(a){
    const mark=el("span",null,"venue-mark");
    mark.dataset.venue=a.exchange;
    mark.append(icon(a.exchange));
    return mark;
  }
  return {icon,venue};
})();

const QuantSummary=(()=>{
  const {name,taskRecord,button,modes,balance,current,select}=QuantAccounts;
  const {fresh,checking,error,refresh}=QuantVerification;
  const {icon,venue}=QuantVisual;
  const platform=QuantDesk.platform;
  const running=t=>t.state==="running";
  const alert=t=>["reconcile","failed"].includes(displayState(t));
  const priority=t=>alert(t)?0:running(t)||t.state==="starting"?1:userPaused(t)?2:3;
  const menu=$("account-menu"),header=$("account-heading-button"),box=$("gate-summary");
  const sync=$("gate-refresh"),manage=$("gate-manage");
  let group="all",stamp="",filter="";
  manage.prepend(icon("manage"));manage.title="管理账户";
  function action(label,kind,click,small=false){
    const node=button("",click,"wallet-action wallet-"+kind);
    node.title=label;node.setAttribute("aria-label",label);
    node.append(icon(kind));
    if(!small)node.append(el("span",label));
    return node;
  }
  function metric(label,n,glyph,tone){
    const cell=el("div",null,"wallet-count");
    cell.dataset.tone=tone||"";
    const mark=el("span");mark.append(icon(glyph));
    cell.append(mark,el("span",label),el("strong",String(n)));
    return cell;
  }
  function figures(values,cls=""){
    const line=el("dl",null,"wallet-figures "+cls);
    for(const [label,value,sign] of values){
      const cell=el("div"),number=el("dd",value);
      if(sign!==undefined)signStyle(number,sign);
      cell.append(el("dt",label),number);line.append(cell);
    }
    return line;
  }
  function funds(s,cls=""){
    const signed=s?.unrealized;
    return figures([["权益 · USDT",balance(s?.equity)],["可用 · USDT",balance(s?.available)],
      ["未实现盈亏",(signed>0?"+":"")+balance(signed),signed]],cls);
  }
  function position(view){
    const line=el("span",null,"wallet-side");
    if(!view)return el("span","等待账本","wallet-side");
    if(!view.long_lots&&!view.short_lots)return el("span","空仓","wallet-side");
    if(view.long_lots)line.append(el("span","多 "+view.long_lots+" 手","positive"));
    if(view.short_lots)line.append(el("span","空 "+view.short_lots+" 手","negative"));
    return line;
  }
  function strategy(a,t,m,v,cb,runLabel){
    const row=button("",()=>{select(a.id);cb.choose(t.job_id,t.id);location.hash="run";},"status-task");
    const title=taskRecord(m,t)?.name||"策略快照 "+t.job_id.slice(-6);
    row.dataset.state=displayState(t);row.dataset.task=t.id;
    const left=el("span",null,"wallet-strategy"),right=el("span",null,"wallet-task-info");
    left.append(el("strong",title),el("small",t.symbol+(t.remote?" · 策略账本":"")));
    right.append(el("span",runLabel(t),"task-status"),t.state==="reconcile"&&!userPaused(t)?el("span","需核查委托","wallet-side"):t.state==="starting"?el("span","启动中","wallet-side"):t.state==="failed"&&!v?el("span","查看原因","wallet-side"):position(v));
    row.append(left,right,icon("chevron"));row.title=t.error||title+" · 查看执行流水";
    const remove=QuantAccounts.removeButton(t,m,cb,"wallet-task-remove");
    if(!remove)return row;
    const item=el("div",null,"wallet-task-row");
    item.append(row,remove);return item;
  }
  function apiDetails(a,body){
    if(state.readOnly)return;
    const s=a.snapshot,valid=fresh(a),busy=checking(a);
    const mode=s?.mode==="dual"?"双向持仓":s?.mode==="single"?"单向持仓":s?"仅查看":"";
    const status=busy?"核验中":valid?"已核验":error(a)?"核验失败":s?"上次快照":"待核验";
    const line=el("div",null,"wallet-check");
    const tag=el("span",status,valid&&!busy?"positive":busy?"":"wallet-expired");
    tag.prepend(icon(busy?"refresh":valid?"verified":"alert"));
    line.append(tag);
    if(s&&!busy){
      const time=el("time",valid?timeFmt(s.checked_at):shortDate(s.checked_at));
      time.title=checkedTime(s.checked_at);
      line.append(time,el("span",mode+" · "+(s.positions.length?s.positions.length+" 项持仓":"空仓")));
    }
    body.append(line);
    if(s){
      body.append(funds(s,valid?"":"is-stale"));
      if(s.positions.length){
        const positions=el("div",null,"wallet-holdings");
        for(const p of s.positions){
          const pill=el("span",p.symbol+" ");
          pill.append(el("b",(p.size>0?"多 ":"空 ")+balance(Math.abs(p.size)),p.size>0?"positive":"negative"));
          positions.append(pill);
        }
        body.append(positions);
      }
    }
    if(!valid&&!busy&&error(a))body.append(el("p",error(a),"wallet-error"));
  }
  function card(a,m,cb,choose,runLabel,views){
    const paper=a.environment==="paper",tasks=m.tasks.filter(t=>t.account_id===a.id).sort((a,b)=>priority(a)-priority(b));
    const panel=el("section",null,"account-status"),body=el("div",null,"wallet-account");
    panel.dataset.account=a.id;panel.dataset.environment=a.environment;
    const head=el("div",null,"status-head"),label=button("",()=>choose(a),"status-title");
    const title=el("span",null,"wallet-name"),sub=el("span",platform(a.exchange),"wallet-exchange");
    sub.append(el("small",modes[a.environment]));
    title.append(el("strong",a.label),sub);
    label.title=name(a);label.append(venue(a),title);head.append(label);
    if(!state.readOnly){
      if(!paper){
        const reload=action("刷新核验","refresh",()=>refresh([a]),true);
        reload.disabled=!QuantVerification.available(a)||checking(a);
        reload.classList.toggle("is-busy",checking(a));head.append(reload);
      }
      head.append(action("启动策略","play",()=>QuantLaunch.open(a.id)));
    }
    body.append(head);
    if(paper){
      const open=tasks.filter(t=>t.state!=="finished");
      const known=open.map(t=>views.get(t.id)).filter(Boolean);
      const complete=known.length===open.length;
      body.append(figures([["运行中",open.filter(running).length],["持仓任务",complete?known.filter(v=>v.long_lots||v.short_lots).length:"—"],
        ["任务成交",complete?balance(known.reduce((n,v)=>n+v.fills,0))+" 笔":"—"]]));
    }else apiDetails(a,body);
    const list=el("div",null,"wallet-task-list");
    if(!tasks.length){
      const empty=el("span","暂无策略","wallet-empty");empty.prepend(icon("layers"));list.append(empty);
    }
    const history=el("details"),summary=el("summary");
    history.append(summary);
    let finished=0;
    for(const t of tasks){
      const item=strategy(a,t,m,views.get(t.id),cb,runLabel);
      if(t.state==="finished"){finished++;history.append(item);}else list.append(item);
    }
    if(finished){summary.textContent="已结束 · "+finished;list.append(history);}
    panel.append(body,list);
    return panel;
  }
  function render(m,cb,runLabel){
    const selected=m.accounts.find(a=>a.id===(current()||m.task?.account_id));
    const close=()=>{menu.hidden=true;header.setAttribute("aria-expanded","false");};
    function choose(a){
      group="";close();select(a.id);
      const task=m.tasks.find(t=>t.account_id===a.id);
      if(task)cb.choose(task.job_id,task.id);
      else QuantRun.render();
    }
    const totals=mode=>{group=mode;close();QuantRun.render();};
    header.disabled=false;
    if(!selected&&!group||group&&group!=="all"&&!m.accounts.some(a=>a.environment===group))group="all";
    const rows=group?m.accounts.filter(a=>group==="all"||a.environment===group):[selected];
    const api=rows.filter(a=>a.environment!=="paper"),busy=api.some(checking);
    const key=group||selected?.id;
    const views=new Map(m.views.filter(row=>row.account?.startsWith("desk-")).map(row=>[row.account.slice(5),row]));
    if(m.activity?.view&&m.task)views.set(m.task.id,m.activity.view);
    const next=JSON.stringify([key,m.disabled,m.busy,state.readOnly,m.accounts,api.map(a=>[fresh(a),checking(a),error(a)]),
      m.tasks.map(t=>[t.id,t.generation,t.state,t.feed_state,t.error,taskRecord(m,t)?.name,views.get(t.id)])]);
    if(stamp===next)return;
    stamp=next;
    menu.replaceChildren(button("全部账户 · 汇总",()=>totals("all")));
    for(const mode of ["paper","demo","live"]){
      const all=m.accounts.filter(a=>a.environment===mode);
      if(!all.length)continue;
      menu.append(button(modes[mode]+" · 账户汇总",()=>totals(mode)));
      for(const a of all)menu.append(button(name(a),()=>choose(a)));
    }
    if(!state.readOnly)menu.append(button("＋ 添加账户",()=>{close();QuantAccounts.open("");}));
    txt("account-heading-name",group?"账户汇总":platform(selected.exchange)+" · "+selected.label);
    txt("gate-environment",group==="all"?"全部":group?modes[group]:modes[selected.environment]);
    manage.hidden=state.readOnly;
    sync.hidden=state.readOnly||!api.length;
    sync.disabled=m.disabled||busy||!window.isSecureContext;
    sync.classList.toggle("is-busy",busy);
    sync.replaceChildren(icon("refresh"),el("span",busy?"核验中":"刷新核验"));
    sync.onclick=()=>refresh(api);
    if(!rows.length){
      const empty=el("div",null,"wallet-start");
      empty.append(icon("wallet"),el("span","暂无交易账户"));
      if(!state.readOnly)empty.append(action("添加账户","plus",()=>QuantAccounts.open("")));
      box.replaceChildren(empty);return;
    }
    const assigned=m.tasks.filter(t=>rows.some(a=>a.id===t.account_id));
    const counts=el("div",null,"wallet-counts"),content=document.createDocumentFragment();
    const issues=assigned.filter(alert).length;
    counts.append(metric("交易账户",rows.length,"wallet"),metric("运行中",assigned.filter(running).length,"pulse","active"),
      metric("已暂停",assigned.filter(userPaused).length,"pause","paused"),metric("需处理",issues,"alert",issues?"alert":""));
    content.append(counts);
    const ready=api.filter(a=>fresh(a)&&!checking(a));
    if(api.length>1&&new Set(api.map(a=>a.environment)).size===1&&!state.readOnly){
      const totals=el("div",null,"wallet-total-line");
      const sum=k=>ready.length&&ready.every(a=>Number.isFinite(a.snapshot[k]))?ready.reduce((n,a)=>n+a.snapshot[k],0):null;
      totals.append(el("span",modes[api[0].environment]+" · 已核验 "+ready.length+" / "+api.length),
        funds({equity:sum("equity"),available:sum("available"),unrealized:sum("unrealized")}));
      content.append(totals);
    }
    const list=el("div",null,"status-accounts");
    const expanded=new Set(Array.from(box.querySelectorAll("details[open]"),d=>d.closest(".account-status").dataset.account));
    const old=box.querySelector(".status-accounts"),y=filter===key?old?.scrollTop||0:0;
    const tab=document.activeElement,focusIndex=Array.from(box.querySelectorAll("button,summary")).indexOf(tab);
    for(const a of rows){
      const item=card(a,m,cb,choose,runLabel,views);
      if(expanded.has(a.id)&&item.querySelector("details"))item.querySelector("details").open=true;
      list.append(item);
    }
    content.append(list);
    box.replaceChildren(content);list.scrollTop=y;
    if(filter===key&&focusIndex>=0){
      const candidate=box.querySelectorAll("button,summary")[focusIndex];
      if(candidate?.dataset.task===tab.dataset.task&&candidate?.closest(".account-status")?.dataset.account===tab.closest(".account-status")?.dataset.account)
        candidate?.focus({preventScroll:true});
    }
    filter=key;
  }
  return {render,funds};
})();
