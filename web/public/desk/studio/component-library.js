"use strict";

// Apply a single module to a detached proposal. Preview, dependency checks
// and commit share one implementation. No template identifier is persisted.
const ComponentLibrary=(()=>{
  const steps=[
    ["reference","行情 · 参照合约","reference-market"],
    ["basis","行情 · 基差分位","basis"],
    ["direction","入场 · 方向校准","direction"],
    ["rules","入场 · 信号调整与回踩","routing"],
    ["confirmation","入场 · 异常波动确认","confirmation"],
    ["price","仓位 · 价格评分","price"],
    ["sizing","仓位 · 仓位调整","sizing"],
    ["ladder","止盈 · 分级减仓","ladder"],
    ["recovery","退出 · 持仓恢复","recovery"],
    ["protection","退出 · 保护、变量与所需档位","protection"]
  ];
  const screenKeys=new Set(["reference","basis","direction","rules"]);
  const owner=(c,key)=>screenKeys.has(key)?c?.screen:c;
  function configured(c,key){
    const value=owner(c,key)?.[key];
    return Array.isArray(value)?value.length>0:!!value;
  }
  const runtime={
    principal:{title:"仓位 · 按本金等比例开仓",target:"principal",keys:[]},
    signalClock:{title:"信号 · 实时参照与退出",target:"reference",keys:["reference","sample_closes","max_open_delay_secs","price_buffer_bps","extension","training_rules"]},
    matching:{title:"撮合 · 分仓与净收益保护",target:"limits",keys:["allocation","risk","protection","costs","entry_rules","pullback_rules"]},
    fineStop:{title:"止损 · 波动范围与余量",target:"distance",keys:["risk"]},
    fineTake:{title:"止盈 · 分仓净收益保护",target:"net-target",keys:["protection"]},
    fineCosts:{title:"回测 · 逐笔成交与成本",target:"cost",keys:["costs"]},
    execution:{title:"撮合 · 数据源与执行参数",target:"costs"}
  };
  const caption=key=>runtime[key]?.title||steps.find(([k])=>k===key)?.[1]||"精细分仓";
  function copyRuntime(stage,source,current){
    const preset=source.projection;
    if(stage==="execution")return {...structuredClone(preset),auto_update:false};
    if(!runtime[stage])return structuredClone(current);
    const m=preset.context;
    let result=structuredClone(current);
    if(!result){
      const dataset=state.profiles.component_sources?.find(v=>v.id===preset.dataset);
      if(!dataset)throw Error("当前工作区没有匹配的逐笔数据源。");
      result=ComponentExecution.create({...dataset,lot_size:m.lot_size,tick_size:m.tick_size},factorEdit);
    }
    const own=result.context;
    // Stage parameters use the recipient's market. Native lot counts
    // remain explicit and the normal compiler validates the new unit grid.
    if(own.contract!==m.contract)
      throw Error("合约不同，请先核对目标合约。");
    for(const key of runtime[stage].keys){
      if(preset[key]===undefined)delete result[key];
      else result[key]=structuredClone(preset[key]);
    }
    if(stage==="matching")own.cap=m.cap;
    if(stage==="principal"){
      result.allocation.principal=structuredClone(preset.allocation.principal);
      own.cap=m.cap;
    }
    return result;
  }
  const uses=(rows,pattern)=>(rows||[]).some(r=>[r.when,...Object.values(r.set||{}),...Object.values(r.compute||{})].some(v=>pattern.test(String(v))));
  // The same input catalogue powers the copy preview, dependency traversal
  // and local validation. Never read names or descriptions as expressions.
  function requires(key,c,p){
    const keys=[];
    const screen=rows=>{
      if(uses(rows,/\brank\b/i))keys.push("direction");
      if(uses(rows,/\bpercentile\b/i))keys.push("basis");
      if(uses(rows,/\b(reference_return|relative_return)\b/i))keys.push("reference");
    };
    const sizing=rows=>{
      screen(rows);
      if(uses(rows,/\bscore\b/i))keys.push("price");
    };
    if(key==="basis")keys.push("reference");
    if(key==="rules")screen(c.screen?.rules);
    if(key==="sizing")sizing(c.sizing);
    if(key==="protection"){
      if(c.protection?.some(r=>Object.hasOwn(r.set,"advance")))keys.push("ladder");
      for(const name of ["checkpoint","failure"]){
        if(!c.memory?.some(k=>k.toLowerCase()===name)&&uses(c.protection,new RegExp("\\b"+name+"\\b","i")))keys.push("recovery");
      }
    }
    if(key==="recovery"&&p)screen(p.training_rules);
    if(p&&(key==="execution"||key==="signalClock")){
      if(p.training_rules)keys.push("recovery");
      screen(p.training_rules);
    }
    if(p&&(key==="execution"||key==="matching")){
      sizing(p.entry_rules);sizing(p.pullback_rules);
    }
    return [...new Set(keys)];
  }
  function mix(c,p,source,stage){
    const draft=source.components||{},next=structuredClone(c);
    const projection=copyRuntime(stage,source,p);
    const chosen=new Set(stage==="all"?steps.map(([k])=>k).filter(k=>configured(draft,k)):[stage]);
    const seen=new Set(),added=[];
    function copy(key){
      if(seen.has(key))return;
      seen.add(key);
      const explicit=chosen.has(key);
      if(!runtime[key]){
        if(!configured(draft,key))throw Error("模块缺少"+caption(key)+"。");
        const value=owner(draft,key)[key];
        if(!explicit&&configured(next,key)){
          if(!RecipeLibrary.same(owner(next,key)[key],value))
            throw Error("当前「"+caption(key)+"」与模板不同。请先单独应用该组件，或保留原配置。");
          // An existing recovery model retains its own sample selection.
          if(key==="recovery")return;
        }else{
          owner(next,key)[key]=structuredClone(value);
          if(key==="protection")next.memory=structuredClone(draft.memory||[]);
          if(key==="recovery"&&projection){
            if(source.projection?.training_rules)projection.training_rules=structuredClone(source.projection.training_rules);
            else delete projection.training_rules;
          }
          if(!explicit)added.push(caption(key).split(" · ").at(-1));
        }
      }
      for(const dep of requires(key,draft,projection))copy(dep);
    }
    chosen.forEach(copy);
    return {next,projection,added};
  }
  function showStage(id){
    const card=$("cmp-"+id);
    if(!card)return;
    revealWorkField(card);
    setStrategyStep(Number(card.closest(".strategy-step").id.split("-").at(-1)));
    const control=card.querySelector(".cmp-top .cmp-open")||card.querySelector(".cmp-switch");
    if(control?.classList.contains("cmp-open")&&control.getAttribute("aria-expanded")==="false")control.click();
    control?.focus({preventScroll:true});
    card.scrollIntoView({block:"start"});
  }
  // Precision sampling adds constraints that depend on compiled indicators,
  // periods and event inputs. Validate the detached proposal once on copy.
  async function checkProjection(out,button){
    button.disabled=true;button.textContent="核对中…";
    try{
      const checked=await QuantDesk.read("profiles/normalize",out);
      if(!RecipeLibrary.same(out,checked))return "核对后的配置有变化，请先检查原草稿。";
    }catch(e){
      return e.message||"无法读取策略核对结果，请重试。";
    }finally{
      button.disabled=false;button.textContent="应用到草稿";
    }
  }
  function items(view,p){
    const modules=new Map();
    function add(item){
      const id=item.stage;
      const title=id.startsWith("part-")?RecipeLibrary.names[id.slice(5)]:id==="all"?"组合 · 全部已启用组件":caption(id);
      if(!modules.has(id))modules.set(id,{title,items:[]});
      modules.get(id).items.push(item);
    }
    if(view==="standard"){
      const source=state.profiles.component_sources?.find(v=>v.id===p?.dataset);
      ModuleTemplates.standard(factorEdit,p,source).forEach(add);
    }else{
      // Local variants are available only on the explicit second tab.
      for(const profile of profileChoices(state.profiles)){
        if(!state.isNew&&profile.id===state.draft?.id)continue;
        const components=steps.filter(([key])=>configured(profile.components,key));
        for(const [stage] of components)add({stage,profile});
        if(components.length>1)add({stage:"all",profile});
        if(!factorEdit)continue;
        if(!modulesOn()&&profile.projection?.context.contract===factorEdit.contract){
          for(const stage of ["signalClock","matching","execution"])add({stage,profile});
          if(profile.projection.allocation.principal)add({stage:"principal",profile});
        }
        for(const [stage] of RecipeLibrary.entries(profile))add({stage,profile});
      }
    }
    const order=["数据","行情","入场","信号","仓位","追加","止损","止盈","退出","风控","回测","撮合","联动分仓","组合"];
    const priority=m=>order.indexOf(m.title.split(" · ")[0]);
    return new Map([...modules].sort(([,a],[,b])=>priority(a)-priority(b)));
  }
  function propose(before,c,p,profile,pending){
    const {stage,mode}=pending;
    if(stage.startsWith("part-")){
      const key=stage.slice(5);
      const {out,added}=RecipeLibrary.mix(before,profile,key,mode);
      return {out,key,extra:added?" · 添加 "+added+" 个指标":""};
    }
    const {next,projection,added}=mix(c,p,profile,stage);
    const out={...before,components:next};
    if(projection){
      out.projection=projection;
      out.rules={...before.rules,leverage:projection.context.leverage};
    }
    const target=runtime[stage]?.target||steps.find(([k])=>k===stage)?.[2];
    return {out,target,extra:added.length?" · 同时添加 "+added.join("、"):""};
  }
  function help(stage,hideMode){
    if(stage==="principal")return "复制等比方式、基准本金和名义上限，沿用当前策略的风险金额、保护净额与信号。";
    if(stage==="execution")return "替换逐笔数据源、参照和撮合配置，关闭后台更新。";
    if(stage==="matching")return "替换分批预算、保护与成本。先核对金额和手数。";
    if(stage==="signalClock")return "应用参照持仓与退出规则，保留分批和预算。";
    if(stage==="part-linked")return "替换执行、预算和持仓方式，保留合约、杠杆与保证金模式。";
    if(stage==="all")return "只替换已列出的组件，保留其他规则与撮合配置。";
    if(!hideMode)return "自动合并依赖指标。可替换、同时满足或任一满足。";
    return "仅修改当前草稿，保存前可撤销。";
  }
  function render(ui,slot,c,p,adopt){
    if(!state.profiles)return;
    const {panel,button,node}=ui;
    const pending=ui.reuse??={view:"standard",stage:"",variant:"0",mode:"replace"};
    const route=p?"精细分仓":modulesOn()?"联动分仓":"基础执行";
    slot.append(panel("reuse","模块模板",route,()=>{
      const preview=profile=>{
        const before=readDraft();
        return workDiff(before,propose(before,c,p,profile,pending).out,true);
      };
      const apply=button("应用到草稿",async()=>{
        const status=()=>$("cmp-reuse").querySelector(".cmp-reused");
        try{
          if(state.profileBusy||state.profileConflict||state.readOnly)return;
          const before=readDraft(),dirty=state.dirty,original=state.modelSource;
          const {out,key,target,extra}=propose(before,c,p,picker.selected().profile,pending);
          const stage=pending.stage;
          if(out.projection){
            const request=JSON.stringify(pending);
            const problem=await checkProjection(out,apply);
            if(!apply.isConnected||state.profileBusy||state.profileConflict||state.readOnly||request!==JSON.stringify(pending))return;
            if(!RecipeLibrary.same(readDraft(),before))throw Error("核对时草稿已修改，请重新应用。");
            if(problem){
              status().dataset.error="true";
              status().replaceChildren(node("span",null,"未应用 · "+problem),
                button("查看撮合设置",()=>showStage(key==="clock"?"costs":"binding")));
              return;
            }
          }
          function reset(draft,changed){
            editProfile(draft,state.isNew);state.dirty=changed;state.modelSource=original;
            StrategyComponents.reuse(pending);formControls();
          }
          let undo,view;
          if(key){
            reset(out,true);
            undo=()=>reset(before,dirty);
            view=()=>RecipeLibrary.show(key);
          }else{
            if(target)ui.expanded.add(target);
            adopt(out.components,out.projection||null);ui.refresh("reuse");
            undo=()=>{adopt(c,p);ui.refresh("reuse");state.dirty=dirty;formControls();};
            if(target&&$("cmp-"+target))view=()=>showStage(target);
          }
          const done=status(),after=readDraft();
          const title=key?RecipeLibrary.names[key]:stage==="all"?"全部已启用组件":caption(stage);
          done.append(node("span",null,"已应用到草稿 · "+title+extra));
          if(view)done.append(button("查看配置",view));
          done.append(button("撤销应用",()=>{
            if(!RecipeLibrary.same(readDraft(),after)){
              done.textContent="应用后草稿已修改，已保留最新修改。";return;
            }
            undo();
          }));
        }catch(e){
          const done=status();
          done.replaceChildren(node("span",null,e.message));done.dataset.error="true";
          if(e.part)done.append(button("前往调整",()=>RecipeLibrary.show(e.part)));
        }
      },"button primary");
      const picker=ModuleTemplates.picker(ui,pending,{items:view=>items(view,p),preview,help},apply);
      return picker.nodes;
    },true,null,{lazy:true,open:"选择模板"}));
  }
  function index(slot,c,p){
    const bar=slot.querySelector(".cmp-top");
    if(!bar||!factorEdit)return;
    const field=el("select",undefined,"cmp-jump");
    field.setAttribute("aria-label","跳转到配置模块");field.dataset.editorOnly="true";
    field.add(new Option("定位模块…",""));
    const current=RecipeLibrary.entries({rules:factorEdit,performance_risk:state.draft.performance_risk,
      projection:p,execution_modules:modulesOn()?{}:null});
    const group=(label,options)=>{
      if(!options.length)return;
      const menu=el("optgroup");menu.label=label;
      for(const [id,title] of options)menu.append(new Option(title,id));
      field.append(menu);
    };
    const cards=steps.filter(([, ,id])=>$("cmp-"+id));
    group("当前配置",current);
    const advanced=[["binding","数据 · 逐笔行情"],["costs","数据 · 采样与精度"],["position","仓位 · 持仓模式"],
      ["principal","仓位 · 按本金等比例开仓"],["limits","仓位 · 开仓与风险预算"],["layers","追加 · 分批追加"],["distance","止损 · 止损与余量"],
      ["net-target","止盈 · 分仓净收益保护"],["reference","退出 · 持仓参照"],["loss-limit","风控 · 日内保护"],["cost","回测 · 成本"]];
    group("执行参数",advanced.filter(([id])=>$("cmp-"+id)&&!(id==="cost"&&!p)));
    group("已启用的组件",cards.filter(([key])=>configured(c,key)).map(([,title,id])=>[id,title]));
    group("可选组件",cards.filter(([key])=>!configured(c,key)).map(([,title,id])=>[id,title]));
    field.onchange=()=>{
      const key=field.value;field.value="";
      if(key.startsWith("part-"))RecipeLibrary.show(key.slice(5));
      else if(key)showStage(key);
    };
    bar.insertBefore(field,bar.lastElementChild);
  }
  function missing(c,p){
    for(const [key] of steps.concat([["execution"]])){
      if(key!=="execution"&&!configured(c,key))continue;
      for(const dep of requires(key,c,p)){
        if(!configured(c,dep))return "「"+caption(key)+"」需要先添加「"+caption(dep)+"」。";
      }
    }
    return null;
  }
  return {render,missing,index};
})();
