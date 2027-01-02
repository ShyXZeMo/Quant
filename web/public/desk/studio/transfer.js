"use strict";

function a3Message(message,error=false){
  txt("profile-message",message);$("profile-message").toggleAttribute("data-error",error);
}
async function writeA3(operation,body){
  return api("/api/profiles/a3/"+operation,body);
}
function openFactorBacktest(){
  try{
    if(!state.draft?.rules||!state.user?.id||state.readOnly)return;
    if(!state.isNew&&!state.dirty)return openSavedResearch(state.draft);
    openResearchDraft(validatedFactor());
  }catch(error){a3Message(error.message,true);}
}
function initStrategyExchange(){
  const dialog=$("import-dialog"),feedback=msg=>txt("import-feedback",msg);
  let item=null,reading=0,busy=false,owner=null;
  const current=()=>!leavingWorkspace&&!state.readOnly&&owner===state.user?.id;
  function render(){
    const locked=state.readOnly||!state.profiles||!!state.profileBusy||busy;
    $("import-profile").disabled=locked;
    $("script-profile").disabled=!state.profiles||!state.draft||!!state.profileBusy||busy;
    $("profile-history").disabled=!state.profiles||!state.draft||!!state.profileBusy||busy||state.isNew;
    $("export-profile").disabled=!state.profiles||!!state.profileBusy||busy||!state.draft||!QuantCalibration.is(state.draft)&&!state.draft.a1_full&&!state.draft.rules&&!isBandProfile(state.draft)&&(!state.draft.score_directions||!state.draft.custom_position);
    $("export-profile").title=state.draft?.rules?"导出策略和因子公式":"包含当前配置与引用的指标公式";
  }
  window.refreshStrategyExchange=render;
  $("factor-revert").onclick=()=>{
    const saved=getLibraryProfile(state.draft.id);
    if(saved&&confirmSwitch())editProfile(saved);
  };
  function open(){
    item=null;owner=state.user?.id;reading++;
    $("import-text").value="";$("import-file").value="";feedback("");
    $("import-source").hidden=false;$("import-preview").hidden=$("import-actions").hidden=true;
    txt("import-heading","导入策略");if(!dialog.open)dialog.showModal();
  }
  function preview(result){
    const {study,profile:p}=result;
    const ids=new Set(libraryProfiles(state.profiles).map(x=>x.id));
    item=result;
    const name=p.name,id=availableStrategyId(p.id,ids);
    $("import-name").value=name;$("import-id").value=id;
    $("import-source").hidden=true;$("import-preview").hidden=$("import-actions").hidden=false;
    txt("import-heading","核对导入配置");
    const host=$("import-fields");host.replaceChildren();
    if(QuantCalibration.is(p)){
      QuantCalibration.preview(p,host);
    }else if(executionPlan(p)){
      txt("import-kind","联动分仓 · 分批建仓与动态退出");
      host.append(el("p",positionDescription(positionFor(p)),"form-note"));
      txt("import-note","保存到当前工作区，可逐项编辑。不会启动或替换交易任务。");
    }else if(study){
      txt("import-kind","因子策略  /  "+p.rules.contract+"  /  新建副本");
      host.append(el("p",p.rules.minutes+" 分钟 · "+p.rules.indicator_library.length+" 个因子 · 目标 "+p.rules.leverage+" 倍 · "+(p.rules.hedge?"双向":"单向"),"form-note"));
      txt("import-note","保存后按五步流程检查数据源、因子和条件。导入不会启用策略。");
    }else{
      txt("import-kind","多因子策略  /  新建副本");
      const qty=p.custom_position;
      host.append(el("p",[p.boll_combo?.signal_timing==="quote"?"盘口触发":p.score_timing==="intrabar"?"盘中评估":"收盘确认",qty.leverage+" 倍杠杆",
        qty.fixed_take_pct?"固定止盈 "+qty.fixed_take_pct+"%":"策略止盈",qty.fixed_stop_pct?"固定止损 "+qty.fixed_stop_pct+"%":"动态止损",
        (p.indicator_library?.length||0)+" 个因子输出"].join("  ·  "),"form-note"));
      txt("import-note","将由工作台校验配置和指标依赖。保存只新增策略，不启用、不覆盖已有策略，同名的不同公式将独立保存。");
    }
    const policy=QuantPrincipal.policy(p);
    if(policy?.allocation?.principal){
      const q=QuantPrincipal.quote(policy,policy.costs.simulation.capital);
      txt("import-kind","精细分仓 · 按本金等比例开仓");
      host.append(el("p",q.error||q.summary,"form-note"));
      if(p.projection)host.append(el("p","策略文件保留行情与模型的引用。回测和运行需要当前工作区存在对应数据源。","form-note"));
    }else if(!executionPlan(p)&&PositionSizing.config(p))host.append(el("p",PositionSizing.describe(PositionSizing.config(p)),"form-note"));
    const details=el("details");details.append(el("summary","检查完整配置"),el("pre",JSON.stringify(strategyFile(p).profile,null,2),"studio-formula"));host.append(details);
    feedback(id!==p.id?"原 ID 已占用或不可用，已建议新 ID "+id+"。":"");dialog.scrollTop=0;
  }
  initQxsEditor(profile=>{open();preview({study:!!profile.rules,profile});});
  async function parse(text){
    const turn=++reading;
    try{
      if(new TextEncoder().encode(text).length>512*1024)throw new Error("导入文件不能大于 512 KB。");
      const qxs=/^(?:\uFEFF|\s|#[^\n]*\n|\/\/[^\n]*\n)*qxs\s+1\b/i.test(text);
      const result=qxs?await api("/api/profiles/compile",{source:text}):parseStrategyFile(text);
      if(!qxs)result.profile=await editableProfile(result.profile);
      result.study=!!result.profile.rules;
      if(turn===reading&&dialog.open&&current())preview(result);
    }catch(e){feedback(e.message);}
  }
  async function fileChosen(file){
    const turn=++reading;
    try{
      if(!file||!/\.(json|qxs)$/i.test(file.name)||file.size>512*1024)throw new Error("请选择 512 KB 以内的 JSON 文件或 256 KiB 以内的 QXS 文件。");
      const data=await file.text();
      if(turn===reading&&dialog.open&&current())parse(data);
    }catch(e){feedback(e.message);}
    finally{$("import-file").value="";}
  }
  $("import-profile").onclick=open;
  $("export-profile").onclick=()=>{
    try{
      if(state.draft?.rules){
        const row=state.dirty?validatedFactor({requireDataset:false}):getStored(state.draft.id)||state.draft;
        downloadStrategy(row.id,strategyFile(row));return;
      }
      const profile=state.dirty?readDraft():getStored(state.draft.id)||state.draft;
      if(state.dirty){
        const issue=editingIssue(profile);if(issue){showEditingIssue(issue);return;}
      }
      const value=strategyFile(profile);
      parseStrategyFile(JSON.stringify(value));downloadStrategy(profile.id,value);
    }catch(e){txt("library-feedback",e.message);}
  };
  $("import-pick").onclick=()=>$("import-file").click();
  $("import-file").onchange=()=>fileChosen($("import-file").files[0]);
  $("import-pick").ondragover=e=>{e.preventDefault();e.currentTarget.classList.add("dragging");};
  $("import-pick").ondragleave=e=>e.currentTarget.classList.remove("dragging");
  $("import-pick").ondrop=e=>{e.preventDefault();e.currentTarget.classList.remove("dragging");fileChosen(e.dataTransfer.files[0]);};
  $("import-parse").onclick=()=>{reading++;parse($("import-text").value);};
  $("import-preset").onclick=()=>{reading++;parse(JSON.stringify(a3Preset));};
  $("import-back").onclick=open;
  dialog.querySelector("[data-dismiss]").onclick=()=>{if(!busy)dialog.close();};
  dialog.oncancel=e=>{if(busy)e.preventDefault();};
  dialog.onclose=()=>{item=null;reading++;$("import-text").value="";};
  $("import-save").onclick=async()=>{
    if(!item||!current()||busy||state.profileBusy)return;
    const name=$("import-name").value.trim(),id=$("import-id").value.trim();
    try{
      if(!name||name.length>64||!/^[a-zA-Z0-9_-]{1,48}$/.test(id)||id==="baseline")throw new Error("请填写策略名称和有效 ID，ID 限 1–48 位字母、数字、下划线或连字符。");
      if(getLibraryProfile(id))throw new Error("策略 ID 已占用，请更换。");
      if(catalogDirty())throw new Error("请先保存或重新载入因子库，避免冲突。");
      if(!confirmSwitch())return;
      const profile={...item.profile,id,name},body={profile,revision:state.profiles.revision,create_only:true};
      if(new TextEncoder().encode(JSON.stringify(body)).length>262144)throw new Error("策略内容超过 256 KB，请减少不必要的因子或字段。");
      busy=state.profileBusy=true;formControls();$("import-save").disabled=$("import-back").disabled=true;
      feedback("正在校验并保存策略…");
      const registry=await (item.study&&!state.factorExecution?writeA3("save",body):api("/api/profiles/save",body));
      if(!current())return;
      state.profiles=registry;editProfile(getLibraryProfile(id));setStrategyStep(1);dialog.close();
      txt("library-feedback","已导入「"+name+"」，运行策略保持不变。");
    }catch(e){feedback(e.message);}
    finally{
      if(busy){
        busy=state.profileBusy=false;$("import-save").disabled=$("import-back").disabled=false;formControls();
        if(dialog.open)await fetchProfiles().catch(()=>{});
      }
    }

  };
  render();
}
