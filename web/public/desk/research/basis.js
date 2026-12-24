"use strict";

// A research order can depend on *one* published report. Keep the reference
// out of editable strategies so exporting a profile never leaks account data.
const QuantBasis=(()=>{
  const field=document.getElementById("qx-basis");
  const label=document.getElementById("qx-basis-field");
  const hint=document.getElementById("qx-basis-hint");
  let current="",version=0,pending="";
  function required(p){
    const pos=p?.custom_position;
    const size=p?.execution_modules?.sizing||p?.rules?.sizing||pos?.sizing;
    if(size)return ["historical","settled"].includes(size.method)||size.method==="kelly"&&size.min_trades!=null;
    return pos?.kelly?.mode==="forecast"&&!pos.fixed_notional_usdt&&document.getElementById("research-win-rate").value==="";
  }
  function reset(){
    version++;current=pending="";
    field.disabled=label.hidden=true;
    field.replaceChildren();
  }
  async function sync(p){
    if(!required(p)){reset();return;}
    const symbol=document.getElementById("symbol").value;
    const key=[p.id,symbol,QuantDesk.selected()].join("/");
    if(key===current)return;
    const token=++version;
    current=key;
    field.disabled=label.hidden=false;
    field.replaceChildren(new Option("读取已完成回测…",""));
    hint.textContent="";
    try{
      const {reports}=await QuantDesk.read("runners");
      if(token!==version)return;
      const options=reports.filter(r=>r.source===QuantDesk.selected()&&r.symbol===symbol);
      field.replaceChildren(new Option("选择同策略的回测报告",""));
      for(const r of options){
        const item=new Option([r.name,r.start.slice(0,10)+" 至 "+r.end.slice(0,10),r.sample_seconds+" 秒",r.id.slice(0,8)].join(" · "),r.id);
        field.add(item);
      }
      hint.textContent=options.length?"仅使用信号之前已经结算的样本。提交时核对信号、风控、合约、周期与成本。":"请先用相同的交易规则和固定仓位运行一份回测，再选择历史凯利。";
      if(pending)field.value=pending;
    }catch(e){
      if(token!==version)return;
      field.replaceChildren(new Option("读取失败",""));
      hint.textContent=e.message;current="";
    }
  }
  function restore(id){
    pending=id||"";
    field.value=pending;
  }
  function value(){
    if(label.hidden)return null;
    if(!field.value)throw Error("请在「更多回测设置」中选择一份同策略报告作为凯利样本。");
    return field.value;
  }
  return {sync,reset,restore,value};
})();
