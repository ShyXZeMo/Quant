"use strict";

// Copy a stage by value. Neither the source strategy nor an account is
// changed. Data bindings and execution assumptions require a separate choice.
const ComponentLibrary=(()=>{
  const steps=[
    ["reference","行情 · 参照合约","reference-market"],
    ["basis","行情 · 基差分位与参照合约","basis"],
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
  const owner=(c,key)=>screenKeys.has(key)?c.screen:c;
  function configured(c,key){
    const value=owner(c,key)?.[key];
    return Array.isArray(value)?value.length>0:!!value;
  }
  function showStage(id){
    const card=$("cmp-"+id);
    if(!card)return;
    revealWorkField(card);
    setStrategyStep(Number(card.closest(".strategy-step").id.split("-").at(-1)));
    const control=card.querySelector(".cmp-top .cmp-open");
    if(control?.getAttribute("aria-expanded")==="false")control.click();
    control?.focus({preventScroll:true});
    card.scrollIntoView({block:"start"});
  }
  function render(ui,slot,c,p,adopt){
    if(!state.profiles)return;
    const donors=libraryProfiles(state.profiles).filter(v=>v.components&&
      (state.isNew||v.id!==state.draft?.id)&&steps.some(([k])=>configured(v.components,k)));
    if(!donors.length)return;
    const {choice,panel,button,note,node}=ui;
    const pending=ui.reuse??={from:donors[0].id,stage:""};
    if(!donors.some(d=>d.id===pending.from))pending.from=donors[0].id;
    slot.append(panel("reuse","复用策略组件",donors.length+" 个来源 · 仅修改当前草稿",()=>{
      const source=()=>donors.find(d=>d.id===pending.from);
      const group=node("div","cmp-reuse"),hint=note(""),apply=button("复制到草稿",()=>{
        const draft=source().components;
        const stage=pending.stage;
        if(stage==="execution"){
          const copy=structuredClone(source().projection);
          copy.auto_update=false;
          adopt(copy);
        }else{
          for(const [key,,id] of steps){
            if(stage!=="all"&&stage!==key||!configured(draft,key))continue;
            owner(c,key)[key]=structuredClone(owner(draft,key)[key]);
            if(key==="basis")c.screen.reference=draft.screen.reference;
            if(key==="protection"){
              c.memory=structuredClone(draft.memory||[]);
              if(draft.ladder&&draft.protection.some(row=>Object.hasOwn(row.set,"advance")))c.ladder=structuredClone(draft.ladder);
            }
            if(key==="recovery"&&p){
              if(source().projection?.training_rules)p.training_rules=structuredClone(source().projection.training_rules);
              else delete p.training_rules;
            }
            if(stage!=="all")ui.expanded.add(id);
          }
        }
        ui.refresh("reuse");
        const done=$("cmp-reuse").querySelector(".cmp-reused");
        const item=steps.find(([k])=>k===stage);
        const title=item?.[1]||(stage==="execution"?"精细撮合":"全部已启用组件");
        done.append(node("span",null,"已复制到草稿 · "+source().name+" · "+title));
        const target=stage==="execution"?"costs":item?.[2];
        if(target&&$("cmp-"+target))done.append(button("查看配置",()=>showStage(target)));
      },"button primary");
      const done=node("div","cmp-reused");done.setAttribute("role","status");
      const dropdown=choice(pending,"from","来源策略",donors.map(d=>[d.id,d.name+" · "+d.id]),()=>{
        pending.stage="";build();
      });
      dropdown.querySelector("select").dataset.editorOnly="true";
      const explain=()=>{
        const precise=pending.stage==="execution";
        const price=["all","price"].includes(pending.stage)&&source().components.price?.kind==="ensemble";
        hint.textContent=precise?"将替换数据源、参照仓位、分批执行与费用参数。后台更新默认关闭。":
          (pending.stage==="all"?"覆盖来源中已启用的组件。保留其他组件、基础指标和撮合设置。":"只替换所选阶段。保留基础指标和其他阶段。")+
          (price&&!p?" 此价格评分还需要在当前策略启用匹配的精细撮合数据源。":"");
        done.textContent="";
      };
      function build(){
        const src=source();
        const entries=steps.filter(([k])=>configured(src.components,k)).map(([k,t])=>[k,t]);
        if(entries.length>1)entries.unshift(["all","全部已启用组件"]);
        if(src.projection&&factorEdit&&!modulesOn()&&src.projection.context.contract===factorEdit.contract){
          entries.push(["execution","撮合 · 数据源与执行参数"]);
        }
        if(!entries.some(([k])=>k===pending.stage))pending.stage=entries[0][0];
        const select=choice(pending,"stage","复制范围",entries,explain);
        select.querySelector("select").dataset.editorOnly="true";
        group.replaceChildren(dropdown,select,apply);explain();
      }
      build();
      return [group,hint,done];
    }));
  }
  function missing(c,p){
    // Check only fields reserved by this stage. The compiler remains the
    // authority on valid expressions and stage-specific output names.
    const signal=[...c.screen.rules,...(p?.training_rules||[])];
    const sizing=[...c.sizing,...(p?.entry_rules||[]),...(p?.pullback_rules||[])];
    const uses=(rows,pattern)=>rows.some(r=>[r.when,...Object.values(r.set)].some(v=>pattern.test(String(v))));
    if(!c.screen.direction&&uses([...signal,...sizing],/\brank\b/i))return "规则使用了 rank，请先在入场阶段添加方向校准。";
    if(!c.screen.basis&&uses([...signal,...sizing],/\bpercentile\b/i))return "规则使用了 percentile，请先在行情阶段添加跨合约基差。";
    if(!c.screen.reference&&uses(signal,/\b(reference_return|relative_return)\b/i))return "入场规则使用了参照收益，请先在行情阶段添加参照合约。";
    if(!c.price&&uses(sizing,/\bscore\b/i))return "仓位规则使用了 score，请先添加价格评分。";
    if(!c.ladder&&c.protection.some(row=>Object.hasOwn(row.set,"advance")))return "推进保护档需要先在止盈阶段添加分级减仓。";
    if(!c.recovery&&uses(c.protection,/\b(checkpoint|failure)\b/i)&&
        !c.memory?.some(v=>/^(checkpoint|failure)$/i.test(v)))return "保护规则需要持仓恢复，请在退出阶段添加。";
    return null;
  }
  return {render,missing};
})();
