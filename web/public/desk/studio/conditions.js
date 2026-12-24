"use strict";

function renderCombinationBlocks(market,signals,risk){
  const model=ruleModel();
  if(decisionEdit&&!isBandProfile(state.draft)){
    const rules=[["long","trend > 0"],["short","trend < 0"]];
    const available=rules.every(([key])=>model.groups[key].mode==="all");
    const missing=rules.filter(([key,formula])=>!model.groups[key].rows.some(r=>r.formula===formula));
    const button=ruleButton(missing.length?"添加多空顺势条件":"已添加多空顺势条件",()=>{
      for(const [key,formula] of missing)model.groups[key].rows.push({formula,weight:1});
      ruleChanged();
    });
    button.id="align-candidate";
    button.disabled=!available||!missing.length;
    signals.append(button,el("p",available?"原始做多信号要求上涨，做空要求下跌。可在下方逐条移除。修正后的开仓方向仍须满足第 2 步权限。":"多空条件组均选择全部满足时，可以一键添加顺势条件。","field-hint"));
  }
  const exits=riskPart("exit",el("p",factorEdit?"每根主周期开始时检查平仓信号。原保护止损继续生效。":"按持仓方向判断额外退出条件，原保护止损继续生效。","form-note"));
  for(const side of ["long","short"]){
    const entry=ruleGroup(side),exit=ruleGroup("exit_"+side);
    entry.dataset.sidePage=exit.dataset.sidePage=side;
    signals.append(entry);exits.append(exit);
  }
  const marketBox=ruleGroup("market");
  const motion=ruleButton("价格异动过滤",()=>{
    moveOwner=model;
    $("move-form").reset();txt("move-error","");
    txt("move-period",model.minutes+" 分钟 · "+(ruleTiming()==="close"?"本根收盘价":"当前采样价")+"相对前一根收盘价的变动。");
    $("move-filter").showModal();
  });
  motion.className="text-link move-button";marketBox.querySelector(":scope > .rule-actions").append(motion);
  market.prepend(marketBox);market.append(eventPanel(model));eventStudyPanel(model);
  if(model.events){
    const filter=ruleBox("事件风险过滤","风险取最高值，超限、来源过期或匹配事件缺少必要数值时暂停开仓。已有仓位继续按退出规则管理。");
    filter.append(numberField(model.events,"halt","风险达到即暂停",1,100,"any"));
    market.append(filter);
  }
  const preview=el("div",undefined,"signal-preview");
  preview.append(el("strong","信号预览"),el("small",QuantDesk.label()+" · 仅检查组合条件"));
  const status=el("p");status.id="entry-preview";status.setAttribute("role","status");preview.append(status);
  signals.append(preview,el("p","多空同时命中时跳过。实际开仓还需通过持仓、事件与执行检查。","field-hint"));
  risk.append(exits);
}
function renderModelInputs(data,market,signals){
  const clock=ruleSelect("条件因子周期",[5,15,30,60].map(n=>[n,n+" 分钟"]),decisionEdit.minutes,value=>{
    decisionEdit.minutes=Number(value);ruleChanged(false,true);
  });
  const band=isBandProfile(state.draft);
  if(!moduleEditorAvailable())data.append(ruleField("条件因子周期",clock),el("p",band?"布林信号沿用保存的触发周期。组合条件按此周期使用已收盘数据。":"本地公式按这个周期取值，多周期评分保留各因子原有设置。","field-hint"));
  market.append(workSection("factors","策略因子 · "+decisionEdit.indicator_library.length+" 个",rulePalette()),el("p",band?"cur 和 prev 分别取最近两根已收盘 K 线。":"cur 为当前采样值，prev 为上一根完成值。原市场综合分可通过 regime_score 参与条件。","field-hint"));
  signals.append(el("p",band?"direction 表示原布林触发方向。组合条件只筛选这个方向，无法反向开仓。":"direction 为原有方向评分达到门槛后的方向，direction_score 为原始综合分。保留原方向条件可以继续要求评分达标。场景方向和风险限制始终生效。","field-hint"));
}
const executionIntegers=new Set(["ema_period","lookback","confirmation_minutes","retest_minutes","loss_limit"]);
const setupVariables=Object.fromEntries("side firm aligned adx vol_ratio atr_pct pullback room votes recent burst rsi_bias".split(" ").map(id=>[id,null]));
const executionDefaults={
  "setup": {
    "ema_period": 20,
    "lookback": 30,
    "primary": "firm * aligned * (adx >= 20) * (vol_ratio >= 1.3) * (atr_pct < 0.34) * MAX(pullback * (room >= 1) * (votes >= 2), recent * (room > 1))",
    "additional": "firm * aligned * (adx >= 20) * (vol_ratio >= 0.8) * (atr_pct < 0.55) * (rsi_bias < 20)",
    "grade": "MIN(1, 0.8 + 0.1 * ((adx >= 25) + (vol_ratio >= 1.5) + burst))"
  },
  "confirmation": {
    "confirmation_minutes": 10,
    "breakout_atr": 0.5,
    "rebound_atr": 0.3,
    "retest_minutes": 15,
    "retest_atr": 0.2,
    "recovery_atr": 0.3
  },
  "lots": {
    "add_scale": 0.5,
    "add_interval_minutes": 60,
    "risk_pct": 6.75,
    "lot_risk_fraction": 0.7,
    "daily_cut_pct": 1.5,
    "daily_lock_pct": 99,
    "loss_limit": 2,
    "loss_scale": 0.75,
    "partial_pct": 0,
    "add_partial_pct": 50,
    "max_hours": 720,
    "add_max_hours": 336
  }
};
const executionLabels={
  setup:"多周期条件",confirmation:"回调确认",lots:"分仓管理",
  ema_period:["趋势 EMA 周期",2,100],lookback:["方向信号有效分钟",1,1440],
  confirmation_minutes:["突破观察分钟",2,120],breakout_atr:["突破区间 · ATR",0,50],
  rebound_atr:["突破反弹 · ATR",0,50],retest_minutes:["回调等待分钟",0,120],
  retest_atr:["回调深度 · ATR",0,50],recovery_atr:["回调反弹 · ATR",0,50],
  add_scale:["加仓系数",.001,1],add_interval_minutes:["最短加仓间隔 · 分钟",0,43200],
  risk_pct:["合计风险预算 %",.001,100],lot_risk_fraction:["单仓预算系数",.001,1],
  daily_cut_pct:["当日亏损暂停 %",.001,100],daily_lock_pct:["当日盈利暂停 %",.001,10000],
  loss_limit:["连亏暂停笔数",1,1000],loss_scale:["连亏后仓位系数",.001,1],
  partial_pct:["首仓激活后减仓 %",0,100],add_partial_pct:["加仓激活后减仓 %",0,100],
  max_hours:["首仓最长持有小时",.01,35040],add_max_hours:["加仓最长持有小时",.01,35040]
};
function executionControl(m,key){
  const cfg=m.execution?.[key],title=executionLabels[key];
  const notes={
    setup:"每根已收盘 5 分钟 K 线按实体方向计算。常规多空信号记入 recent。首仓公式独立触发，可将 recent 设为必要条件。加仓公式只能对已有盈利首仓生效。",
    confirmation:"先检查 1 分钟收盘突破。未确认时等待回调后反弹，超过等待时间放弃。额外加仓信号直接检查持仓条件。",
    lots:"逐笔记录成交、费用和峰值。止损、止盈及收紧公式中的 adds 为开仓序号，首仓为 0。加仓需要首仓盈利。交易所保护单按方向共享，收紧时可能一起平仓。"
  };
  const section=workSection(key,title+" · "+(cfg?"已启用":"未启用"),el("p",notes[key],"field-hint"));
  section.append(ruleButton(cfg?"关闭"+title:"启用"+title,()=>{
    if(cfg){
      delete m.execution[key];
      if(!m.execution.setup&&!m.execution.confirmation)delete m.execution.wick_cooldown_bars;
      if(!Object.keys(m.execution).length)delete m.execution;
    }else{
      m.execution??={};m.execution[key]=cloneRules(executionDefaults[key]);
    }
    work.sections.add(key);ruleChanged();
  }));
  if(!cfg)return section;
  const grid=el("div",undefined,"field-grid");
  for(const k of Object.keys(executionDefaults[key])){
    if(!Array.isArray(executionLabels[k]))continue;
    grid.append(numberField(cfg,k,...executionLabels[k],executionIntegers.has(k)?"1":"any"));
  }
  section.append(grid);
  if(key==="setup"){
    section.append(el("p","firm 为 5 分钟反转，aligned 为 1 小时与 4 小时同向，adx 为小时趋势强度，vol_ratio 为量比，atr_pct 为主周期波动率，pullback 为趋势回调，room 为剩余空间，votes 为 RSI、KDJ、STC 票数，recent 为近期同向信号，burst 为放量突破，rsi_bias 为方向调整后的 RSI 偏离，side 为方向。用乘法组合条件，用 MAX 表示满足其一。","field-hint"));
    for(const [k,label] of [["primary","首仓条件"],["additional","额外加仓条件"],["grade","仓位系数 · 大于 0 且不超过 1"]]){
      const field=el("textarea");field.value=cfg[k];field.rows=3;field.maxLength=300;field.required=true;
      field.dataset.ruleField=k;field.oninput=()=>{cfg[k]=field.value;};
      section.append(ruleField(label,field));
    }
  }
  return section;
}
function renderRules(){
  const m=ruleModel(),r=m.risk;
  const [data,market,signals,risk]=all("[data-factor-step]");
  for(const x of [data,market,signals,risk]){x.replaceChildren();x.hidden=false;}
  renderCombinationBlocks(market,signals,risk);
  if(decisionEdit){
    renderModelInputs(data,market,signals);
    syncWorkTabs();renderRuleFacts();return;
  }
  const fields=el("div",undefined,"field-grid three");
  function choice(title,obj,key,options,convert=String,reload=false){
    const ctrl=ruleSelect(title,options,obj[key]??options[0][0],value=>{
      obj[key]=convert(value);ruleChanged(false,reload||key==="hedge");
      if(key==="trailing"||key==="first"){renderRules();renderRuleFacts();}
    });ctrl.dataset.ruleField=key;return ruleField(title,ctrl);
  }
  const bool=v=>v==="true";
  if(!moduleEditorAvailable())fields.append(choice("主周期",m,"minutes",[5,15,30,60].map(n=>[n,n+" 分钟"]),Number,true));
  fields.append(choice("信号采样",m,"timing",[["intrabar","盘中 · 按采样周期"],["close","收盘确认"]],String,true));
  data.append(fields,el("p","预览使用所选行情平台。保存策略不会更改交易账户的杠杆、保证金或持仓。","form-note"));
  const tip="输入公式或在光标处插入因子。选中文本可替换。支持四则运算、比较、MIN、MAX、ABS 和 IF。";
  const guide=el("details",undefined,"rule-help");
  guide.append(el("summary","公式与取值时点"),el("p",tip+" cur 为信号采样，prev 为最近已收盘主周期，bar 和 hour 为过滤异常影线后的已收盘主周期和小时线。","field-hint"),
    el("p","例如 bar.atr_pct < 0.3 或 IF(hour.atr_value > 30, 0.25, 0.5)。行情预览按所选平台的 K 线计算，回测按所选采样周期聚合。","field-hint"));
  market.append(workSection("factors","策略因子 · "+m.indicator_library.length+" 个",rulePalette(),guide));
  const clean=ruleBox("行情过滤与预热","影线条件成立时只保留该采样的实体，并跳过本周期内后续入场。填 0 可关闭影线过滤。");
  const warm=el("div",undefined,"field-grid");
  warm.append(numberField(m,"warmup","信号预热 · 主周期根数",0,5000),numberField(m,"clean_warmup","过滤预热 · 主周期根数",0,5000));
  clean.append(ruleFormula(r,"wick","异常影线条件 · 偏离率 %","wick"),warm);
  if(!modulesOn()&&(m.execution?.setup||m.execution?.confirmation)){
    const field=el("input"),options=m.execution;
    Object.assign(field,{type:"number",min:0,max:288,step:1,value:options.wick_cooldown_bars??"",placeholder:"沿用历史设置"});
    field.dataset.ruleField="wick_cooldown_bars";
    field.oninput=()=>{
      if(field.value==="")delete options.wick_cooldown_bars;
      else options.wick_cooldown_bars=field.valueAsNumber;
    };
    warm.append(ruleField("影线后额外禁入 · 5 分钟根数",field));
    clean.append(el("p","异常所在主周期内停止入场。额外禁入从异常 5 分钟线收盘算起，取较晚的恢复时间。填 0 取消额外禁入，留空沿用历史设置（回测 2 根，在线 0 根）。","field-hint"));
  }
  data.append(workSection("warmup","高级设置 · 预热与异常影线",clean));
  const timing=ruleBox("触发频率",m.first?"多空同时成立时跳过。首个单向信号在市场过滤和持仓检查前占用本周期机会，下一主周期恢复。":"多空同时成立时跳过。每次有效采样可再次触发。");
  const policy=el("div",undefined,"field-grid three");
  timing.append(choice("同一周期",m,"first",[[true,"仅首个方向信号"],[false,"允许重复触发"]],bool));
  if(!modulesOn())policy.append(choice("反向有仓",m,"hedge",[[true,"允许双向持有"],[false,"跳过新开仓"]],bool));
  policy.append(numberField(m,"max_adds","同向加仓上限 · 在线加仓须启用分仓管理",0,20));
  if(!modulesOn())signals.append(executionControl(m,"setup"),executionControl(m,"confirmation"));
  if(!modulesOn())signals.append(workSection("timing","触发频率 · "+(m.first?"仅首个信号":"允许重复触发"),timing));
  const lots=m.execution?.lots;
  const plan=ruleBox("开仓参数",lots?"分仓预算会进一步限制每笔数量。":"");
  const sizingFields=el("div",undefined,"field-grid");
  if(state.factorPercentageBudget)sizingFields.append(choice("任务额度",m,"percentage_budget",
    [[false,"启动时设置名义上限"],[true,"按账户可用额度动态计算"]],bool,true));
  if(state.sizing.nativeMethod==="ratio"){
    const field=el("input");
    Object.assign(field,{type:"number",min:"0.0000000001",max:"100",step:"any",required:true,value:r.size,placeholder:"输入可开数量占比"});
    field.dataset.ruleField="size";
    field.oninput=()=>{r.size=field.value;};
    sizingFields.append(ruleField("可开数量占比 · %",field));
  }
  plan.append(sizingFields);
  if(state.sizing.nativeMethod==="expression")plan.append(ruleFormula(r,"size","可开数量占比公式 · %","entry"));
  const add=ruleBox("同向加仓","在线加仓需要启用分仓管理。");
  add.append(policy);
  const stops=ruleBox("初始保护","止损距离以开仓价为基准，支持数值或公式。");
  stops.append(ruleFormula(r,"stop_long","多仓止损距离 · %","entry"),
    ruleFormula(r,"stop_short","空仓止损距离 · %","entry"));
  const sizing=el("p",undefined,"form-note");sizing.id="rule-sizing";plan.append(sizing);
  const trail=ruleBox("峰值止盈",lots?"按每笔开仓跟踪净浮盈。激活后首仓减仓 "+lots.partial_pct+"%，加仓减仓 "+lots.add_partial_pct+"%。达到回吐阈值时退出该笔剩余仓位。":"按方向记录扣除费用和资金费后的净浮盈。触发后在下次采样首价平掉该侧。");
  trail.append(choice("跟踪机制",r,"trailing",[[true,"按峰值回吐退出"],[false,"关闭跟踪"]],bool));
  if(r.trailing)trail.append(ruleFormula(r,"activation","激活净浮盈 / 持仓名义价值 · %","held"),
    ruleFormula(r,"giveback","允许回吐峰值 · %","held"));
  const stages=ruleBox("止损收紧与保本",(lots?"每次采样按分仓检查，同向共用最紧的保护线。":"每根主周期开始时检查，多个阶段同时成立时取更紧的保护线。")+"距离填 0 为入场价，负数可锁定部分价差。");
  r.tighten.forEach((stage,i)=>{
    const row=el("div",undefined,"rule-stage");
    row.append(ruleFormula(stage,"when","阶段 "+(i+1)+" · 条件","held"),ruleFormula(stage,"limit","止损距离上限 · %","held"),
      ruleButton("移除",()=>{r.tighten.splice(i,1);ruleChanged();}));stages.append(row);
  });
  stages.append(ruleButton("＋ 添加收紧阶段",()=>{
    if(r.tighten.length===12)return a3Message("最多 12 个阶段。",true);
    r.tighten.push({when:"",limit:"0"});ruleChanged();
  }));
  if(!modulesOn())risk.append(riskPart("size",plan),riskPart("allocation",add,executionControl(m,"lots")),
    riskPart("take",trail),riskPart("stop",stops,stages));
  syncWorkTabs();
  const history=$("factor-history"),months=[];
  for(let i=0;i<48;i++){
    const n=2022*12+11+i,year=Math.floor(n/12),month=n%12+1;
    months.push([year*100+month,year+"-"+String(month).padStart(2,"0")]);
  }
  const options=el("div",undefined,"field-grid three");
  const dates=m.replay;
  function historyField(label,key,items,initial){
    const field=ruleSelect(label,items,dates[key]??initial,value=>{
      Object.assign(dates,{start_month:dates.start_month??202212,end_month:dates.end_month??202611,
        normalized:dates.normalized??false,[key]:key==="normalized"?value==="true":Number(value)});
      ruleChanged(false);
    });
    field.dataset.ruleField=key;
    return ruleField(label,field);
  }
  options.append(historyField("回测开始月 · UTC","start_month",months,202212),historyField("结束月 · 含当月","end_month",months,202611),
    historyField("历史期初权益","normalized",[[false,"配置值 · "+fmt(dates.capital_usdt,4)+" USDT"],[true,"归一化 · 100 USDT"]],false));
  history.replaceChildren(options);
  renderRuleFacts();
}
