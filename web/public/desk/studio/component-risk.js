"use strict";

// Optional controls write the same rules used for validation, historical
// runs and task snapshots. Absence means the existing engine default.
const RiskComponents=(()=>{
  const positive={min:1e-8},pct={...positive,max:100},seconds={min:1,max:4294967295,integer:true};
  function stageConflict(m){
    if(m.allocation||m.reductions?.length)return "请先移除独立的回踩追加和条件减仓，再切换到联动分仓。";
    if(m.execution?.lots)return "请先关闭逐笔分仓管理，再切换到联动分仓。";
    return "";
  }
  function issues(m,linked){
    const out=[],a=m.allocation,r=m.risk;
    if(a&&a.deep_pullback_pct!=null&&!(a.deep_pullback_pct>a.pullback_pct))out.push("第二档回踩须大于第一档。");
    if(a&&(m.max_adds!==(a.deep_pullback_pct==null?1:2)))out.push("追加上限须与回踩档数相同。");
    if(m.execution?.lots&&(a||m.reductions?.length))out.push("逐笔分仓管理与独立回踩追加、条件减仓不能同时启用。");
    if(linked)return out;
    if(r.take_roe_pct!=null&&(r.take_long!=null||r.take_short!=null))out.push("方向止盈与保证金收益率止盈只能选择一项。");
    if(r.trailing_points_pct!=null&&r.trailing)out.push("固定距离跟踪与峰值回吐不能同时启用。");
    if(!m.hedge&&r.long_share_pct!=null)out.push("多空预算比例需要双向持仓。");
    return out;
  }
  // The budget card is shared by every execution route. The linked plan
  // keeps its own sharing policy and the basic plan keeps its native draft.
  function position(ui,host,m,precise){
    if(modulesOn()&&!portableStage())return;
    const {node,button,refresh}=ui,linked=modulesOn();
    const dual=linked?$("stage-hedge").value==="dual":!!m.hedge;
    const mode=node("section","cmp-card cmp-mode"),group=node("div","cmp-mode-options");
    group.setAttribute("role","group");group.setAttribute("aria-label","持仓模式");
    const fixed=linked?$("stage-sharing").value==="split":!precise&&m.risk.long_share_pct!=null;
    for(const [value,title,detail] of [
      [false,"单向持仓","同一时间只持有一个方向"],
      [true,"双向持仓",fixed?"多空按设定比例分配预算":"先触发先占用，多空共享剩余额度"]
    ]){
      const pick=button("",()=>{
        if(value===dual)return;
        if(linked)$("stage-hedge").value=value?"dual":"single";
        else m.hedge=value;
        refresh();
        $("cmp-position")?.querySelector('[aria-pressed="true"]')?.focus({preventScroll:true});
      },"cmp-mode-choice");
      pick.dataset.mode=value?"dual":"single";
      pick.setAttribute("aria-pressed",String(value===dual));
      pick.append(node("strong",null,title),node("small",null,detail));group.append(pick);
    }
    mode.id="cmp-position";
    mode.append(node("strong",null,"持仓模式"),group);host.append(mode);
  }
  function render(ui,slots,m){
    const {panel,grid,button,choice,input,toggle,refresh,note}=ui,r=m.risk;
    const staged=modulesOn(),lots=m.execution?.lots;
    function optional(host,key,title,hint,owner,initial,children){
      const yes=owner[key]!=null;
      host.append(panel(key,title,yes?String(owner[key])+hint[0]:hint[1],children,yes,on=>{
        if(on)owner[key]=initial;else delete owner[key];
      }));
    }
    optional(slots.entry,"confirm_samples","连续采样确认",[" 次","默认 1 次"],m,2,()=>[
      grid(input(m,"confirm_samples","连续有效采样次数",{min:1,max:1000,integer:true}))
    ]);
    const sim=m.replay;
    slots.cost.append(panel("cost","回测成本","单边费率 "+sim.fee_per_side_pct+"% · 滑点 "+sim.slippage_per_side_pct+"%",()=>[
      grid(...[["fee_per_side_pct","单边手续费"],["slippage_per_side_pct","单边滑点"],["spread_full_pct","完整点差"],["maintenance_pct","维持保证金率"]]
        .map(([key,name])=>input(sim,key,name+" · %",{min:0,max:100}))),
      note("区间和历史权益在回测页选择。资金设置不会变更交易账户。")
    ]));
    slots.performance.append(panel("pause","开仓暂停与冷却",r.daily_loss_pct||r.loss_limit||r.cooldown_secs?"已设置":"未设置",()=>[
      grid(input(r,"daily_loss_pct","当日亏损暂停 · %",{...pct,optional:true}),
        input(r,"loss_limit","连续亏损暂停 · 笔",{...seconds,optional:true}),
        input(r,"cooldown_secs","平仓后同向冷却 · 秒",{...seconds,min:0,optional:true})),
      note("留空关闭相应限制。暂停只限制新开仓。")
    ]));
    optional(slots.exit,"max_holding_secs","最长持仓时间",[" 秒","到期退出该方向"],r,86400,()=>[
      grid(input(r,"max_holding_secs","持仓时限 · 秒",seconds))
    ]);
    if(staged)return;
    optional(slots.size,"max_notional_usdt","总名义金额上限",[" USDT","限制策略可用的合约名义金额"],r,100,()=>[
      grid(input(r,"max_notional_usdt","名义上限 · USDT",{...positive,max:1e12}))
    ]);
    if(m.hedge||r.long_share_pct!=null)optional(slots.size,"long_share_pct","多空预算分配",["% 多仓","双向共用预算，可按比例分开"],r,50,()=>[
      grid(input(r,"long_share_pct","多仓占比 · %",{min:1,max:99})),note("其余预算分配给空仓。")
    ]);
    optional(slots.stop,"breakeven_pct","保本触发",["%","达到有利变动幅度后保护入场价"],r,1,()=>[
      grid(input(r,"breakeven_pct","有利变动 · %",pct))
    ]);
    if(!r.trailing)optional(slots.take,"trailing_points_pct","固定距离跟踪",["%","按有利方向移动保护线"],r,1,()=>[
      grid(input(r,"trailing_points_pct","跟踪距离 · %",pct))
    ]);
    const roe=r.take_roe_pct!=null,target=roe||r.take_long!=null||r.take_short!=null;
    slots.take.append(panel("take-target","目标止盈",roe?"保证金收益率 "+r.take_roe_pct+"%":target?"按方向设置距离":"按价格距离或保证金收益率",()=>{
      const setting={type:roe?"roe":"distance"};
      return [grid(choice(setting,"type","目标类型",[["distance","方向止盈距离"],["roe","保证金收益率"]],key=>{
        if(key==="roe"){
          delete r.take_long;delete r.take_short;r.take_roe_pct=10;
        }else{
          r.take_long=r.take_short=String(r.take_roe_pct/m.leverage);delete r.take_roe_pct;
        }
        refresh("take-target");
      }),roe&&input(r,"take_roe_pct","收益率 · %",positive)),
      roe?note("价格距离为目标收益率除以当前杠杆。"):grid(...["long","short"].map(side=>{
        const key="take_"+side,caption=side==="long"?"多仓":"空仓";
        return panel(key,caption,r[key]==null?"未设置":r[key]+"%",()=>[
          ruleFormula(r,key,caption+"止盈距离 · %","entry")
        ],r[key]!=null,on=>{if(on)r[key]="2";else delete r[key];});
      }))];
    },target,on=>{
      if(on){r.take_long=r.take_short="2";}
      else{delete r.take_long;delete r.take_short;delete r.take_roe_pct;}
    }));
    slots.exit.append(panel("opposite","反向信号退出",r.exit_on_opposite?"已启用":"未启用",()=>[
      toggle(r,"exit_on_opposite","收到反向信号时平掉原方向")
    ]));
    if(lots)return;
    const a=m.allocation,twice=a?.deep_pullback_pct!=null;
    if(!m.execution?.setup||a)slots.allocation.append(panel("pullback","预留回踩追加",a?"首仓 "+a.pilot_pct+"% · "+(twice?"两档":"一档"):"预留部分预算，按回踩距离分批追加",()=>[
      grid(input(a,"pilot_pct","首仓 · %",{...pct,max:99.99999999}),
        input(a,"reserve_risk_usdt","风险上限 · USDT",{...positive,max:1e12}),
        input(a,"add_delay_secs","最短追加间隔 · 秒",seconds)),
      grid(input(a,"pullback_pct","首次回踩 · %",pct),
        twice&&input(a,"deep_pullback_pct","第二次回踩 · %",pct),
        button(twice?"移除第二档":"＋ 添加第二档",()=>{
          if(twice)delete a.deep_pullback_pct;
          else a.deep_pullback_pct=Math.min(100,2*a.pullback_pct);
          m.max_adds=twice?1:2;refresh("pullback");
        }))
    ],!!a,on=>{
      if(on){
        m.allocation=ModuleTemplates.defaults.allocation();
        m.max_adds=1;
      }else{delete m.allocation;m.max_adds=0;}
    }));
    const list=m.reductions||[];
    slots.exit.append(panel("reductions","条件减仓",list.length?list.length+" 个阶段":"按条件分批减少剩余持仓",()=>[
      ...list.flatMap((row,i)=>[
        ruleFormula(row,"when","减仓 "+(i+1)+" · 条件","held"),
        grid(input(row,"pct","剩余仓位减仓比例 · %",pct),
          button("移除本阶段",()=>{
            list.splice(i,1);if(!list.length)delete m.reductions;refresh("reductions");
          },"cmp-delete"))
      ]),
      list.length<12&&button("＋ 添加减仓阶段",()=>{
        list.push({when:"gain > "+(list.length+1),pct:25});m.reductions=list;refresh("reductions");
      })
    ]));
  }
  return {position,render,issues,stageConflict};
})();
