"use strict";

// Per-dialog requests are invalidated on any edit, close or workspace change.
// The only executable object is the snapshot checked by the Rust compiler.
function initQxsEditor(copyProfile) {
  const dialog=$("script-dialog"),code=$("script-code"),message=$("script-message");
  const lines=$("script-numbers"),summary=$("script-summary"),params=$("script-params");
  const apply=$("script-apply"),copy=$("script-copy"),compile=$("script-compile");
  const search=$("script-search"),outputs=$("script-outputs"),json=$("script-json");
  const mcp=$("script-mcp"),jumps=$("script-jumps");
  const example=[
    "qxs 1",'strategy CROSS-DEMO "快慢均线交叉"',"symbol ETH_USDT","period 15m","",
    "input int fast = 12 range 2 60","input int slow = 26 range 3 200",
    "input float amount = 1 range 0.1 10","require fast < slow","",
    "use rsi14",'plot quick "快线" = EMA(C,fast)','plot smooth "慢线" = EMA(C,slow)',
    "let bull = CROSS(quick,smooth)","let bear = CROSSUNDER(quick,smooth)","",
    "long = bull && rsi14 < 75","short = bear && rsi14 > 25",
    "exit_long = bear","exit_short = bull","size = amount","stop_long = 2","stop_short = 2",""
  ].join("\n");
  let original="",saved="",owner=null,turn=0,result=null,request,baseId="",revision;
  const active=()=>dialog.open&&!leavingWorkspace&&owner===state.user?.id;
  function status(text,tone=""){
    message.textContent=text;message.dataset.tone=tone;
  }
  function location(){
    const left=code.value.slice(0,code.selectionStart).split("\n");
    txt("script-caret","行 "+left.length+" · 列 "+(left.at(-1).length+1));
  }
  const paint=$("script-paint");
  const keywords=new Set(("qxs strategy symbol period input int float bool range require const as fn use let state plot group all any count score "+
    "set module bind on when archive entry screen sizing pullback train protect target quote candle market long short exit_long exit_short size size_principal size_equity size_notional size_lots stop_long stop_short take_long take_short activation giveback wick tighten reduce").split(" "));
  const fields=new Set("OPEN HIGH LOW CLOSE VOLUME O H L C V VOL TR TIME BAR_INDEX OI OPEN_INTEREST MARK_PRICE FUNDING_BPS SELF TRUE FALSE PRINCIPAL EQUITY LEVERAGE LOT_SIZE CAPACITY".split(" "));
  function syncPaint(){
    lines.scrollTop=code.scrollTop;
    if(paint.hidden)return;
    paint.style.width=code.clientWidth+"px";
    paint.style.height=code.clientHeight+"px";
    paint.scrollTop=code.scrollTop;paint.scrollLeft=code.scrollLeft;
  }
  new ResizeObserver(syncPaint).observe(code);
  function highlight(){
    // Build text nodes, never HTML. Large generated JSON modules use the plain editor.
    const text=code.value;
    paint.replaceChildren();
    paint.hidden=!text||text.length>65536;
    if(paint.hidden)return;
    const nodes=document.createDocumentFragment();
    const token=/"(?:\\[^\n]|[^"\\\n])*"?|(?:#|\/\/)[^\n]*|[A-Za-z][A-Za-z0-9_]*|(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?/g;
    let start=0,count=0;
    for(const match of text.matchAll(token)){
      const value=match[0],i=match.index,after=i+value.length;
      const theme=value[0]==="#"||value.startsWith("//")?"comment":value[0]==='"'?"text":
        /^[.\d]/.test(value)?"number":/^\s*\(/.test(text.slice(after,after+24))?"fn":
        keywords.has(value)?"key":fields.has(value.toUpperCase())?"field":"";
      if(!theme)continue;
      if(++count>4500){paint.hidden=true;return;}
      if(i>start)nodes.append(text.slice(start,i));
      nodes.append(el("span",value,"qxs-"+theme));start=after;
    }
    nodes.append(text.slice(start)+"\u200b");
    paint.append(nodes);
  }
  function comment(){
    const text=code.value,from=code.selectionStart,to=code.selectionEnd;
    const first=from===0?0:text.lastIndexOf("\n",from-1)+1;
    const last=text.indexOf("\n",to>from&&text[to-1]==="\n"?to-1:to);
    const end=last<0?text.length:last;
    const rows=text.slice(first,end).split("\n");
    const remove=rows.every(row=>/^\s*(?:#|$)/.test(row));
    code.setRangeText(rows.map(row=>remove?row.replace(/^(\s*)# ?/,"$1"):row.replace(/^(\s*)/,"$1# ")).join("\n"),first,end,"select");
    reset("源码已修改，请编译检查。");
  }
  function gutters(){
    const count=code.value.split("\n").length;
    lines.textContent=Array.from({length:Math.min(count,4096)},(_,i)=>i+1).join("\n");
    const groups=new Map();
    const labels={screen:"信号筛选",train:"训练规则",target:"参照目标",quote:"逐笔判断",candle:"收盘判断",entry:"首仓",sizing:"分配",pullback:"追加",protect:"持仓保护"};
    for(const [index,row] of code.value.split("\n",4096).entries()){
      const [k,sub]=row.trim().split(/\s+/,2);
      const label=k==="on"&&Object.hasOwn(labels,sub)?labels[sub]:k==="input"?"参数":k==="bind"?"绑定":
        /^(plot|let|use|state)$/.test(k)?"因子":/^(long|short|market)$/.test(k)?"入场":
        /^(exit_long|exit_short|reduce|tighten)$/.test(k)?"退出":k.startsWith("size")?"仓位":
        k==="module"&&/^(projection|execution_modules)\.allocation$/.test(sub)?"分仓预算":null;
      if(label&&!groups.has(label))groups.set(label,index+1);
    }
    jumps.replaceChildren();jumps.hidden=!groups.size;
    for(const [name,n] of groups){
      const b=el("button",name);b.type="button";b.title="定位第 "+n+" 行";
      b.onclick=()=>focusLine(n);jumps.append(b);
    }
    highlight();syncPaint();location();
  }
  function reset(text,keepParams=false){
    turn++;request?.abort();request=null;result=null;
    mcp.disabled=json.disabled=apply.disabled=copy.disabled=true;compile.disabled=!code.value.trim();
    summary.replaceChildren();
    if(!keepParams){params.replaceChildren();$("script-inputs").hidden=true;}
    status(text);gutters();
  }
  function setText(text){
    code.value=text;code.setSelectionRange(0,0);code.scrollTop=code.scrollLeft=0;
    reset("按 Ctrl + Enter 检查语法、因子和风控条件。");code.focus();
  }
  function focusLine(n){
    const row=code.value.split("\n");
    if(n<1||n>row.length)return;
    const index=row.slice(0,n-1).reduce((t,x)=>t+x.length+1,0);
    code.focus();code.setSelectionRange(index,index+row[n-1].length);
    code.scrollTop=Math.max(0,(n-4)*parseFloat(getComputedStyle(code).lineHeight));location();
  }
  function inputs(items){
    params.replaceChildren();$("script-inputs").hidden=items.length===0;
    for(const item of items){
      const label=el("label",item.name),field=el("input");
      field.id="qx-param-"+item.name;field.autocomplete="off";
      if(item.kind==="bool"){field.type="checkbox";field.checked=item.value;}
      else{
        field.type="number";field.step=item.kind==="int"?"1":"any";
        if(item.min!=null)field.min=String(item.min);
        if(item.max!=null)field.max=String(item.max);
        field.required=true;field.value=String(item.value);
      }
      label.title=item.kind+(item.min==null?"":" · "+item.min+" – "+item.max);
      field.addEventListener("input",()=>{
        if(!field.validity.valid){
          reset("请先在参数栏填写范围内的有效值。",true);
          compile.disabled=true;return;
        }
        const declaration=new RegExp("^(\\s*input\\s+\\w+\\s+"+item.name+"\\s*=\\s*)[^\\s#/]*","m");
        if(!declaration.test(code.value))return;
        const value=field.type==="checkbox"?String(field.checked):field.value;
        code.value=code.value.replace(declaration,(_,prefix)=>prefix+value);
        reset("参数已修改，请重新编译。",true);
        compile.disabled=!!params.querySelector("input:invalid");
      });
      label.append(field);params.append(label);
    }
  }
  function outputList(){
    const needle=search.value.trim().toLowerCase();
    outputs.replaceChildren();
    for(const d of state.profiles?.indicator_catalog||[]){
      if(![d.name,d.id,d.expression].some(v=>v.toLowerCase().includes(needle)))continue;
      const button=el("button",d.name);button.type="button";button.title=d.expression;
      button.append(el("code",d.id));
      button.onclick=()=>{
        const added=new RegExp("^\\s*use\\s+"+d.id+"\\b","im").exec(code.value);
        if(added){focusLine(code.value.slice(0,added.index+added[0].length).split("\n").length);return;}
        const text=code.value;
        const i=text.search(/^(?:let|plot|state|market|long|short|group|size|exit_long|exit_short)\b/m);
        const at=i<0?text.length:i;
        const fragment=(at&&text[at-1]!=="\n"?"\n":"")+"use "+d.id+"\n";
        code.setRangeText(fragment,at,at,"end");
        reset("已引用 "+d.id+"，编译时自动加入依赖项。");
        code.focus();
      };
      outputs.append(button);
    }
    if(!outputs.childElementCount)outputs.append(el("p","没有匹配的输出","form-note"));
  }
  function show(reply){
    result=reply;
    const {inspection:i,profile:p}=reply,r=p.rules,policy=QuantPrincipal.policy(p),archive=!!p.execution_modules?.calibrated;
    const precise=p.projection||archive,method=PositionSizing.config(p);
    const phases=code.value.match(/^\s*on\s+/gm)?.length||0;
    const uses=i.open_interest_delays?.length;
    const reason=uses?" · 持仓量跟随所选公开行情，可聚合多所":"";
    const same=p.id===baseId;
    status("编译通过"+reason+(same?"":"。ID 已变更，请导入为副本。"),"success");
    summary.replaceChildren();
    for(const [key,value] of [["策略",p.id],["合约",r?.contract||policy.context.contract],
      ["执行方式",archive?"固定归档 · 仅回测":p.projection?"精细分仓":p.execution_modules?"联动分仓":"基础执行"],
      ...(r?[["主周期",r.minutes+" 分钟"]]:[]),
      ...(precise?[["撮合采样",policy.context.interval+" 秒"],["预算",QuantPrincipal.label(policy)]]:method?[["仓位",PositionSizing.describe(method)]]:[]),
      ...(phases?[["阶段规则",phases+" 条"]]:[]),
      ["因子 / 节点",i.indicators+" / "+i.nodes],["预热",i.warmup_bars+" 根"],["额外周期",i.extra_periods.map(v=>v/60+"m").join(", ")||"无"],
      ...(uses?[["OI 延迟",i.open_interest_delays.join(" / ")+" 秒"]]:[])]){
      summary.append(el("dt",key),el("dd",value));
    }
    mcp.disabled=json.disabled=false;
    if(archive)status("编译通过。历史归档仅供回测，不能生成新的入场信号。","success");
    apply.disabled=!same||state.readOnly||state.profileBusy||state.profileConflict;
    copy.disabled=state.readOnly||state.profileBusy;
    inputs(reply.inputs);
    message.closest("aside").scrollTop=0;
  }
  async function check(){
    if(!active()||!code.value.trim()||params.querySelector("input:invalid"))return;
    reset("正在编译…",true);
    const id=turn;compile.disabled=true;
    request=new AbortController();
    try{
      const reply=await api("/api/profiles/compile",{source:code.value},request);
      if(id===turn&&active())show(reply);
    }catch(e){
      if(id!==turn||!active())return;
      status(e.message,"error");
      const line=e.message.match(/第 (\d+) 行/);
      if(line)focusLine(+line[1]);
      message.closest("aside").scrollTop=0;
    }finally{if(id===turn)compile.disabled=false;}
  }
  function canWrite(){
    if(!active()||!result||state.profileBusy||state.readOnly)return false;
    if(state.profiles.revision!==revision||state.draft?.id!==baseId||state.profileConflict){
      status("工作区版本或当前策略已改变，请先下载源码，再重新打开。","error");return false;
    }
    if(catalogDirty()){status("因子库有未保存的调整，请先保存或还原因子库。","error");return false;}
    return true;
  }
  const changed=()=>code.value!==saved;
  const discard=()=>!changed()||confirm("源码尚未应用，放弃本次修改？");
  function leave(){if(discard())dialog.close();}
  async function open(){
    if(dialog.open||!state.profiles||state.profileBusy)return;
    baseId=state.draft?.id;owner=state.user?.id;revision=state.profiles.revision;
    search.value="";outputList();
    code.value=original=saved="";reset("正在读取当前配置…");
    dialog.showModal();code.readOnly=true;
    const id=turn;request=new AbortController();
    try{
      const p=state.dirty?readDraft():getStored(baseId)||state.draft;
      const response=await api("/api/profiles/source",p,request);
      if(!active()||id!==turn)return;
      original=saved=response.source;code.readOnly=false;setText(original);await check();
    }catch(e){
      if(active()&&id===turn)status(e.message+"。可以打开文件或使用均线示例。","error");
    }finally{if(active())code.readOnly=false;}
  }
  $("script-profile").onclick=open;
  $("script-close").onclick=leave;
  dialog.oncancel=e=>{e.preventDefault();leave();};
  dialog.onclose=()=>{turn++;request?.abort();code.value=original=saved="";owner=result=null;inputs([]);paint.replaceChildren();};
  $("script-load").onclick=()=>$("script-file").click();
  $("script-file").onchange=async e=>{
    const file=e.target.files?.[0];e.target.value="";
    if(!file||!discard())return;
    if(file.size>262144){status("源码文件不能超过 256 KiB。","error");return;}
    const id=turn;
    try{
      const text=await file.text();
      if(active()&&id===turn){code.readOnly=false;setText(text);await check();}
    }catch(err){if(active())status(err.message,"error");}
  };
  $("script-restore").onclick=()=>{if(original&&discard()){setText(original);check();}};
  $("script-example").onclick=()=>{if(discard()){code.readOnly=false;setText(example);check();}};
  $("script-download").onclick=()=>{
    const anchor=el("a");
    const url=URL.createObjectURL(new Blob([code.value],{type:"text/plain;charset=utf-8"}));
    anchor.href=url;anchor.download=(result?.profile.id||baseId||"strategy")+".qxs";anchor.click();
    setTimeout(()=>URL.revokeObjectURL(url),6000);
  };
  mcp.onclick=async()=>{
    if(!result||!active())return;
    const id=turn;
    const payload=JSON.stringify({strategy_id:result.profile.id,revision,source:code.value});
    if(new TextEncoder().encode(payload).length>262144){status("超出 MCP 单次请求上限，请精简注释或下载策略文件。","error");return;}
    try{
      await navigator.clipboard.writeText(payload);
      if(id===turn&&active())status("已复制 strategy_check 的 JSON 参数，包含完整源码。校验不会保存或启动任务。","success");
    }catch{
      if(id===turn&&active())status("浏览器未允许复制。可下载 .qxs，将文件内容填入 strategy_check 的 source 字段。","error");
    }
  };
  json.onclick=()=>{if(result)downloadStrategy(result.profile.id,strategyFile(result.profile));};
  code.oninput=()=>reset("源码已修改，请编译检查。");
  code.onkeydown=e=>{
    if(e.key==="Enter"&&(e.ctrlKey||e.metaKey)){e.preventDefault();check();}
    else if(e.key==="/"&&(e.ctrlKey||e.metaKey)&&!code.readOnly){e.preventDefault();comment();}
    else if(e.key==="Tab"&&!e.shiftKey&&!code.readOnly){
      e.preventDefault();code.setRangeText("  ",code.selectionStart,code.selectionEnd,"end");reset("源码已修改，请编译检查。");
    }
  };
  code.onscroll=syncPaint;
  code.onkeyup=code.onclick=code.onselect=location;
  search.oninput=outputList;
  compile.onclick=check;
  apply.onclick=()=>{
    if(!canWrite()||result.profile.id!==baseId)return;
    const p=result.profile;
    editProfile(p,state.isNew);state.dirty=true;formControls();
    dialog.close();a3Message("源码已应用到草稿。保存后生效，运行中的任务保持原配置。");
  };
  copy.onclick=()=>{
    if(!canWrite())return;
    const p=result.profile;dialog.close();copyProfile(p);
  };
}
