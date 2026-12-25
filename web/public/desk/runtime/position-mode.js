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
  function row({a,from,to}){
    const card=el("li",null,"mode-account");
    const identity=el("div",null,"mode-identity");
    const title=el("span");
    title.append(el("strong",a.label),el("small",QuantDesk.platform(a.exchange)+" · "+scope[a.exchange]));
    identity.append(QuantVisual.venue(a),title);
    const path=el("div",null,"mode-path");
    path.append(el("span",name(from)),el("span","→"),el("b",name(to)));
    card.append(identity,path);
    return card;
  }
  function cancel(){
    if(dialog.open)dialog.close();
  }
  function confirm(changes,total,live,strategy){
    if(dialog.open||!changes.length)return Promise.resolve(false);
    const env=live?"实盘":"模拟盘";
    get("env").textContent=env;
    get("summary").textContent=strategy+" · 启动 "+total+" 户，切换 "+changes.length+" 户";
    get("list").replaceChildren(...changes.map(row));
    get("batch").hidden=total===1;
    accept.textContent="切换并启动"+env;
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
  return {name,change,confirm,cancel};
})();
