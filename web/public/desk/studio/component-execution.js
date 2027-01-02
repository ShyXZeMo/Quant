"use strict";

// Optional market binding for the same factor conditions and rule programs.
// The repository contains generic starter values, never a user's strategy.
const ComponentExecution=(()=>{
  const previousCaps=new WeakMap();
  const integer={integer:true,min:0},positive={min:0},percent={scale:100,min:0,max:100};
  function create(source,base){
    const leverage=base.leverage||1;
    const costs={capital:base.replay?.capital_usdt||100,fee_bps:5,spread_bps:2,slippage_bps:1,maintenance_bps:50};
    return {
      dataset:source.id,auto_update:false,sample_closes:base.timing==="close",max_open_delay_secs:source.interval,price_buffer_bps:0,
      context:{venue:source.venue,contract:source.symbol,interval:source.interval,leverage,cap:100,tick_size:source.tick_size||0.01,lot_size:source.lot_size||0.01},
      costs:{simulation:{...costs},limit_buffer_bps:1,fill_window_secs:15,allow_open_fallback:false},
      allocation:{pilot:50,pilot_risk_share:0.5,pullback:0.01,delay_secs:120,lookback_secs:300,budget:2,risk_pct:2},
      risk:{daily_losses:0,price_pad:0,room_pad:0,stop_atr:2,stop_min:0.01,stop_max:0.04,pilot_buffer:0,add_buffer:0,min_loss_per_unit:0.01,max_basis:0.02,min_stop_gap:0.001,min_atr_gap:0},
      protection:{pilot_bps:30,add_bps:25,deep_bps:20,min_net_bps:3,pilot_net:0,relax_secs:300,added_net:0},
      entry_rules:[],pullback_rules:[],
      reference:{notional:25,accounting:{...costs},leverage,capacity:1,stop_atr:2,take_atr:3,stop_band:[0.01,0.04],take_band:[0.01,0.06],
        cooldown:60,loss_limit:0,require_free:false,memory:[],target:[],candle:[],quote:[{name:"到达目标",when:"side * (quote - target) >= 0",set:{close:"1"}}]}
    };
  }

  function render(ui,slots,p,source,available){
    const {grid,input,toggle,fields,note,panel,ruleBlock,memory}=ui;
    const {context,allocation:a,protection:v,reference:r,risk}=p;
    const {size,allocation,stop,take,exit,performance,data}=slots;
    const costFields=cfg=>fields(cfg,[["capital","初始资金 · USDT",positive],["fee_bps","单边费率 · bp",positive],
      ["spread_bps","完整点差 · bp",positive],["slippage_bps","单边滑点 · bp",positive],["maintenance_bps","维持保证金 · bp",positive]]);
    const featureNames=["side","loss_age_secs","atr",...available,"order.principal","order.equity","order.quote","order.mark","order.lot_size","order.leverage","order.factor"];
    const addKeys=["add_lots","add_multiple","add_scale","deep_lots","add_bps","deep_bps"];
    const bookNames="now age side entry mid quote gain stop risk goal origin atr bias momentum change location activity adx growth dmi channel fee slip carry last_signal trimmed tick period".split(" ");
    const outputs=["target","close","reduce","alarm","guard","scale",...(r.memory||[])];
    function optional(host,id,title,description,owner,key,defaults,body){
      host.append(panel(id,title,description,()=>body(owner[key]),!!owner[key],checked=>{
        if(checked)owner[key]=structuredClone(defaults);else delete owner[key];
      }));
    }
    data.append(panel("costs","首价确认与合约精度","首笔最大延迟 "+p.max_open_delay_secs+" 秒 · 价格步长 "+context.tick_size,()=>[
      grid(input(context,"lot_size","历史每手数量",positive),input(context,"tick_size","历史价格步长",positive),input(p,"max_open_delay_secs","首笔成交最大延迟 · 秒",integer)),
      grid(toggle(p,"sample_closes","评估主周期收盘"),source?.refresh&&toggle(p,"auto_update","后台增量校准")),
      note("历史精度仅用于回放。运行时使用执行账户平台的合约精度。")
    ]));
    const sim=p.costs.simulation;
    slots.cost.append(panel("cost","回测成本","单边费率 "+sim.fee_bps+" bp · 滑点 "+sim.slippage_bps+" bp · 成交窗口 "+p.costs.fill_window_secs+" 秒",()=>[
      costFields(sim),
      grid(input(sim,"latency_secs","委托延迟 · 秒",{...integer,optional:true}),input(p.costs,"limit_buffer_bps","限价缓冲 · bp",positive),input(p.costs,"fill_window_secs","成交窗口 · 秒",integer)),
      toggle(p.costs,"allow_open_fallback","模拟成交不足时允许首价估算"),
      note("逐笔或 K 线撮合在回测和模拟时选择。交易所账户按实际回执结算。")
    ]));
    const principal=a.principal;
    function capMode(mode){
      if(mode==="none"){
        if(context.cap>0)previousCaps.set(context,context.cap);
        context.cap=0;
      }else if(!context.cap)context.cap=previousCaps.get(context)??null;
    }
    size.append(panel("principal","按本金等比例开仓",principal?QuantPrincipal.label(p):"按分配本金缩放整批手数，可独立设置预算、保护净额和名义上限",()=>{
      const preview=note("");
      function update(){
        const q=QuantPrincipal.quote(p,sim.capital);
        preview.textContent=q.error||"以 "+sim.capital+" USDT 回测 · "+q.summary;
        preview.classList.toggle("cmp-warn",!!q.error);
      }
      update();
      return [
        grid(input(principal,"base_usdt","基准本金 · USDT",{min:1e-8,max:1e12,after:update}),
          ui.choice(principal,"rounding","手数取整",[["exact","精确等比（本金为整数倍）"],["down","按实际手数向下取整"]],update),
          ui.choice(principal,"notional","名义上限方式",[["fixed","保留固定金额"],["scaled","随分配本金等比"],["none","不设策略名义上限"]],mode=>{
            capMode(mode);ui.refresh("principal");
          })),
        grid(toggle(principal,"scale_budget","风险金额上限同比变化",update),toggle(principal,"scale_targets","保护净额同比变化",update)),
        preview,note("首仓、追加和减仓按基准策略的手数换算。分配本金在每次启动时确定，持仓期间不跟随钱包余额变动。"),
        principal.notional==="none"&&note("当前不设固定名义上限。下单仍受风险预算、可用保证金和交易所限制。",true)
      ];
    },!!principal,on=>{
      if(on)a.principal=QuantPrincipal.defaults(p);
      else{delete a.principal;capMode("fixed");}
    }));
    size.append(panel("limits","开仓与风险预算",QuantPrincipal.label(p)+" · 单笔风险 "+a.risk_pct+"%",()=>[
      grid(principal?.notional!=="none"&&input(context,"cap",principal?.notional==="scaled"?"基准名义上限 · USDT":"名义上限 · USDT",{min:1e-8}),input(a,"pilot","首仓占比 · %",positive)),
      fields(a,[["pilot_risk_share","首仓风险占比 · %",percent],["risk_pct","单笔风险 · %",{min:0,max:100}],["budget","风险金额上限 · USDT",positive]]),
      ruleBlock("plan","首仓条件",p.entry_rules,featureNames,["plan_share","pilot_lots","pullback","pilot_bps",...addKeys],true)
    ]));
    allocation.append(panel("layers","分批追加",a.deep_pullback?"两次回踩":"一次回踩",()=>[
      fields(a,[["pullback","首次回踩 · %",percent],["deep_pullback","二次回踩 · %",{...percent,optional:true,help:"留空关闭"}],
        ["delay_secs","等待 · 秒",integer],["lookback_secs","回看 · 秒",integer]]),
      ruleBlock("pullback","追加条件",p.pullback_rules,[...featureNames,...p.entry_rules.map(x=>x.tag),"adverse_bps"],addKeys,true)
    ]));
    stop.append(panel("distance","止损与余量","按初始价格和波动范围计算保护距离",()=>[
      fields(risk,[["stop_atr","ATR 倍数",positive],["stop_min","最小距离 · %",percent],["stop_max","最大距离 · %",percent],
        ["price_pad","价格缓冲 · %",percent],["room_pad","保证金余量 · %",percent],["pilot_buffer","首仓缓冲 · %",percent],
        ["add_buffer","追加缓冲 · %",percent],["min_loss_per_unit","最小单位损失",positive],["max_basis","最大基差 · %",percent],
        ["min_stop_gap","最小止损间距 · %",percent],["min_atr_gap","最小间距 · ATR",positive]])
    ]));
    performance.append(panel("loss-limit","日内保护","按当日已结算的亏损次数判断",()=>[grid(input(risk,"daily_losses","单日亏损限制 · 次",integer))]));
    take.append(panel("net-target","分仓净收益保护","已扣除手续费、点差和资金费",()=>[
      fields(v,[["pilot_bps","首仓目标 · bp",positive],["add_bps","首次追加 · bp",positive],["deep_bps","二次追加 · bp",positive],
        ["min_net_bps","最低净收益 · bp",positive],["pilot_net","首仓净额 · USDT",positive],["added_net","追加后净额 · USDT",positive],["relax_secs","放宽时间 · 秒",integer]])
    ]));
    optional(take,"defer","延后退出","以收益区间和最长持仓时间控制",v,"defer",
      {lower_bps:-10,upper_bps:10,target_bps:20,adverse_bps:30,max_secs:600},d=>[
        fields(d,[["lower_bps","下界 · bp"],["upper_bps","上界 · bp"],["target_bps","目标 · bp",positive],["adverse_bps","逆向限制 · bp",positive],["max_secs","最长等待 · 秒",integer]])]);
    optional(take,"extension","保留尾仓","按波动、持仓时间和回吐条件处理",p,"extension",
      {volatility:1,minimum_secs:1800,fraction:0.2,lock:0.2,maximum_lock:0.5,buffer_bps:1,giveback:1,expiry_secs:3600},d=>[
        fields(d,[["volatility","波动门槛 · %",positive],["minimum_secs","最短持仓 · 秒",integer],["fraction","尾仓占比 · %",percent],["lock","锁定比例 · %",percent],
          ["maximum_lock","最大锁定 · %",percent],["buffer_bps","成本缓冲 · bp",positive],["giveback","回吐限制",positive],["expiry_secs","到期 · 秒",integer]])]);
    exit.append(panel("reference","持仓参照","为退出与风险评估跟踪独立的价格路径",()=>[
      fields(r,[["notional","参照名义金额 · USDT",positive],["leverage","参照杠杆",integer],["capacity","可用比例 · %",percent],
        ["stop_atr","止损 ATR",positive],["take_atr","目标 ATR",positive],["cooldown","间隔 · 秒",integer],["loss_limit","连续亏损限制",integer]]),
      grid(input(r.stop_band,0,"止损下界 · %",percent),input(r.stop_band,1,"止损上界 · %",percent),
        input(r.take_band,0,"目标下界 · %",percent),input(r.take_band,1,"目标上界 · %",percent),toggle(r,"require_free","要求参照仓位空闲")),
      costFields(r.accounting),
      grid(input(p,"price_buffer_bps","估价缓冲 · bp",positive),memory(r)),
      ...[["target","基础目标"],["candle","周期收盘"],["quote","每次报价"]].map(([k,title])=>ruleBlock("reference-"+k,title,r[k],[...bookNames,...outputs],outputs))
    ]));
  }
  return {create,render};
})();
