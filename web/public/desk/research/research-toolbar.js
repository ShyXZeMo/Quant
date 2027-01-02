"use strict";

// A request owns its selection only until the next edit, route or account change.
// Jobs keep their original snapshot and may finish in the history meanwhile.
window.ResearchToolbar=(()=>{
  function create(){
    const bar=$("tester-settings"),notice=$("chart-sync-note"),badge=$("bt-auto"),box=$("bt-summary");
    const inputs={initial_usdt:$("bt-capital"),leverage:$("bt-leverage")};
    const menus=[["bt-more","tester-config"],["bt-period","bt-period-menu"]];
    let defaults={},source="",version=0,timeout=null,current=null,lastTab=null,initialized=false;
    let action="",restoreJob=null;
    const ready=()=>state.section==="replay"&&state.tester&&state.session?.can_write;
    const live=()=>state.followLatest&&canFollow(profile());
    function status(label,phase="",title=""){
      badge.textContent=label;badge.dataset.state=phase;badge.title=title||label;
    }
    function menu(open=null){
      for(const [id,panel] of menus){
        $(panel).hidden=id!==open;
        $(id).setAttribute("aria-expanded",String(id===open));
      }
    }
    function cancel(){
      if(current)initialized=false;
      version++;
      clearTimeout(timeout);timeout=null;current=null;
      menu();
    }
    function reset(){
      cancel();
      source=action="";defaults={};initialized=false;lastTab=restoreJob=null;
      QuantBasis.reset();
      state.defaults={};state.followLatest=false;
      for(const field of Object.values(inputs))field.value="";
      $("bt-principal").hidden=true;
      status("自动匹配");
    }
    function visibility(){
      bar.hidden=!ready();
      if(bar.hidden){
        cancel();
      }
      if(window.GateIntraday){
        window.GateIntraday.onRange=ready()?selectRange:null;
        window.GateIntraday.onMarket=ready()?market:null;
      }
    }
    function restoreSettings(options={}){
      QuantBasis.restore(options.basis_id);
      for(const [key,field] of Object.entries(inputs)){
        const v=options?.[key]??defaults[key];
        field.value=Number.isFinite(v)?String(v):"";
        field.disabled=defaults[key]==null;
        field.dataset.custom=String(v!==defaults[key]);
        field.title=field.disabled?"该策略按固定规则计算，不支持调整":
          (key==="leverage"?"模拟杠杆，1 至 200 倍 · 策略默认 ":"历史期初权益，单位 USDT · 回测默认 ")+defaults[key];
      }
      previewPrincipal();
    }
    function previewPrincipal(){
      const q=QuantPrincipal.quote(QuantPrincipal.policy(profile()),inputs.initial_usdt.valueAsNumber);
      const summary=$("bt-principal");
      summary.hidden=!q;
      summary.textContent=q?.error||q?.summary||"";
      summary.classList.toggle("negative",!!q?.error);
      return q?.error;
    }
    function settings(){
      const issue=previewPrincipal();
      if(issue)throw Error(issue);
      const result={};
      for(const [key,field] of Object.entries(inputs)){
        if(field.disabled)continue;
        const value=Number(field.value);
        if(!field.value||!Number.isFinite(value)||value<=0||field.validity?.valid===false||
            key==="leverage"&&(!Number.isInteger(value)||value>200)){
          throw new Error(key==="leverage"?"请输入 1 至 200 的整数杠杆。":"请输入有效的回测初始资金。");
        }
        if(value!==defaults[key])result[key]=value;
      }
      const basis=QuantBasis.value();
      if(basis)result.basis_id=basis;
      return Object.keys(result).length?result:null;
    }
    function sync(){
      const p=profile(),pos=p?.custom_position||p?.rules||p?.a1_full;
      const wallet=p?.projection||p?.execution_modules?.calibrated?{initial_usdt:replaySettings(p).costs.simulation.capital,leverage:replaySettings(p).context.leverage}:(pinnedProfile()?null:state.defaults?.[p?.id])??{
        initial_usdt:10,
        leverage:p?.execution_modules?.context?.leverage??pos?.leverage??null
      };
      const key=JSON.stringify([$("profile").value,p?.id,wallet]);
      if(source!==key){
        source=key;defaults=wallet;
        inputs.initial_usdt.max="1000000000000";
        restoreSettings();
      }
      $("profile").title=p?[p.name,researchSizingLabel(p)].filter(Boolean).join(" · "):"选择策略自动回测";
      $("submit").hidden=!action;
      if(action)$("submit").textContent=action;
      $("bt-period").title=$("date-range").textContent+" · 快捷区间";
      $("strategy-fields").dataset.mode=live()?"live":"dated";
      visibility();
    }
    function summary(job){
      if(!job)ResearchHistory.hide();
      box.replaceChildren();
      box.hidden=!job||!!job.atr_study||!!job.signal_replay;
      if(box.hidden)return;
      const r=job.result||{},p=job.profile||{},amount=job.research_settings?.initial_usdt??
        r.initial_equity??r.capital??p.execution_modules?.margin?.initial_usdt??p.a1_full?.margin?.initial_usdt;
      const leverage=job.research_settings?.leverage??r.leverage??p.custom_position?.leverage??
        p.execution_modules?.context?.leverage??p.a1_full?.leverage??p.rules?.leverage??r.contract_model?.leverage;
      const title=node("strong",p.name||"策略回测");title.title=title.textContent;
      const values=[job.symbol,Number.isFinite(amount)?number(amount,8)+" USDT":"",
        Number.isFinite(leverage)?leverage+"×":"",researchSizingLabel(p,true)].filter(Boolean);
      box.append(title,node("small",values.join(" · ")),node("small",displayTime(job.start)+" → "+displayTime(job.end)+" 北京时间"));
      if(job.status!=="done")return;
      const stats=node("div",undefined,"bt-performance");
      for(const [name,value,n] of [["收益",r.return_pct,r.return_pct],["回撤",r.max_drawdown_pct,-1],["平仓",r.trades,0]]){
        if(!Number.isFinite(value))continue;
        const metric=node("b",name+" "+(name==="平仓"?number(value,0):(name==="收益"&&value>0?"+":"")+number(value,2)+"%"));
        metric.dataset.side=n>0?"profit":n<0?"loss":"";
        stats.append(metric);
      }
      box.append(stats);
      if(r.resumed_until)box.append(node("small","已复用至 "+beijingClock(r.resumed_until)+" 北京时间的本地回测"));
      if(r.mark_estimate?.count){
        const note=node("small",estimateLabel(r.mark_estimate,utcSeconds(job.start),utcSeconds(job.end)),"bt-estimate");
        note.title=estimateRanges(r.mark_estimate);
        box.append(note);
      }else if(job.revised_from)box.append(node("small","已用官方 10 秒标记价重算"));
      if(!job.summary_only&&(job.market?.reused||job.market?.fetched)){
        box.append(node("small",marketSummary(job),"bt-cached"));
      }
      if(job.rolling_snapshot&&Number.isFinite(r.net_pnl)){
        box.append(node("small","净盈亏 "+number(r.net_pnl,5)+" USDT"));
      }
    }
    function showLatest(symbol,exchange){
      if(state.tail&&ready()&&!location.hash.startsWith("#job=")){
        window.GateIntraday?.latest?.({symbol,exchange});
        return true;
      }
      return false;
    }
    function render(job){
      if(restoreJob===job.id&&job.profile&&!job.atr_study&&!job.signal_replay){
        restoreJob=null;
        const saved=state.profiles.find(p=>p.id===job.profile.id);
        const pinned=job.strategy_fingerprint&&!job.follow_id&&(!saved||JSON.stringify(saved)!==JSON.stringify(job.profile));
        const active=pinned?job.profile:saved;
        if(active){
          const select=$("profile");
          select.querySelector('option[value="'+SNAPSHOT+'"]')?.remove();
          state.snapshot=null;
          if(pinned){
            const label="回测快照 #"+job.strategy_fingerprint.slice(0,10)+" · "+active.name;
            state.snapshot={profile:structuredClone(active),label};
            option(select,SNAPSHOT,label);
          }
          select.value=pinned?SNAPSHOT:active.id;
          state.followLatest=false;
          syncContract(active);
          setExchange(job.exchange);
          useMarketAndDates(job.symbol,job.start,job.end,job.sample_seconds,job);
          updateHint();
          restoreSettings({initial_usdt:job.result?.capital,leverage:job.result?.leverage,...job.research_settings});
          if(!$("research-win-rate").disabled)
            $("research-win-rate").value=job.profile.custom_position?.kelly?.win_rate_pct??"";
          QuantBasis.sync(active);
          notice.textContent=pinned?"已调入回测快照。调整参数仍使用此版，策略库与运行任务不变。":"";
        }else notice.textContent="此任务的策略已不在策略库中。调整工具栏将切换到当前所选策略。";
      }
      summary(job);
      const running=active(job);
      status(running?jobPhase(job):job.status!=="done"?titles[job.status]||"未完成":job.reused_report?"已匹配":"已完成",
        running?"busy":job.status!=="done"?"warn":"ready",job.progress||job.error);
      if(job.reused_report){
        $("status").title=$("status").textContent;
        $("status").textContent="历史报告";
      }else $("status").title="";
      if(!running&&!job.summary_only&&job.status==="done"&&state.tail&&!live()){
        $("submit").hidden=false;$("submit").textContent=action="更新回测";
      }
      if(!running&&job.status!=="done"&&!live()){
        $("submit").hidden=false;$("submit").textContent=action="重试";
      }
    }
    function reportTab(){
      const tab=lastTab;lastTab=null;return tab;
    }
    function resetReport(){
      action="";restoreJob=null;
      const tab=document.querySelector('[data-report][aria-pressed="true"]')?.dataset.report;
      if(tab&&!$("report-tabs").hidden)lastTab=tab;
      stopPolling();
      state.selected=null;state.job=null;
      state.orders?.attach(null);
      $("report-tabs").hidden=$("report-orders").hidden=$("fresh").hidden=true;
      $("message").textContent="";
      summary(null);syncButtons();
    }
    function display(label,detail,phase){
      status(label,phase,detail);
      $("status").title=detail;
      $("status").textContent=label;
      $("result").replaceChildren(node("p",detail,"form-note"));
    }
    function explain(text,retry=false){
      current=null;
      display(retry?"待回测":"请检查",text,"warn");
      if(retry){
        $("submit").hidden=false;$("submit").textContent=action="运行回测";
        syncButtons();
      }
    }
    function schedule({recent=false,lookup=false,fresh=false,immediate=false,keepMenu=false}={}){
      if(!ready()||!profile())return;
      ResearchFollows.detach();
      if(!keepMenu)menu();
      initialized=true;
      const id=++version,scope=state.scope;
      clearTimeout(timeout);
      if(location.hash.startsWith("#job=")||location.hash.startsWith("#profile=")){
        history.replaceState(null,"",location.pathname);
        state.routeHash=location.hash;state.savedEntry=null;
      }
      resetReport();
      $("submit").hidden=true;
      let body;
      try{body=backtestBody(fresh);}
      catch(error){explain(error.message);return;}
      if(recent&&!state.customDates&&!fresh)body.prefer_recent=true;
      if(lookup)body.lookup_only=true;
      current={id,scope};
      const valid=()=>current?.id===id&&state.scope===scope&&ready();
      const title=profile().name+" · "+body.symbol;
      if(!frozenSource(profile()))showLatest(body.symbol,body.exchange);
      if(!lookup&&utcSeconds(body.end)-utcSeconds(body.start)>31*86400){
        const count=(utcSeconds(body.end)-utcSeconds(body.start))/(body.sample_seconds||QuantDesk.archive()?.interval_secs||60);
        display("准备行情",title+" · 约 "+number(count,0)+" 根采样，正在提交后台任务…","busy");
      }else display("匹配中",title+" · 正在匹配已保存的回测…","busy");
      const later=(fn,ms)=>{timeout=setTimeout(fn,ms);};
      async function run(){
        if(!valid())return;
        if(state.busy){later(run,350);return;}
        try{
          // The server owns admission and deduplication, even while another job is running.
          if(state.tail){
            syncWindow();body.start=instant("start");body.end=instant("end");
          }
          const job=await api("/api/backtest",body);
          if(!valid())return;
          if(job.status==="no_report"){
            explain(title+" · 暂无匹配的报告。选择日期、在 K 线上选区间或调整资金和杠杆，即可自动回测。",true);
            return;
          }
          if(!job.id)throw new Error("回测服务未返回任务编号。");
          if(!state.tail&&body.prefer_recent&&job.reused_report){
            setInstant("start",job.start);setInstant("end",job.end);
            checkDates(profile());sync();
          }
          current=null;
          view(job.id,job,true);
          if(!job.reused_report)listJobs().catch(()=>{});
        }catch(error){
          if(!valid())return;
          if([401,403].includes(error.status))await session().catch(()=>{});
          if(valid())explain(error.message,true);
        }
      }
      if(immediate)return run();
      later(run,lookup?60:500);
    }
    function matchSelection(){
      // Merely opening the page or browsing strategies should never start
      // a multi-year replay or download a monthly tick archive.
      schedule({recent:true,lookup:!state.customDates});
    }
    function firstLoad(oldRevision,linked){
      visibility();
      if(!ready()||!profile()||ResearchFollows.linked()||location.hash.startsWith("#job=")||
        location.hash==="#draft"||replayEntry(location.hash))return;
      const revisionChanged=oldRevision!=null&&oldRevision!==state.revision;
      if(!linked&&!revisionChanged&&(initialized||state.selected&&!live()||current))return;
      initialized=true;
      sync();
      matchSelection();
    }
    function input(field){
      if(field===inputs.initial_usdt)previewPrincipal();
      if(field===inputs.leverage||field===inputs.initial_usdt){
        const key=field===inputs.leverage?"leverage":"initial_usdt";
        field.dataset.custom=String(Number(field.value)!==defaults[key]);
      }
      schedule({keepMenu:true});
    }
    function changedProfile(){
      if(ResearchFollows.linked()){ResearchFollows.detach();defaultDates(profile());updateHint();}
      matchSelection();
    }
    function market({symbol,exchange}){
      if(!ready())return;
      const locked=contractFor(profile());
      ResearchFollows.detach();
      setExchange(exchange);
      if(locked&&symbol!==locked){
        cancel();resetReport();
        display("行情不同",
          "此策略绑定 "+locked+"，当前图表为 "+symbol+"。请选择对应策略或切回绑定合约。","warn");
        return;
      }
      if(!locked)state.freeSymbol=$("symbol").value=symbol;
      updateHint();matchSelection();
    }
    function selectRange({start,end,symbol,exchange}){
      if(!ready()||!profile()||!Number.isFinite(start)||!Number.isFinite(end)||end<=start)return;
      const locked=contractFor(profile());
      ResearchFollows.detach();
      setExchange(exchange);
      if(locked&&symbol!==locked){
        notice.textContent="请先选择 "+exchange+" · "+(locked||"策略对应合约")+" 再拖选回测区间。";return;
      }
      const grid=closeStep();
      const from=utcInstant(Math.floor(start/grid)*grid),until=utcInstant(Math.ceil(end/grid)*grid);
      if(utcSeconds(until)>Date.now()/1000){
        notice.textContent="选区包含尚未收盘的行情，请选上一根或恢复最新区间。";return;
      }
      state.followLatest=false;
      useMarketAndDates(symbol,from,until);
      updateHint();
      notice.textContent=(start%grid||end%grid?"选区已向外对齐至采样周期 · ":"")+
        displayTime(from)+" → "+displayTime(until)+" 北京时间 · 不含结束时刻";
      schedule();
    }
    for(const [id,panel] of menus){
      $(id).onclick=()=>{
        const open=$(panel).hidden;
        if(open&&id==="bt-period")syncPeriodMenu();
        menu(open?id:null);
        if(open)window.GateIntraday?.pause();
      };
    }
    document.addEventListener("pointerdown",event=>{
      if(!bar.contains(event.target))menu();
    });
    document.addEventListener("keydown",event=>{
      if(event.key==="Escape"&&menus.some(([,p])=>!$(p).hidden)){event.preventDefault();menu();}
    });
    $("bt-reset").onclick=()=>{restoreSettings();updateHint();schedule();};
    function openJob(id){
      cancel();manualDates();restoreJob=id;action="";
      notice.textContent="";
      status("读取中","busy");
    }
    return {sync,settings,summary,cancel,reset,render,reportTab,visibility,firstLoad,restoreSettings,
      status,pending:()=>!!current,ownsReport:()=>initialized&&ready(),openJob,closeMenu:()=>menu(),
      resumeSelection:()=>{initialized=false;},
      schedule,changedProfile,input,selectRange};
  }
  return {create};
})();
