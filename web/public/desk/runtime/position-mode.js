"use strict";

// The account is the only side of the comparison that may change. Only the
// explicit accept button resolves true. Escape and parent teardown cancel.
const QuantPosition=(()=>{
  const get=id=>document.getElementById("batch-position-"+id);
  const dialog=get("dialog"),accept=get("accept"),back=get("cancel");
  const scope={
    gate:"USDT 永续合约",
    bitget:"统一账户的合约",
    okx:"永续及交割合约",
    binance:"U 本位和币本位合约"
  };
  function name(mode){
    return mode==="dual"?"双向持仓":mode==="single"?"单向持仓":"";
  }
  function change(from,to){
    return name(from)&&name(to)&&from!==to?{from,to}:undefined;
  }
  function validate(changes,accounts,to,symbol,marginCode){
    const seen=new Set();
    for(const p of changes){
      const item=accounts.find(t=>t.a.id===p.account_id),a=item?.a;
      if(!a||seen.has(a.id)||!name(p.from)||p.from!==a.snapshot.mode||!name(p.to)||p.to!==to||
        p.symbol!==symbol||p.leverage!==item.leverage.valueAsNumber||
        !["isolated","crossed"].includes(p.margin)||(marginCode(a.exchange)&&marginCode(a.exchange)!==p.margin)||
        !Array.isArray(p.current)||p.current.length>2||p.current.some(l=>!Number.isFinite(l.leverage)||
          l.leverage_max!=null&&(!Number.isFinite(l.leverage_max)||l.leverage_max<p.leverage)||
          !["isolated","crossed"].includes(l.margin)))
        throw Error("交易所核对结果与当前账户或启动参数不同，请重新核对。");
      seen.add(a.id);
    }
    if(accounts.some(({a})=>a.snapshot.mode!==to&&!seen.has(a.id)))throw Error("持仓模式核对不完整。");
  }
  function row({a,from,to,symbol,current,margin,leverage}){
    const card=el("li",null,"mode-account");
    const identity=el("div",null,"mode-identity");
    const title=el("span");
    title.append(el("strong",a.label),el("small",QuantDesk.platform(a.exchange)+" · "+symbol+(from===to?"":" · "+scope[a.exchange])));
    identity.append(QuantVisual.venue(a),title);
    card.append(identity);
    const add=(label,before,after)=>{
      const path=el("div",null,"mode-path");
      path.append(el("small",label),el("span",before),el("span","→"),el("b",after));
      card.append(path);
    };
    if(from!==to)add("持仓",name(from),name(to));
    const label=m=>m==="crossed"?"全仓":"逐仓";
    const values=f=>Array.from(new Set(current.map(f))).join(" / ")||"未设置";
    if(!current.length||current.some(l=>l.margin!==margin))add("保证金",values(l=>label(l.margin)),label(margin));
    const levels=current.map(l=>l.leverage?l.leverage+"×":"交易所上限");
    if(levels.length===2&&levels[0]!==levels[1]){
      // Bitget may return an unlabelled array. Never guess its side order.
      if(a.exchange==="bitget")add("双向杠杆",levels.join(" / "),leverage+"×");
      else ["多单杠杆","空单杠杆"].forEach((key,i)=>{
        if(current[i].leverage!==leverage)add(key,levels[i],leverage+"×");
      });
    }else if(!levels.length||current[0].leverage!==leverage)add("杠杆",levels[0]||"未设置",leverage+"×");
    if(from!==to)card.append(el("small","切换后复核 "+label(margin)+" · "+leverage+"×，如有变化一并调整","mode-restore"));
    if(a.exchange==="gate"){
      const ceilings=current.map(l=>l.leverage_max).filter(Number.isFinite);
      const tier=ceilings.length?" · 当前风险档位上限 "+Math.min(...ceilings)+"×":"";
      const readback=to==="dual"?" · 按合约设置杠杆，回读多空两侧":"";
      card.append(el("small",symbol+" · "+label(margin)+" · 目标 "+leverage+"×"+tier+readback,"mode-restore"));
    }
    if(margin==="crossed"&&a.exchange==="okx")
      card.append(el("small","杠杆调整可能影响 OKX 同一标的的其他全仓合约。","mode-risk"));
    return card;
  }
  function cancel(){
    if(dialog.open)dialog.close();
  }
  function confirm(changes,total,live,strategy){
    if(dialog.open||!changes.length)return Promise.resolve(false);
    const env=live?"实盘":"模拟盘";
    get("env").textContent=env;
    get("summary").textContent=strategy+" · 启动 "+total+" 户，调整 "+changes.length+" 户";
    get("list").replaceChildren(...changes.map(row));
    get("shared").hidden=!changes.some(p=>p.margin==="crossed");
    get("batch").hidden=total===1;
    accept.textContent="修改并启动"+env;
    return new Promise(resolve=>{
      let accepted=false;
      dialog.addEventListener("close",()=>{
        accept.onclick=null;
        get("list").replaceChildren();
        resolve(accepted);
      },{once:true});
      accept.onclick=()=>{accepted=true;dialog.close();};
      dialog.showModal();
      back.focus({preventScroll:true});
    });
  }
  back.onclick=cancel;
  return {name,change,confirm,cancel,validate};
})();
