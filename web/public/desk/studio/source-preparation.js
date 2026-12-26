"use strict";

// Source preparation has its own server-side lifecycle. Neither polling nor
// completion may rewrite an open draft or auto-select new model weights.
const SourcePreparation=(()=>{
  const phases={queued:"等待后台准备",contract:"核对合约精度",history:"读取训练行情",prices:"核对行情与标记价",training:"训练并校准价格模型",retry:"行情暂缺 · 后台将重试",failed:"准备未完成",ready:"模型已生成"};
  const active=job=>!!job&&!["ready","failed"].includes(job.phase);
  const stamp=t=>new Date(t*1000).toISOString().slice(0,10);
  let timer,busy=false,display,choice="",opened=false;
  const label=s=>s.training?"公开训练 · "+stamp(s.training.cut)+" · "+s.training.model.slice(0,8):s.id;
  const identity=s=>[QuantDesk.platform(s.venue),s.symbol,s.interval+" 秒",label(s)].join(" · ");
  function reset(){clearTimeout(timer);display=null;choice="";opened=false;}
  function watch(job,redraw){
    clearTimeout(timer);
    display=redraw;
    if(active(job))timer=setTimeout(()=>read(null,redraw),job.phase==="retry"?15000:4000);
  }
  async function read(q,redraw){
    if(!state.user||!state.profiles)return;
    if(busy){if(!q)watch(state.profiles.source_training,redraw);return;}
    if(!q&&document.hidden){watch(state.profiles.source_training,redraw);return;}
    const owner=state.user.id,workspace=QuantDesk.workspace();
    busy=true;
    const err=$("cmp-source-error");
    const button=$("cmp-source-generate");
    if(q&&button){button.disabled=true;button.textContent="提交中…";}
    try{
      const submitted=q?await QuantDesk.read("profiles/sources",q):null;
      const data=!submitted||submitted.phase==="ready"?await QuantDesk.read("profiles/sources"):null;
      if(owner!==state.user?.id||workspace!==QuantDesk.workspace()||leavingWorkspace||!state.profiles)return;
      if(data)state.profiles.component_sources=data.sources;
      state.profiles.source_training=data?data.training:submitted;
      if(display){display();formControls();}
    }catch(e){
      if(err?.isConnected){err.textContent=e.message||"读取失败，请稍后重试";err.hidden=false;}
      if(!q&&display===redraw)watch(state.profiles?.source_training,redraw);
    }finally{
      busy=false;
      if(button?.isConnected&&!state.readOnly){button.disabled=false;button.textContent="生成行情与模型";}
    }
  }
  function panel(ui,{symbol,reference,source,projection,redraw,compatible}) {
    const {node,button,note}=ui;
    const job=state.profiles?.source_training;
    const thisJob=job?.request?.symbol===symbol&&job.request.reference===reference;
    const running=active(job);
    const host=node("div","cmp-source");
    const venue=choice||projection?.context.venue||(thisJob&&job.request.venue)||QuantDesk.venue();
    watch(job,redraw);
    if(source){
      const meta=source.training;
      const details=node("div","cmp-source-info");
      const items=meta?[["模型版本",meta.version+" · "+meta.model],["训练与校准",stamp(meta.from)+" 至 "+stamp(meta.cut)+" UTC"],
        ["训练样本",meta.samples.toLocaleString("zh-CN")+" 条"],["校准样本",meta.calibration.toLocaleString("zh-CN")+" 条"]]:
        [["数据源",source.id],["价格模型",source.prices?"工作区模型":"未附加"]];
      for(const [name,value] of items){
        const item=node("div");item.append(node("small",null,name),node("b",null,value));details.append(item);
      }
      host.append(details);
    }else if(projection){
      const same=state.profiles.component_sources?.find(s=>s.id===projection.dataset);
      const reason=state.profiles.component_status?.[state.draft?.id]?.source_issue;
      const issue=same?"原数据源合约为 "+same.symbol+"，当前为 "+symbol:
        reason?"「"+projection.dataset+"」"+reason:"当前工作区未找到「"+projection.dataset+"」的行情与模型";
      host.append(note(issue,true));
      if(compatible.length)host.append(note("可选择已有版本。切换后需保存才会对这份策略生效。"));
    }
    const box=node("details","cmp-source-setup");
    box.open=opened||(!source&&!!projection)||!!(running&&thisJob);
    box.ontoggle=()=>{if(box.isConnected)opened=box.open;};
    const title=node("summary",null,source?"生成其他版本":projection?"从公开行情生成":"精细分仓 · 准备行情与模型");
    box.append(title);
    if(state.readOnly){if(!source)host.append(note("请由工作区所有者选择行情版本。"));return host;}
    const area=node("div","cmp-source-controls");
    const select=ruleSelect("训练行情平台",Object.entries(QuantDesk.venues),venue,value=>{choice=value;opened=true;redraw();});
    select.dataset.editorOnly="true";select.disabled=running;
    const interval=projection&&[60,300].includes(projection.context.interval)?projection.context.interval:venue==="gate"?10:60;
    const request={venue,symbol,reference,interval};
    const action=button(thisJob&&job.phase==="failed"?"重新生成":"生成行情与模型",()=>{opened=true;read(request,redraw);},"cmp-switch");
    action.id="cmp-source-generate";action.disabled=running;
    const spec=node("span","cmp-source-spec");
    spec.append(node("b",null,symbol+" · "+interval+" 秒"),node("small",null,"参照 "+reference));
    area.append(select,spec,action);
    box.append(area);
    if(job&&(thisJob||running||job?.phase==="failed"&&!job.request)){
      const status=node("div","cmp-source-progress");
      status.setAttribute("role","status");
      status.dataset.phase=job.phase;
      const summary=thisJob?phases[job.phase]||"准备中":"正在处理 "+job.request.symbol;
      status.append(node("b",null,summary));
      if(job.message)status.append(note(job.message,true));
      if(job.phase==="ready"){
        const found=compatible.find(s=>s.id===job.id);
        if(found)status.append(node("small",null,label(found)+(source?.id===found.id?" · 当前选择":projection?" · 在上方选择后保存":" · 点击添加即可配置")));
      }else if(job.phase!=="failed"){
        const progress=node("progress");
        progress.max=5;
        const step=["queued","contract","history","prices","training"].indexOf(job.phase);
        if(step>=0)progress.value=step+0.5;
        status.append(progress);
      }
      box.append(status);
    }
    box.append(note("从本平台已收盘的公开行情独立训练，当天相同请求复用同一版本。新模型可能产生不同信号。"));
    const err=note("",true);err.id="cmp-source-error";err.hidden=true;box.append(err);
    host.append(box);
    return host;
  }
  return {panel,reset,identity};
})();
