"use strict";

// Copy a stage by value. Neither the source strategy nor an account is
// changed. Data bindings and execution assumptions require a separate choice.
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
    signalClock:{title:"信号 · 实时参照与退出",target:"reference",keys:["reference","sample_closes","max_open_delay_secs","price_buffer_bps","extension","training_rules"]},
    matching:{title:"撮合 · 分仓与净收益保护",target:"costs",keys:["allocation","risk","protection","costs","entry_rules","pullback_rules"]},
    execution:{title:"撮合 · 数据源与执行参数",target:"costs"}
  };
  const caption=key=>runtime[key]?.title||steps.find(([k])=>k===key)?.[1]||"精细撮合";
  function copyRuntime(stage,source,current){
    const preset=source.projection;
    if(stage==="execution")return {...structuredClone(preset),auto_update:false};
    if(!runtime[stage])return structuredClone(current);
    const m=preset.context;
    let result=structuredClone(current);
    if(!result){
      const dataset=state.profiles.component_sources?.find(v=>v.id===preset.dataset);
      if(!dataset)throw Error("当前工作区没有来源策略的数据源。");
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
    return result;
  }
  const uses=(rows,pattern)=>(rows||[]).some(r=>[r.when,...Object.values(r.set)].some(v=>pattern.test(String(v))));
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
        if(!configured(draft,key))throw Error("来源缺少"+caption(key)+"。");
        const value=owner(draft,key)[key];
        if(!explicit&&configured(next,key)){
          if(!RecipeLibrary.same(owner(next,key)[key],value))
            throw Error("当前「"+caption(key)+"」与来源不同。请先单独复用该组件，或保留原配置。");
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
      button.disabled=false;button.textContent="复制到草稿";
    }
  }
  function render(ui,slot,c,p,adopt){
    if(!state.profiles)return;
    const profiles=profileChoices(state.profiles);
    const known=new Map(profiles.map(v=>[v.id,v]));
    const presets=(state.moduleTemplates||[]).filter(v=>{
      const local=known.get(v.id);
      return !local||!sameProfileVersion(local,v);
    }).map(v=>({...v,sourceKey:"builtin/"+v.id}));
    const donors=[...profiles.filter(v=>state.isNew||v.id!==state.draft?.id),...presets]
      .filter(v=>factorEdit&&v.rules||v.components&&steps.some(([k])=>configured(v.components,k)));
    const idOf=d=>d.sourceKey||d.id;
    if(!donors.length)return;
    const {choice,panel,button,note,node}=ui;
    const pending=ui.reuse??={from:idOf(donors[0]),stage:"",mode:"replace"};
    if(!donors.some(d=>idOf(d)===pending.from))pending.from=idOf(donors[0]);
    slot.append(panel("reuse","复用策略组件",donors.length+" 个来源 · 仅修改当前草稿",()=>{
      const source=()=>donors.find(d=>idOf(d)===pending.from);
      const group=node("div","cmp-reuse"),hint=note(""),apply=button("复制到草稿",async()=>{
        try{
          if(state.profileBusy||state.profileConflict||state.readOnly)return;
          const stage=pending.stage,src=source(),dirty=state.dirty;
          const snapshot=()=>JSON.stringify(readDraft());
          let undo,view,title,extra="";
          if(stage.startsWith("part-")){
            const key=stage.slice(5),before=readDraft(),original=state.modelSource;
            const {out,added}=RecipeLibrary.mix(before,src,key,pending.mode);
            if(out.projection){
              const request=JSON.stringify(pending);
              const problem=await checkProjection(out,apply);
              if(!apply.isConnected||state.profileBusy||state.profileConflict||state.readOnly||
                JSON.stringify(pending)!==request)return;
              if(!RecipeLibrary.same(readDraft(),before))throw Error("核对时草稿已修改，请重新复制。");
              if(problem){
                done.dataset.error="true";
                done.replaceChildren(node("span",null,"未复制 · "+problem),
                  button("查看撮合设置",()=>showStage(key==="clock"?"costs":"binding")));
                return;
              }
            }
            const reset=(draft,changed)=>{
              editProfile(draft,state.isNew);state.dirty=changed;state.modelSource=original;
              StrategyComponents.reuse(pending);formControls();
            };
            reset(out,true);
            undo=()=>reset(before,dirty);
            view=()=>RecipeLibrary.show(key);
            title=RecipeLibrary.names[key];
            if(added)extra=" · 添加 "+added+" 个指标";
          }else{
            const {next,projection,added}=mix(c,p,src,stage);
            if(runtime[stage]){
              const before=snapshot(),request=JSON.stringify(pending),out=JSON.parse(before);
              out.components=next;out.projection=projection;out.rules.leverage=projection.context.leverage;
              const problem=await checkProjection(out,apply);
              if(!apply.isConnected||state.profileBusy||state.profileConflict||state.readOnly||request!==JSON.stringify(pending))return;
              if(before!==snapshot())throw Error("核对时草稿已修改，请重新复制。");
              if(problem)throw Error("未复制 · "+problem);
            }
            const target=runtime[stage]?.target||steps.find(([k])=>k===stage)?.[2];
            if(target)ui.expanded.add(target);
            adopt(next,projection);ui.refresh("reuse");
            undo=()=>{adopt(c,p);ui.refresh("reuse");state.dirty=dirty;formControls();};
            if(target&&$("cmp-"+target))view=()=>showStage(target);
            title=stage==="all"?"全部已启用组件":caption(stage);
            if(added.length)extra=" · 同时添加 "+added.join("、");
          }
          const status=$("cmp-reuse").querySelector(".cmp-reused"),after=snapshot();
          status.append(node("span",null,"已复制到草稿 · "+src.name+" · "+title+extra));
          if(view)status.append(button("查看配置",view));
          status.append(button("撤销复制",()=>{
            if(snapshot()!==after){
              status.textContent="复制后草稿已修改，已保留最新修改。";return;
            }
            undo();
          }));
        }catch(e){
          const status=$("cmp-reuse").querySelector(".cmp-reused");
          status.replaceChildren(node("span",null,e.message));status.dataset.error="true";
          if(e.part)status.append(button("前往调整",()=>RecipeLibrary.show(e.part)));
        }
      },"button primary");
      const done=node("div","cmp-reused");done.setAttribute("role","status");
      const dropdown=choice(pending,"from","来源策略",donors.map(d=>[idOf(d),(d.sourceKey?"内置 · ":"")+d.name+" · "+d.id]),()=>{
        pending.stage="";pending.mode="replace";build();
      });
      dropdown.querySelector("select").dataset.editorOnly="true";
      const mode=choice(pending,"mode","组合方式",[["replace","替换该阶段"],["all","同时满足 · AND"],["any","任一满足 · OR"]]);
      mode.querySelector("select").dataset.editorOnly="true";
      const explain=()=>{
        const key=pending.stage.slice(5);
        mode.hidden=!pending.stage.startsWith("part-")||!RecipeLibrary.group(key);
        done.removeAttribute("data-error");
        if(pending.stage.startsWith("part-")){
          const from=source().rules;
          hint.textContent=from.contract+" · "+from.minutes+" 分钟 · "+
            (key==="linked"?"替换执行、预算与持仓方式。保留当前合约、保证金模式和杠杆。":
              "保留当前合约和账户设置，自动合并依赖指标。"+(mode.hidden?"":" 原条件组按所选方式组合。"));
          done.textContent="";return;
        }
        if(runtime[pending.stage]){
          const extra=p?"保留当前行情、周期和杠杆，手数按目标合约精度计算。":"将使用来源数据源，另一阶段使用初始值。";
          hint.textContent=pending.stage==="signalClock"?"复制参照仓位、确认时钟和退出规则。"+extra:
            pending.stage==="matching"?"复制名义上限、分批预算、净收益保护和费用假设。"+extra:
            "将替换数据源、参照仓位、分批执行与费用参数。后台更新默认关闭。";
          done.textContent="";return;
        }
        const price=["all","price"].includes(pending.stage)&&source().components?.price?.kind==="ensemble";
        hint.textContent=
          (pending.stage==="all"?"覆盖来源中已启用的组件。保留其他组件、基础指标和撮合设置。":"复制所选阶段并补齐所需组件。已有依赖配置不同时保留原值并提示。")+
          (price&&!p?" 此价格评分还需要在当前策略启用匹配的精细撮合数据源。":"");
        done.textContent="";
      };
      function build(){
        const src=source();
        const entries=steps.filter(([k])=>src.components&&configured(src.components,k)).map(([k,t])=>[k,t]);
        if(entries.length>1)entries.unshift(["all","全部已启用组件"]);
        if(src.projection&&factorEdit&&!modulesOn()&&src.projection.context.contract===factorEdit.contract){
          entries.push(...Object.entries(runtime).map(([key,item])=>[key,item.title]));
        }
        if(factorEdit)entries.push(...RecipeLibrary.entries(src));
        if(!entries.some(([k])=>k===pending.stage))pending.stage=entries[0][0];
        const select=choice(pending,"stage","复制范围",entries,()=>{pending.mode="replace";mode.querySelector("select").value="replace";explain();});
        select.querySelector("select").dataset.editorOnly="true";
        group.replaceChildren(dropdown,select,mode,apply);explain();
      }
      build();
      return [group,hint,done];
    }));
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
