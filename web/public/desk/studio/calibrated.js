"use strict";

// A frozen signal profile has its own schema. Never rebuild it from the
// ordinary score editor or send the archive to an exchange.
const QuantCalibration=(()=>{
  const parts=["manifest.json","signals.json","bars.bin","marks.bin","funding.bin","trades.bin","coverage.bin"];
  const is=p=>!!p?.execution_modules?.calibrated;
  const date=t=>new Date(t*1000).toISOString().slice(0,16).replace("T"," ");
  const range=p=>{
    const {start,until}=p.execution_modules.calibrated;
    return date(start)+" — "+date(until)+" UTC";
  };
  function preview(p,host){
    const m=p.execution_modules,c=m.context;
    if(!/^[a-f0-9]{64}$/.test(m.calibrated.archive)||!c||!m.costs?.simulation||!m.allocation||!m.protection||!m.risk||
        !Array.isArray(m.entry_rules)||!Array.isArray(m.pullback_rules))throw Error("校准分仓配置不完整。");
    txt("import-kind","校准分仓 · 仅限历史回测");
    host.append(el("strong",[QuantDesk.platform(c.venue),c.contract,c.interval+" 秒",c.leverage+"×"].join(" · ")),
      el("p",range(p),"form-note"));
    txt("import-note","保存策略后，在策略详情选择包含 manifest.json 的归档目录。已导入的行情可复用。");
  }
  function panel(){
    let host=$("calibration-editor");
    if(!host){
      host=el("div",undefined,"calibration-editor");
      host.id="calibration-editor";
      $("strategy-detail").querySelector(".work-shell").before(host);
    }
    return host;
  }
  function button(text,handler,css="button secondary"){
    const b=el("button",text,css);
    b.type="button";b.onclick=handler;
    return b;
  }
  function input(grid,path,title,value,scale=1){
    const label=el("label",title),field=el("input");
    field.id="cal-"+path.replaceAll(".","-");
    field.dataset.calKey=path;
    field.dataset.scale=scale;
    field.required=true;
    if(typeof value==="string"){
      field.type="text";field.maxLength=path==="name"?64:48;field.value=value;
    }else{
      field.type="number";field.step="any";
      field.value=String(Number((value*scale).toPrecision(14)));
    }
    field.defaultValue=field.value;
    label.append(field);grid.append(label);
    return field;
  }
  function read(){
    const draft=structuredClone(state.draft);
    for(const f of all("#calibration-editor [data-cal-key]")){
      if(f.value===f.defaultValue)continue;
      const path=f.dataset.calKey.split("."),key=path.pop();
      let target=path.length?draft.execution_modules:draft;
      for(const part of path)target=target[part];
      target[key]=f.type==="number"?Number((f.valueAsNumber/Number(f.dataset.scale)).toPrecision(14)):f.value.trim();
    }
    const m=draft.execution_modules;
    const mode=$("cal-principal-mode")?.value;
    if(mode&&mode!=="off"){
      const notional=$("cal-principal-cap").value;
      m.allocation.principal={
        base_usdt:$("cal-principal-base").valueAsNumber,rounding:mode,notional,
        scale_budget:$("cal-principal-budget").checked,
        scale_targets:$("cal-principal-targets").checked
      };
      if(notional==="none")m.context.cap=0;
    }else delete m.allocation.principal;
    return draft;
  }
  function principalFields(grid,m){
    const saved=m.allocation.principal||QuantPrincipal.defaults(m);
    function choice(id,label,value,options){
      const host=el("label",label),select=el("select");
      select.id="cal-principal-"+id;
      for(const [v,text] of options)select.add(new Option(text,v));
      select.value=value;host.append(select);grid.append(host);
      return select;
    }
    const mode=choice("mode","按本金等比例开仓",m.allocation.principal?saved.rounding:"off",
      [["off","未启用"],["exact","精确等比（整数倍）"],["down","向下取整"]]);
    const label=el("label","基准本金 · USDT"),base=el("input");
    base.type="number";base.id="cal-principal-base";base.min=1e-8;base.step="any";base.required=true;
    base.value=String(saved.base_usdt);label.append(base);grid.append(label);
    const cap=choice("cap","名义上限方式",saved.notional,
      [["fixed","保留固定金额"],["scaled","随分配本金等比"],["none","不设策略名义上限"]]);
    for(const [id,text,value] of [["budget","风险上限同比变化",saved.scale_budget],["targets","保护净额同比变化",saved.scale_targets]]){
      const check=el("input"),host=el("label",text,"cal-principal-check");
      check.type="checkbox";check.id="cal-principal-"+id;check.checked=value;host.prepend(check);grid.append(host);
    }
    const preview=el("p","","form-note");preview.id="cal-principal-preview";grid.after(preview);
    const refresh=()=>{
      const active=mode.value!=="off";
      for(const field of grid.querySelectorAll("label"))field.hidden=!active&&!field.contains(mode);
      const amount=$("cal-context-cap"),unbounded=active&&cap.value==="none";
      amount.closest("label").hidden=unbounded;
      amount.required=!unbounded;
      base.required=active;
      preview.hidden=!active;
      preview.textContent=active?QuantPrincipal.label(read().execution_modules):"";
    };
    grid.oninput=refresh;
    grid.onchange=refresh;
    $("cal-costs-simulation-capital").oninput=$("cal-context-cap").oninput=refresh;
    refresh();
  }
  function issue(p){
    const invalid=all("#calibration-editor input").find(n=>n.willValidate&&!n.validity.valid);
    if(invalid)return {node:invalid,message:"请核对 "+invalid.closest("label").textContent};
    if(!p.name.trim()||!/^[a-zA-Z0-9_-]{1,48}$/.test(p.id)||p.id==="baseline")return {node:$("cal-id"),message:"请核对名称和 ID。"};
    const a=p.execution_modules.allocation;
    const q=QuantPrincipal.quote(p.execution_modules,p.execution_modules.costs.simulation.capital);
    if(q?.error)return {node:$("cal-principal-base"),message:q.error};
    if(a.principal?.notional!=="none"&&!(p.execution_modules.context.cap>0))
      return {node:$("cal-context-cap"),message:"请填入正数名义上限，或在等比开仓中选择不设策略名义上限。"};
    if(a.deep_pullback!=null&&a.deep_pullback<=a.pullback)return {node:$("cal-allocation-deep_pullback"),message:"第二次回踩幅度须大于常规首次回踩幅度。"};
    return null;
  }
  function sync(){
    const locked=!!(state.readOnly||state.profileBusy||state.profileConflict);
    const p=state.draft;
    if(!is(p))return;
    const ready=panel().dataset.ready==="true";
    renderDeleteControl();
    for(const item of all("#calibration-editor input,#calibration-editor select"))item.disabled=locked||item.id==="cal-id"&&!state.isNew;
    $("cal-select").disabled=locked;
    $("cal-run").disabled=!ready||locked||state.isNew||state.dirty;
    $("cal-run").title=state.isNew||state.dirty?"先保存此版本":ready?"进入回测页":"请先导入对应的归档";
    $("cal-remove").hidden=$("delete-profile").hidden;
    $("cal-remove").disabled=$("delete-profile").disabled;
    $("copy-profile").disabled=$("new-profile").disabled=locked;
    $("profile-compare").disabled=!!state.profileBusy||!state.profiles;
    $("profile-compare").classList.toggle("changed",!!state.dirty);
    txt("save-profile","保存到策略库");
    $("save-profile").disabled=locked||!state.dirty;
    txt("strategy-edit-name",$("cal-name").value||p.name);
    txt("edit-state",state.dirty?"未保存":"已保存");
    txt("strategy-editor-subject",p.execution_modules.context.contract+"　·　校准分仓　·　历史回测");
    if(state.isNew)txt("profile-list-draft-name",$("cal-name").value||"新策略");
    window.refreshStrategyExchange?.();
  }
  async function upload(p,files){
    const chosen=parts.map(name=>{
      const matches=Array.from(files).filter(f=>f.name===name&&(!f.webkitRelativePath||f.webkitRelativePath.split("/").length===2));
      if(matches.length!==1)throw Error("请选中归档本身，目录内应有一份 "+name);
      return matches[0];
    });
    const head=new TextEncoder().encode(JSON.stringify({profile:p,sizes:chosen.map(f=>f.size)}));
    const size=new ArrayBuffer(4);
    new DataView(size).setUint32(0,head.byteLength,true);
    const payload=new Blob([size,head,...chosen],{type:"application/octet-stream"});
    if(payload.size>8*1024**3)throw Error("归档超过 8 GiB。");
    const response=await QuantDesk.request("/api/calibrated",{method:"POST",body:payload});
    const data=await response.json();
    if(!response.ok||data.archive!==p.execution_modules.calibrated.archive)throw Error(data.error||"归档校验失败。");
    return data.signals;
  }
  function mount(p){
    const root=$("strategy-detail");
    root.classList.toggle("has-calibration",is(p));
    if(!is(p)){
      if($("calibration-editor")){$("calibration-editor").replaceChildren();$("calibration-editor").hidden=true;}
      return false;
    }
    const m=p.execution_modules,c=m.context,a=m.allocation,guard=m.protection;
    const host=panel();
    host.replaceChildren();host.hidden=false;host.dataset.ready="false";
    const status=el("div",undefined,"cal-status"),badge=el("strong","检查归档中"),left=el("div");
    left.append(badge,el("p",range(p)),el("small",m.calibrated.archive.slice(0,16)+"…　·　"+c.interval+" 秒　·　"+QuantDesk.platform(c.venue)));
    const pick=el("input");pick.type="file";pick.multiple=true;pick.setAttribute("webkitdirectory","");pick.hidden=true;pick.id="cal-files";
    const select=button("选择归档目录",()=>pick.click());select.id="cal-select";
    const run=button("进入回测",()=>{
      const src=m.calibrated;
      const to=t=>new Date(t*1000).toISOString().slice(0,19);
      const url=new URL(state.researchPortal+"/",location.href);
      url.hash=new URLSearchParams({profile:p.id,symbol:c.contract,exchange:c.venue,sample:c.interval,start:to(src.start),end:to(src.until),initial_usdt:m.costs.simulation.capital}).toString();
      location.assign(url.href);
    },"button primary");run.id="cal-run";
    status.append(left,pick,select,run);host.append(status);
    const message=el("p","","form-note");message.role="status";host.append(message);
    const grid=(title,description)=>{
      const box=el("fieldset",undefined,"cal-fields"),inputs=el("div",undefined,"cal-grid");
      box.append(el("legend",title),inputs);
      if(description)box.append(el("p",description,"form-note"));
      host.append(box);return inputs;
    };
    const setup=grid("策略与资金");
    input(setup,"name","策略名称",p.name);
    input(setup,"id","策略 ID",p.id);
    input(setup,"costs.simulation.capital","期初权益 · USDT",m.costs.simulation.capital);
    input(setup,"context.leverage","杠杆倍数",c.leverage);
    input(setup,"context.cap","名义上限 · USDT",c.cap??0);
    input(setup,"risk.daily_losses","日内连续亏损暂停 · 笔",m.risk.daily_losses);
    principalFields(grid("本金模块","每次回测按期初权益换算。分仓规则、历史信号与费用保留原配置。"),m);
    const plan=grid("分仓与风险","两档回踩均以首仓成交价为基准。信号规则可按条件调整首次回踩。");
    for(const [k,title,scale] of [["pilot","计划首仓 · %"],["pilot_risk_share","首仓风险占比 · %",100],
      ["risk_pct","单笔风险 · %"],["budget","风险上限 · USDT"],["pullback","常规首次回踩 · %",100],["deep_pullback","第二次回踩 · %",100],["delay_secs","追加间隔 · 秒"],["lookback_secs","回看窗口 · 秒"]])
      if(a[k]!=null)input(plan,"allocation."+k,title,a[k],scale);
    const exits=grid("净收益保护","成交后计入手续费与已结算资金费。止盈目标变更价格档位时，重新计算挂单时间。");
    for(const [k,title] of [["min_net_bps","最低净收益 · bp"],["pilot_net","首仓净目标 · USDT"],["relax_secs","首仓目标宽限 · 秒"],["added_net","追加后净目标 · USDT"],["pilot_bps","首仓止盈 · bp"],["add_bps","首次追加后止盈 · bp"],["deep_bps","二次追加后止盈 · bp"]])
      if(guard[k]!=null)input(exits,"protection."+k,title,guard[k]);
    const rules=el("details",undefined,"cal-rules");
    rules.append(el("summary","查看信号与分仓规则　"+(m.entry_rules.length+m.pullback_rules.length)+" 条"));
    for(const r of [...m.entry_rules,...m.pullback_rules]){
      const row=el("div");
      row.append(el("strong",r.tag),el("code",r.when));
      for(const [key,v] of Object.entries({...r.set,...r.compute}))row.append(el("small",key+" = "+v));
      rules.append(row);
    }
    const remove=button("移除策略",()=>$("delete-profile").click(),"text-link");remove.id="cal-remove";
    host.append(rules,remove);
    const valid=()=>host.contains(badge)&&state.draft?.id===p.id;
    function ready(ok){
      if(!valid())return;
      host.dataset.ready=String(ok);
      badge.textContent=ok?"已关联私有归档":"等待导入校准归档";
      select.hidden=ok;
      if(!ok)message.textContent="仅将选中的行情与指令文件导入当前工作区（"+location.host+"）。";
      sync();
    }
    let uploaded=false;
    pick.oninput=e=>e.stopPropagation();
    pick.onchange=async()=>{
      if(!valid()||!pick.files?.length||state.readOnly||state.profileBusy)return;
      uploaded=true;
      state.profileBusy=true;
      sync();
      message.textContent="正在导入并核对文件指纹，请保持页面打开…";
      try{
        const count=await upload(p,pick.files);
        if(valid()){ready(true);message.textContent="已核验 "+count.toLocaleString()+" 条信号。";}
      }catch(e){if(valid())message.textContent=e.message;}
      finally{
        pick.value="";
        state.profileBusy=false;
        formControls();
      }
    };
    api("/api/calibrated/"+m.calibrated.archive).then(result=>{if(!uploaded)ready(result.ready);}).catch(e=>{
      if(!uploaded&&valid()){ready(false);message.textContent=e.message;}
    });
    return true;
  }
  return {is,preview,mount,sync,read,issue};
})();
