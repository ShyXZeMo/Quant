"use strict";

// Components are part of the ordinary versioned profile. The selected
// workspace supplies data availability, never the saved model coefficients.
const StrategyComponents=(()=>{
  const cadence=[["monthly","每月"],["daily","每日"],["latest","最新已收盘"]];
  const clock=w=>cadence.find(item=>item[0]===(w?.cadence||"monthly"))?.[1]||"";
  const {direction,windowConfig,confirmation,ladder,recovery,price}=ModuleTemplates.defaults;
  const date=t=>t?new Date(t*1000).toISOString().slice(0,16).replace("T"," "):"尚无样本";
  const sources=()=>state.profiles?.component_sources||[];
  const names={direction:"方向校准",basis:"跨合约基差",price:"价格评分",recovery:"持仓恢复"};
  const first={integer:true,min:1},positive={min:0},whole={integer:true,min:0};
  const slots={};
  let c={},p=null,inactive=null,ui,editable=false,layout="";
  function signature(){
    if(!editable||!factorEdit)return "";
    const m=factorEdit;
    return JSON.stringify([sources().map(s=>s.id),modulesOn(),m.hedge,m.contract,modulesOn()&&$("stage-sharing").value,m.risk.trailing,!!m.execution?.lots,!!m.execution?.setup,
      m.indicator_library.map(d=>[d.id,d.name])]);
  }
  function slot(key,step,risk){
    if(!slots[key]){
      const host=el("fieldset",undefined,"cmp-stage");
      host.id="cmp-stage-"+key;
      if(risk)host.dataset.riskPage=risk;
      if(key==="reuse")$("strategy-step-1").parentElement.querySelector(".strategy-stage-head").before(host);
      else if(key==="position")$("sizing-constraints").after(host);
      else $("strategy-step-"+step).append(host);
      slots[key]=host;
    }
    return slots[key];
  }
  function load(profile){
    SourcePreparation.reset();
    editable=!!profile&&!profile.demo_atr&&!profile.a1_full&&!QuantCalibration.is(profile)&&(profile.id!=="baseline"||state.isNew);
    c=structuredClone(profile?.components||{});
    c.screen??={};c.screen.rules??=[];
    c.sizing??=[];c.protection??=[];c.memory??=[];
    p=structuredClone(profile?.projection||null);inactive=null;
    ui=ComponentFields.create(()=>{
      state.dirty=true;
      if(factorEdit){renderRules();scheduleRuleFeed();}
      render();a3Message("");formControls();
    });
    if(p&&!sources().some(s=>s.id===p.dataset))ui.expanded.add("binding");
    slot("reuse",1);slot("position",4);slot("data",1);slot("market",2);slot("entry",3);
    for(const key of ["size","allocation","stop","take","exit","performance"])slot(key,4,key);
    slot("cost",5);slot("verify",5);
    render();
  }
  function active(){
    const s=c.screen;
    return !!(p||c.ladder||s.direction||s.basis||s.reference||s.rules.length||c.confirmation||c.price||c.recovery||c.sizing.length||c.protection.length||c.memory?.length);
  }
  function apply(row){
    if(!editable)return row;
    if(active())row.components=structuredClone(c);
    else delete row.components;
    if(p){
      row.projection=structuredClone(p);
      if(row.rules)row.rules.leverage=p.context.leverage;
    }else delete row.projection;
    return row;
  }
  function issue(){
    if(!editable)return null;
    if(p&&modulesOn())return "精细分仓使用自己的成交假设，请先切回基础执行或关闭精细分仓。";
    if(p&&!compatibleSources().some(s=>s.id===p.dataset))return "请在数据输入里生成或选择本工作区的行情与模型。";
    if(p&&factorEdit&&(p.context.contract!==factorEdit.contract||!factorEdit.first))return "精细分仓需要同一合约和每周期首个信号。";
    if(p&&factorEdit&&(factorEdit.execution||(factorEdit.confirm_samples??1)!==1))return "精细分仓只接受单次采样确认，请先移除基础执行的额外确认与分仓设置。";
    if(p&&factorEdit&&factorEdit.timing==="close"&&!p.sample_closes)return "收盘型策略请启用主周期收盘评估。";
    if(p&&factorEdit?.risk?.wick?.trim()&&factorEdit.risk.wick.trim()!=="0")return "请在数据输入中将异常影线条件设为 0，或改用常规撮合。";
    if(!p&&c.price?.kind==="ensemble")return "价格组合需要精细分仓数据源。可在仓位预算切换为滚动评分。";
    if(c.screen.basis&&!c.screen.reference)return "基差校准需要参照合约。";
    if(c.screen.reference&&c.screen.reference===($("paper-symbol").value||factorEdit?.contract))return "参照合约须与交易合约不同。";
    return ComponentLibrary.missing(c,p);
  }
  function validate(){
    if(!editable)return;
    const field=all(".cmp-stage input,.cmp-stage textarea,.cmp-stage select").find(n=>n.willValidate&&!n.validity.valid);
    const error=issue();
    if(!field&&!error)return;
    const target=field||$("cmp-stage-data").querySelector("button")||$("cmp-stage-entry").querySelector("button");
    if(field){
      for(let n=field.parentElement;n;n=n.parentElement){
        if(n.tagName==="DETAILS")n.open=true;
        if(n.classList.contains("cmp-body")&&n.hidden)n.parentElement.querySelector(".cmp-open").click();
      }
    }
    if(target)showEditingIssue({node:target,message:field?.validationMessage||error});
    throw Error(field?.validationMessage||error);
  }
  function windowFields(w,model){
    const {input,choice,grid}=ui;
    return grid(choice(w,"cadence","更新频率",cadence),
      input(w,"months","训练窗口 · 月",{...first,max:120}),input(w,"minimum","最少样本",{...first,max:250000}),
      model&&input(model,"penalty","正则化系数",{min:0.000001,max:100}));
  }
  function fitFields(d){
    const {grid,input,toggle}=ui;
    return [windowFields(d.fit.window,d.fit),
      grid(input(d,"horizons_hours","观测时长 · 小时",{text:true,convert:v=>v.split(/[,，\s]+/).filter(Boolean).map(Number)}),
        input(d,"warmup_months","预热月数",whole),input(d,"max_delay_secs","行情容差 · 秒",whole),
        input(d,"max_open_delay_secs","开盘容差 · 秒",whole),toggle(d,"discard_month_crossings","排除跨月标签"))];
  }
  function metadata(status,host){
    const {node,note}=ui;
    const items=[["direction",c.screen.direction?.fit?.window],["basis",c.screen.basis],["price",c.price],["recovery",c.recovery?.fit?.window]].filter(row=>row[1]);
    if(!items.length&&!p)return;
    const card=node("div","cmp-summary"),top=node("div","cmp-top");
    const fresh=p&&p.auto_update;
    top.append(node("strong",null,"模型与样本"),node("span","cmp-badge",!p?"随策略计算":fresh?"后台增量":"随任务更新"));
    const cells=node("div","cmp-metrics");card.append(top,cells);
    for(const [k,win] of items){
      const stats=status?.progress?.[k],tile=node("div","cmp-metric");
      const mode=k==="price"?(win.kind==="ensemble"&&!win.calibration?"按生效日期":clock(win.calibration?.fit?.window||win.calibration)):clock(win);
      tile.append(node("small",null,names[k]),node("strong",null,stats?stats.samples.toLocaleString("zh-CN")+" 条":mode));
      if(stats)tile.append(node("small",null,mode+" · "+date(stats.cutoff)));
      cells.append(tile);
    }
    if(p){
      const live=realtime();
      const mode=node("div","cmp-metric");
      mode.append(node("small",null,"模型行情"),node("strong",null,live.enabled?"归档采样 · "+live.context.interval+" 秒":"历史归档"),
        node("small",null,live.enabled?"回测 / 模拟 / 实盘":"仅回测"));
      cells.append(mode);
    }
    if(status?.message)card.append(note(status.message));
    if(status?.as_of)card.append(note("已计算至 "+date(status.as_of)+" UTC · 新增 "+status.appended.toLocaleString("zh-CN")+" 根 · 历史撮合截至 "+date(status.archive_until)+" UTC"));
    if(status?.history_repair){
      const h=status.history_repair;
      const label=h.state==="complete"?"历史多空已补算":h.state==="retry"?"等待交易所补读":"正在后台补算历史多空";
      card.append(note(label+" · "+date(h.through)+" UTC · 仅用于图表估算",h.state==="retry"));
    }
    if(status?.gaps?.length){
      const d=node("details","cmp-gaps");d.append(node("summary",null,"实时采集曾中断 "+status.gaps.length+" 次，已重新预热"));
      for(const [from,to] of status.gaps)d.append(note(date(from)+" — "+date(to)+" UTC",true));
      card.append(d);
    }
    if(status?.retry)card.append(note(status.retry.message,true));
    if(state.dirty&&status)card.append(note("以上为已保存版本。新参数在保存或回测后生效。"));
    host.append(card);
  }
  // A new draft can inherit the instrument precision of this workspace's
  // saved profiles when they agree. Never edit an existing binding implicitly.
  function instrumentSource(source){
    if(source.training&&source.tick_size&&source.lot_size)return source;
    const catalog=state.profiles;
    const matches=[...catalog.factor_profiles,...catalog.managed_profiles,...catalog.profiles]
      .filter(p=>p.projection?.dataset===source.id).map(p=>p.projection.context)
      .filter(m=>m.venue===source.venue&&m.contract===source.symbol&&m.interval===source.interval);
    const [m]=matches;
    if(!m||matches.some(v=>v.lot_size!==m.lot_size||v.tick_size!==m.tick_size))return source;
    return {...source,lot_size:m.lot_size,tick_size:m.tick_size};
  }
  const sourceSymbol=()=>factorEdit?.contract||state.draft?.rules?.contract||p?.context?.contract;
  const compatibleSources=()=>sources().filter(s=>s.symbol===sourceSymbol());
  function setPrecision(on){
    if(!on){
      inactive=p;p=null;
      return;
    }
    const compatible=compatibleSources();
    if(!compatible.length||modulesOn())throw Error("请先准备匹配的数据源并切回基础执行。");
    const base=factorEdit||state.draft.rules;
    p=inactive&&compatible.some(s=>s.id===inactive.dataset)?inactive:
      ComponentExecution.create(instrumentSource(compatible[0]),base);
    p.context.leverage=base.leverage;
  }
  function switchPrecision(on){
    setPrecision(on);ui.refresh(on?"binding":"");
  }
  function leverage(value){
    if(p)p.context.leverage=value;
    if(factorEdit)factorEdit.leverage=value;
  }
  function binding(){
    const {panel,grid,choice,note,refresh}=ui;
    if(!p&&(!state.draft?.rules||modulesOn()))return;
    const symbol=sourceSymbol();
    if(!symbol)return;
    const compatible=compatibleSources(),source=compatible.find(s=>s.id===p?.dataset);
    const redraw=()=>{slots.data.replaceChildren();binding();};
    const reference=c.screen.reference||(symbol==="BTC_USDT"?"ETH_USDT":"BTC_USDT");
    const setup=()=>SourcePreparation.panel(ui,{symbol,reference,source,projection:p,redraw,compatible});
    const rename=SourcePreparation.identity;
    if(!p&&!compatible.length){
      const card=ui.node("section","cmp-card cmp-source-empty");
      card.append(setup());slots.data.append(card);return;
    }
    const hint=source?rename(source):p?"选择与 "+symbol+" 匹配的已训练版本":compatible.length+" 个工作区数据源可选";
    slots.data.append(panel("binding","精细分仓数据源",hint,()=>{
      const options=compatible.map(s=>[s.id,rename(s)]);
      if(!source)options.unshift([p.dataset,compatible.length?"请选择本工作区的版本":"尚无匹配的版本"]);
      const picker=choice(p,"dataset","历史行情与模型",options,id=>{
        const row=compatible.find(s=>s.id===id);
        if(!row)return;
        const selected=instrumentSource(row);
        const precision=selected.lot_size&&selected.tick_size?{lot_size:selected.lot_size,tick_size:selected.tick_size}:{};
        Object.assign(p.context,{venue:selected.venue,contract:selected.symbol,interval:selected.interval},precision);
        if(!selected.refresh)p.auto_update=false;
        refresh("binding");
      });
      if(!source)picker.querySelector("option").disabled=true;
      return [compatible.length&&grid(picker),
        source&&note((source.public_history?"初始快照 · ":"")+date(source.start)+" 至 "+date(source.until)+" UTC · "+(source.public_history?"回测可选更早日期":source.training?"K 线近似回放":"信号按策略自动生成")),setup()];
    },!!p,setPrecision));
    if(!p&&state.profiles.source_training?.request?.symbol===symbol)slots.data.append(setup());
  }
  function render(){
    layout=signature();
    for(const host of Object.values(slots))host.replaceChildren();
    if(!editable)return sync();
    const {panel,grid,fields,input,toggle,choice,ruleBlock,note,memory,refresh,button}=ui;
    const percent={scale:100,min:0,max:100};
    const {market,entry,size,exit}=slots;
    const source=sources().find(s=>s.id===p?.dataset),s=c.screen;
    function component(slot,id,title,hint,owner,key,init,content){
      slot.append(panel(id,title,hint,()=>content(owner[key]),!!owner[key],on=>{
        if(on)owner[key]=init();else delete owner[key];
        if(key==="recovery"&&!on&&p)delete p.training_rules;
      }));
    }
    ComponentLibrary.render(ui,slots.reuse,c,p,(next,projection)=>{c=next;p=projection;});
    binding();
    if(factorEdit){
      SignalLayers.render(ui,slots,factorEdit);
      RiskComponents.position(ui,slots.position,factorEdit,!!p);
      if(!p)RiskComponents.render(ui,slots,factorEdit);
    }
    const reference=()=>ModuleTemplates.defaults.reference(factorEdit?.contract||$("paper-symbol").value,source);
    component(market,"reference-market","参照行情",s.reference||"比较交易合约与参照合约的涨跌幅",s,"reference",reference,()=>[
      grid(input(s,"reference","参照合约",{text:true,help:"合约代码"})),note("读取已收盘的参照涨跌幅与相对收益。")
    ]);
    component(market,"basis",names.basis,s.basis?clock(s.basis)+" · "+s.reference:"比较两个合约的永续与现货价差",s,"basis",()=>{
      s.reference ||=reference();return windowConfig();
    },w=>[windowFields(w),note("percentile 为同方向历史基差分位，范围为 0 至 1。")]);
    component(entry,"direction",names.direction,s.direction?clock(s.direction.fit.window)+" · "+s.direction.fit.window.months+" 个月":"按已到期收益给原始信号评分",s,"direction",direction,d=>[
      ...fitFields(d),note("rank 为方向分位。样本不足时取 0.5，是否反向由下方入场规则决定。")]);
    const inputs=["price","atr","volatility","bias","adx","growth","channel","raw","period","remaining"];
    const signals=["side","allow","depth","wait","replace"];
    const measures=["warning","volatility","growth","adx"];
    if(s.direction){inputs.push("rank");measures.push("rank");}
    if(s.basis){inputs.push("percentile");measures.push("percentile");}
    if(s.reference)inputs.push("reference_return","relative_return");
    if(c.price)measures.push("score");
    if(p)ComponentExecution.render(ui,slots,p,source,measures);
    entry.append(panel("routing","信号调整与回踩",s.rules.length?s.rules.length+" 条规则":"按条件放行、反向或等待价格回踩",()=>[
      ruleBlock("screen","入场规则",s.rules,[...inputs,...signals],signals)]));
    component(entry,"confirmation","异常波动确认",c.confirmation?"最长 "+c.confirmation.timeout+" 秒":"突破、成交量与回落条件",c,"confirmation",
      confirmation,
      v=>[fields(v,[["range_multiple","振幅倍数",positive],["volume_multiple","量能倍数",positive],["growth","波动增幅",positive],
        ["impulse_atr","确认距离 · ATR",positive],["retreat_atr","回落距离 · ATR",positive],["max_basis","基差上限 · %",{scale:100,min:0,max:100}],
        ["timeout","等待上限 · 秒",first],["hold_secs","持续时间 · 秒",whole],...(p?[["lanes","并行观察数",{...first,max:16}]]:[])])]);
    component(size,"price",names.price,c.price?.kind==="ensemble"?"本机组合 · 按生效日选用":"用历史价格变化估计入场质量",c,"price",price,v=>{
      const modes=[["rolling","滚动评分"]];
      if(source?.prices||v.kind==="ensemble")modes.push(["ensemble","线性与树模型组合"]);
      const line=choice(v,"kind","评分方式",modes,k=>{
        c.price=k==="rolling"?{kind:k,calibration:direction()}:{kind:k,delay_secs:30};refresh("price");
      });
      if(v.kind==="rolling")return [grid(line),...fitFields(v.calibration)];
      return [grid(line,input(v,"delay_secs","数据延迟 · 秒",first)),
        panel("rebase","滚动分位校准","重算相同模型的估值分布，保留模型权重",()=>[windowFields(v.calibration)],!!v.calibration,
          on=>{if(on)v.calibration=windowConfig();else delete v.calibration;})];
    });
    size.append(panel("sizing","仓位调整",c.sizing.length?c.sizing.length+" 条规则":"按评分和信号条件调整基础开仓量",()=>[
      ruleBlock("size","开仓占比",c.sizing,["side","price","mark","atr","reversed",...measures],["fraction","net_bps"]),
      note("fraction 取 0 至 1，默认保留全部。net_bps 为净收益目标，0 表示不启用。")
    ]));
    component(slots.take,"ladder","分级减仓","用推进保护档动作逐步释放仓位",c,"ladder",ladder,d=>{
      const rows=d.levels.map((level,i)=>grid(input(level,0,"第 "+(i+1)+" 档收益"),input(level,1,"累计减仓 · %",percent),
        d.levels.length>1&&button("移除档位",()=>{d.levels.splice(i,1);refresh();},"cmp-delete")));
      return [fields(d,[["buffer","缓冲"],["budget","预算",positive]]),...rows,
        d.levels.length<16&&button("＋ 添加档位",()=>{const [x,y]=d.levels.at(-1);d.levels.push([x+1,(1+y)/2]);refresh();})];
    });
    component(exit,"recovery",names.recovery,c.recovery?clock(c.recovery.fit.window)+" · "+c.recovery.fit.window.months+" 个月":"用已结束持仓学习恢复概率",c,"recovery",
      recovery,risk=>[
        windowFields(risk.fit.window,risk.fit),grid(input(risk,"threshold","浮亏观察线 · %",positive),input(risk,"min_secs","最短持仓 · 秒",whole)),
        note("在检查点读取 failure。持仓结束前，其结果不会用于校准。"),
        p&&panel("cohort","独立训练规则","可用另一组入场条件构建对照样本",()=>[
          ruleBlock("cohort","样本入场规则",p.training_rules,[...inputs,...signals],signals)
        ],!!p.training_rules,on=>{if(on)p.training_rules=structuredClone(s.rules);else delete p.training_rules;})
      ]);
    const path=["now","age","side","period","gain","peak","net","scale","sold","front","step"];
    if(c.recovery)path.push("checkpoint","failure");
    exit.append(panel("protection","持仓保护规则",c.protection.length?c.protection.length+" 条规则":"按净收益、持仓时间或模型估计减仓和平仓",()=>[
      memory(c),ruleBlock("protection","保护动作",c.protection,[...path,...(c.memory||[])],["close","reduce",...(c.ladder?["advance"]:[]),...(c.memory||[])])
    ]));
    ComponentLibrary.index(slots.reuse,c,p);
    metadata(state.profiles?.component_status?.[state.draft?.id],slots.verify);
    sync();
  }
  function status(changed=false){
    if(!editable||!slots.verify)return;
    if(changed){slots.data.replaceChildren();binding();}
    slots.verify.replaceChildren();
    metadata(state.profiles?.component_status?.[state.draft?.id],slots.verify);
  }
  function sync(){
    if(signature()!==layout)return render();
    const locked=!!state.profileBusy||state.readOnly||!state.csrf;
    for(const host of Object.values(slots))host.disabled=locked;
    $("strategy-detail").classList.toggle("cmp-precision",!!p);
    if(p){
      $("paper-symbol").disabled=true;
      txt("strategy-backtest","打开精细回测 ↗");
      $("strategy-backtest").disabled=locked||!state.researchPortal||!state.user?.id;
      const err=issue();
      txt("factor-replay-note",err||(sources().find(s=>s.id===p.dataset)?.training?"公开行情按 K 线近似回放，报告标记精度。":"使用已核验的逐笔行情回放，区间可在回测页调整。"));
    }
  }
  function reuse(pending){
    ui.reuse={...pending};
    ui.expanded.add("reuse");render();
  }
  function realtime(){
    if(!p)return null;
    const source=sources().find(row=>row.id===p.dataset);
    const checked=state.dirty||state.isNew?null:state.profiles?.component_status?.[state.draft?.id];
    const enabled=checked?.realtime??source?.realtime??false;
    return {enabled,context:p.context,reason:enabled?"":checked?.realtime_block||"此数据源缺少实时采样。请选择支持增量行情的数据源。"};
  }
  return {load,apply,sync,validate,status,issue,reuse,precise:()=>!!p,realtime,
    canMatch:()=>compatibleSources().length>0,switchPrecision,leverage};
})();
