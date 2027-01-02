"use strict";

// Defaults for a single module. No strategy IDs, account settings or user
// profiles are needed to create these presets or to add the same card by hand.
const ModuleTemplates=(()=>{
  const windowConfig=()=>({cadence:"monthly",months:6,minimum:50});
  const fit=()=>({window:windowConfig(),penalty:1});
  const direction=()=>({fit:fit(),warmup_months:1,horizons_hours:[1,6],max_delay_secs:300,max_open_delay_secs:60,discard_month_crossings:false});
  const reference=(contract,source)=>source?.reference||(contract==="BTC_USDT"?"ETH_USDT":"BTC_USDT");
  const defaults={reference,windowConfig,direction,
    confirmation:()=>({timeout:300,range_multiple:2,growth:1,volume_multiple:2,impulse_atr:1,retreat_atr:0.25,hold_secs:30,max_basis:0.02,lanes:1}),
    ladder:()=>({levels:[[0,0.5]],buffer:0.1,budget:0.1}),
    recovery:()=>({fit:fit(),threshold:1,min_secs:600}),
    price:()=>({kind:"rolling",calibration:direction()}),
    allocation:()=>({pilot_pct:50,reserve_risk_usdt:1,pullback_pct:1,add_delay_secs:60})
  };
  function standard(model,p,source){
    const items=[];
    const add=(stage,title,profile)=>items.push({stage,title,profile});
    const component=(key,title,components)=>add(key,title,{components});
    const symbol=reference(model?.contract||$("paper-symbol").value,source);
    component("reference",symbol+" · 相对涨跌幅",{screen:{reference:symbol}});
    component("basis","双合约基差分位 · 每月",{screen:{reference:symbol,basis:windowConfig()}});
    for(const [cadence,title] of [["monthly","每月更新"],["daily","每日更新"],["latest","随最新收盘更新"]]){
      const d=direction();d.fit.window.cadence=cadence;
      component("direction",title+" · 滚动 6 个月",{screen:{direction:d}});
    }
    component("rules","方向分位过滤 · 低于 0.2 跳过",{screen:{direction:direction(),
      rules:[{name:"方向分位过滤",when:"rank < 0.2",set:{allow:"0"}}]}});
    component("confirmation","放量突破后回落确认 · 5 分钟",{confirmation:defaults.confirmation()});
    component("price","滚动价格评分 · 每月",{price:defaults.price()});
    if(p&&source?.prices)component("price","按生效日期组合评分",{price:{kind:"ensemble",delay_secs:30}});
    component("sizing","信号反向时使用一半仓位",{sizing:[{name:"反向缩量",when:"reversed > 0",set:{fraction:"0.5"}}]});
    component("ladder","单档释放 · 累计 50%",{ladder:defaults.ladder()});
    component("recovery","浮亏后观察恢复 · 10 分钟",{recovery:defaults.recovery()});
    component("protection","持仓超时退出 · 24 小时",{protection:[{name:"超时退出",when:"age >= 86400",set:{close:"1"}}]});
    if(!model)return items;
    function part(key,title,configure){
      const m=newRules();
      m.contract=model.contract;m.minutes=model.minutes;
      configure(m);add("part-"+key,title,{rules:m});
    }
    const group=f=>({mode:"all",threshold:1,rows:[{formula:f,weight:1}]});
    if(!p||p.sample_closes)part("clock","主周期收盘确认",m=>{m.timing="close";});
    part("clock","盘中采样 · 每周期首个信号",m=>{m.timing="intrabar";});
    part("warmup","预热 20 根 · 不过滤影线",m=>{m.warmup=20;});
    part("indicators","均线偏差 · EMA 20",()=>{});
    part("market","成交量高于 20 期均量",m=>{
      m.indicator_library=[{id:"volume_gap",name:"量能偏差",expression:"volume - EMA(volume, 20)",pane:"separate"}];
      m.groups.market=group("cur.volume_gap > 0");
    });
    part("entry","价格相对均线 · 多空方向",()=>{});
    part("entry","快慢均线 · 12 与 26 期",m=>{
      m.indicator_library=[{id:"ema_gap",name:"快慢均线差",expression:"EMA(close, 12) - EMA(close, 26)",pane:"separate"}];
      m.groups.long=group("cur.ema_gap > 0");m.groups.short=group("cur.ema_gap < 0");
    });
    if(p){
      // Reuse the active binding. No template can switch a market, change
      // leverage or start calibration just by selecting an execution preset.
      const preset=ComponentExecution.create({id:p.dataset,...p.context,symbol:model.contract},model);
      const only=(stage,title,patch={})=>add(stage,title,{projection:{...preset,...patch,context:p.context}});
      only("signalClock","首笔确认与独立参照");
      only("principal","按本金等比例开仓",{allocation:{principal:QuantPrincipal.defaults(p)}});
      only("matching","标准分批与净收益保护");
      only("fineStop","ATR 距离 · 1% 至 4%");
      only("fineTake","分批净收益目标");
      only("fineCosts","逐笔成交与成本",{costs:{...preset.costs,simulation:{...preset.costs.simulation,capital:p.costs.simulation.capital}}});
    }else{
      if(!modulesOn()){
        for(const levels of [1,2])part("allocation",levels===1?"首仓 50% · 一次回踩":"首仓 50% · 两次回踩",m=>{
          m.allocation=defaults.allocation();m.max_adds=levels;
          if(levels===2)m.allocation.deep_pullback_pct=2;
        });
        part("stop","固定距离 · 多空各 2%",()=>{});
        part("target","固定目标 · 多空各 3%",m=>{m.risk.take_long="3";m.risk.take_short="3";});
        part("trail","峰值回吐 · 激活 2% 后回吐 50%",m=>{m.risk.trailing=true;});
      }
      part("exit","均线反向时平仓",m=>{m.groups.exit_long=group("cur.trend < 0");m.groups.exit_short=group("cur.trend > 0");});
      part("pause","同向冷却 · 5 分钟",m=>{m.risk.cooldown_secs=300;});
      part("costs","手续费 0.075% · 滑点 0.02% · 点差 0.02%",()=>{});
    }
    return items;
  }
  // Saved variants are grouped by the module's effect on this draft. A
  // profile name or a local strategy ID is never part of a template.
  function describe(stage,row){
    const m=row.rules,c=row.components||{},s=c.screen,px=row.projection;
    const cadence=w=>({monthly:"每月",daily:"每日",latest:"最新收盘"}[w?.cadence||"monthly"]+" · "+w?.months+" 个月");
    const key=stage.replace(/^part-/,"");
    if(stage.startsWith("part-")){
      if(key==="indicators")return m.indicator_library.length+" 个指标 · "+m.indicator_library.slice(0,2).map(d=>d.name).join("、");
      if(key==="warmup")return "预热 "+m.warmup+" 根 · 影线 "+m.risk.wick;
      if(key==="clock")return m.minutes+" 分钟 · "+(m.timing==="close"?"收盘":"盘中")+" · "+(m.first?"首个信号":"重复触发");
      if(key==="stop")return "多 "+m.risk.stop_long+"% · 空 "+m.risk.stop_short+"%";
      if(key==="allocation")return "首仓 "+m.allocation.pilot_pct+"% · "+(m.allocation.deep_pullback_pct?"两次":"一次")+"回踩";
      if(key==="entry"||key==="exit"||m.groups[key])return groupSummary(m.groups[key]||m.groups[key==="entry"?"long":"exit_long"]);
      if(m.scores?.[key]?.components)return m.scores[key].components.map(x=>x.name).join("、");
      if(key==="costs")return "单边费率 "+m.replay.fee_per_side_pct+"% · 滑点 "+m.replay.slippage_per_side_pct+"%";
      return m.minutes+" 分钟 · "+(m.timing==="close"?"收盘":"盘中");
    }
    switch(stage){
      case "reference":return s.reference;
      case "basis":return s.reference+" · "+cadence(s.basis);
      case "direction":return cadence(s.direction.fit.window)+" · 预热 "+s.direction.warmup_months+" 个月";
      case "recovery":return cadence(c.recovery.fit.window)+" · 观察 "+c.recovery.min_secs+" 秒";
      case "rules":case "sizing":case "protection":return (s?.[key]||c[key]).map(v=>v.name||v.when).join("、");
      case "confirmation":return "最长 "+c.confirmation.timeout+" 秒 · 持续 "+c.confirmation.hold_secs+" 秒";
      case "price":return c.price.kind==="ensemble"?"组合评分":cadence(c.price.calibration.fit.window);
      case "ladder":return c.ladder.levels.length+" 档 · 累计 "+c.ladder.levels.at(-1)[1]*100+"%";
      case "signalClock":return "参照 "+px.reference.notional+" USDT · 间隔 "+px.reference.cooldown+" 秒";
      case "principal":return "基准 "+px.allocation.principal.base_usdt+" USDT · "+({none:"不设名义上限",scaled:"上限等比",fixed:"固定上限"})[px.allocation.principal.notional];
      case "matching":return QuantPrincipal.label(px)+" · 首仓 "+px.allocation.pilot+"%";
      case "all":return (m?.minutes?m.minutes+" 分钟 · ":"")+"全部已启用组件";
      default:return px?QuantDesk.platform(px.context.venue)+" · "+px.context.contract+" · "+px.context.interval+" 秒":"已存参数";
    }
  }
  function picker(ui,pending,options,apply){
    const {choice,node,note,button}=ui;
    const bar=node("div","cmp-choices"),group=node("div","cmp-reuse");
    const hint=note(""),done=node("div","cmp-reused"),preview=node("details","cmp-preview");
    done.setAttribute("role","status");
    const mode=choice(pending,"mode","组合方式",[["replace","替换本模块"],["all","同时满足 · AND"],["any","任一满足 · OR"]],show);
    const filters=[["standard","标准模板"],["saved","已存模块"]];
    const tabs=filters.map(([value,text])=>{
      const tab=button(text,()=>{
        if(pending.view===value)return;
        pending.view=value;reset();build();
      },"cmp-tab");
      tab.dataset.library=value;bar.append(tab);return tab;
    });
    let variants,modules;
    function reset(){
      pending.variant="0";pending.mode="replace";
      mode.querySelector("select").value="replace";
    }
    function selected(){return variants[Number(pending.variant)];}
    function show(){
      done.removeAttribute("data-error");done.replaceChildren();preview.replaceChildren();
      const item=selected();
      preview.hidden=!item;
      apply.disabled=!item;
      if(!item){hint.textContent="暂时没有可复用的已存模块。";return;}
      mode.hidden=!pending.stage.startsWith("part-")||!RecipeLibrary.group(pending.stage.slice(5));
      const summary=node("summary");
      preview.append(summary);
      try{
        const rows=options.preview(item.profile);
        summary.textContent=rows.length?"查看 "+rows.length+" 项参数变化":"与当前参数一致";
        const changes=node("div","cmp-diff");
        for(const [label,a,b] of rows){
          const line=node("div");
          line.append(node("span",null,label),node("del",null,a),node("ins",null,b));changes.append(line);
        }
        preview.append(changes);
        hint.textContent=options.help(pending.stage,mode.hidden);
        hint.classList.remove("cmp-warn");
      }catch(e){
        preview.hidden=true;hint.textContent=e.message;hint.classList.add("cmp-warn");
      }
    }
    function selectModule(){
      const candidates=modules.get(pending.stage)?.items||[];
      const saved=pending.view==="saved";
      const unique=new Set();
      variants=!saved?candidates:candidates.filter(item=>{
        let signature;
        try{signature=JSON.stringify(options.preview(item.profile));}
        catch{return true;}
        if(unique.has(signature))return false;
        unique.add(signature);return true;
      });
      if(!selected())pending.variant="0";
      const list=variants.map((item,i)=>{
        const label=saved?describe(pending.stage,item.profile):item.title;
        return [String(i),(saved?String(i+1).padStart(2,"0")+" · ":"")+(label.length>52?label.slice(0,51)+"…":label)];
      });
      const field=choice(pending,"variant","参数模板",list,show);
      group.replaceChildren(stageField,field,mode,apply);
      for(const ctrl of group.querySelectorAll("select"))ctrl.dataset.editorOnly="true";
      show();
    }
    let stageField;
    function build(){
      modules=options.items(pending.view);
      for(const tab of tabs)tab.setAttribute("aria-pressed",String(tab.dataset.library===pending.view));
      if(!modules.has(pending.stage)){
        pending.stage=modules.keys().next().value||"";reset();
      }
      const entries=[...modules].map(([id,m])=>[id,m.title]);
      stageField=choice(pending,"stage","配置模块",entries,()=>{reset();selectModule();});
      group.hidden=!entries.length;selectModule();
    }
    build();
    return {nodes:[bar,group,hint,preview,done],selected};
  }
  return {defaults,standard,picker};
})();
