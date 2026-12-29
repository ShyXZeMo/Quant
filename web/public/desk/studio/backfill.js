"use strict";

// The strategy owns the ordered list. Chart selections and launch overrides
// expose unordered indicator baskets and cannot overwrite this setting.
const strategyBackfill=(()=>{
  const make=(tag,text)=>{
    const el=document.createElement(tag);
    if(text)el.textContent=text;
    return el;
  };
  const box=make("details"),summary=make("summary"),modes=make("div"),order=make("ol"),note=make("small");
  let selected=null,locked=false;
  box.id="strategy-backfill";box.className="qx-market-group";box.hidden=true;
  modes.setAttribute("role","group");modes.setAttribute("aria-label","历史行情补齐来源");
  order.setAttribute("aria-label","补齐优先级");
  box.append(summary,modes,order,note);
  function change(next){
    if(locked)return;
    selected=next;
    paint();
    box.dispatchEvent(new Event("change",{bubbles:true}));
  }
  for(const [v,label] of [["auto","自动"],["off","关闭"],...QuantExecution.venues]){
    const button=make("button",label);
    button.type="button";button.value=v;
    button.onclick=()=>{
      if(v==="auto")return change(null);
      if(v==="off")return change([]);
      const current=selected||[];
      change(current.includes(v)?current.filter(k=>k!==v):[...current,v]);
    };
    modes.append(button);
  }
  function move(v,i,delta){
    const text=delta<0?"上移":"下移",at=i+delta;
    const b=make("button",delta<0?"↑":"↓");
    b.type="button";
    b.title=text+" "+QuantDesk.platform(v);
    b.setAttribute("aria-label",b.title);
    b.disabled=locked||at<0||at>=selected.length;
    b.onclick=()=>{
      const copy=selected.slice();
      [copy[at],copy[i]]=[copy[i],copy[at]];
      change(copy);
      order.children[at]?.querySelector("button:not(:disabled)")?.focus({preventScroll:true});
    };
    return b;
  }
  function paint(){
    summary.textContent="跨平台补齐 · "+QuantExecution.backfillLabel(selected);
    for(const b of modes.children){
      const active=b.value==="auto"?selected===null:b.value==="off"?selected?.length===0:selected?.includes(b.value);
      b.disabled=locked;b.setAttribute("aria-pressed",String(!!active));
    }
    order.replaceChildren();
    (selected||[]).forEach((v,i)=>{
      const li=make("li");
      li.append(make("span",String(i+1)),make("strong",QuantDesk.platform(v)),move(v,i,-1),move(v,i,1));
      order.append(li);
    });
    order.hidden=!selected?.length;
    note.textContent=(selected===null?"自动按周期选择可用市场。":selected.length?"按优先级逐段补齐，跳过原平台和不支持该周期的平台。":"只读原平台行情，缺少 K 线时停止回测。")+
      "仅用于公开历史 K 线。可多选并调整顺序。持仓量、资金费、标记价格和实盘成交不受影响。";
  }
  function reset(profile){
    selected=profile?.backfill_exchanges?.slice()??null;
    box.open=false;
    paint();
  }
  function sync(visible,disabled){
    box.hidden=!visible;
    if(locked!==disabled){locked=disabled;paint();}
  }
  return {box,reset,sync,params:()=>selected===null?{}:{backfill_exchanges:selected.slice()}};
})();
