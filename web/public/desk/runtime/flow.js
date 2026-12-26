"use strict";

// Render only observations reported by the selected run. A historical
// candidate's decision and a live condition are distinct points in time.
const QuantFlow=(()=>{
  const {clock,num,dir}=QuantEvidence;
  const sideOf=v=>v===1||v==="long"?"long":v===-1||v==="short"?"short":"";
  const tone=v=>v===true?"met":v===false?"miss":"idle";
  const badge=(name,status)=>{
    const tag=el("span",name,"flow-status");
    tag.dataset.tone=status;
    return tag;
  };
  function path(steps,label){
    const bar=el("ol",null,"flow-path");
    bar.setAttribute("aria-label",label);
    for(const [i,[name,value,status]] of steps.entries()){
      const point=el("li");
      point.dataset.tone=status;
      const top=el("span",null,"flow-path-top");
      top.append(el("i",String(i+1).padStart(2,"0")),el("span",name));
      point.append(top,el("strong",value));
      bar.append(point);
    }
    return bar;
  }
  // Only describe modules enabled in this strategy. Their configuration
  // must not be confused with the verdict on a particular observation.
  function routing(profile){
    const c=profile?.components,screen=c?.screen;
    if(!c)return null;
    const modules=[];
    if(screen?.basis)modules.push("跨合约基差");
    if(screen?.direction)modules.push("方向校准");
    if(screen?.rules?.length)modules.push("信号调整 · "+screen.rules.length+" 条");
    if(c.confirmation)modules.push("波动确认");
    if(!modules.length)return null;
    const route=el("ol",null,"flow-route");
    route.setAttribute("aria-label","策略配置的信号处理步骤");
    for(const name of ["因子初筛",...modules])route.append(el("li",name));
    return route;
  }
  function projection(v){
    const p=v.progress;
    const wrapper=el("div",null,"flow-projection");
    const stages=[["候选信号",p?.signals],["筛选通过",p?.selected],["确认入场",p?.accepted]];
    wrapper.append(path(stages.map(([label,n])=>[label,num(n),n>0?"met":"idle"]),"累计信号筛选"));
    const latest=v.recent;
    if(latest?.at){
      const row=el("div",null,"flow-last");
      row.append(el("span","最近候选"),badge(dir(sideOf(latest.side)),sideOf(latest.side)),el("time",clock(latest.at)));
      wrapper.append(row);
    }
    return wrapper;
  }
  function decision(s){
    const e=s.evidence,order=e?.order;
    const confirmed=e?.source==="calibrated";
    const gate=v=>v==null?"未记录":QuantEvidence.passes(v);
    const steps=confirmed?
      [["信号方向",dir(s.side),sideOf(s.side)],["信号价",num(e.price),"idle"]]:
      [["市场过滤",gate(e?.market),tone(e?.market)],["方向条件",gate(e?.direction),tone(e?.direction)]];
    steps.push(["策略判定",s.allowed==null?QuantEvidence.label(s):gate(s.allowed),tone(s.allowed)],
      ["委托",order?num(order.lots)+" 手":e?"未委托":"未记录",order?"met":"idle"]);
    return path(steps,"所选信号的判定过程");
  }
  function expression(text,defs){
    const source=text||"—";
    const frames={cur:"当前",prev:"上一根",bar:"过滤后收盘",hour:"1 小时收盘"};
    const names=new Map((Array.isArray(defs)?defs:[]).map(d=>[d.id,d.name||d.id]));
    const display=source.replace(/(?<![.\w])price\b/g,"当前价").replace(/\b(cur|prev|bar|hour|m\d+)\.([A-Za-z_]\w*)\b/g,(key,frame,id)=>{
      const name=names.get(id);
      if(!name)return key;
      const tag=frames[frame]||frame.slice(1)+" 分钟";
      return frame==="cur"?name:tag+" · "+name;
    });
    if(display===source)return el("code",source);
    const value=el("span",display,"flow-expression");
    value.title=source;
    value.setAttribute("aria-label",display+"，原式 "+source);
    return value;
  }
  function conditions(group,items,verdict,title,side,empty,defs=[],depth=0){
    const rows=group?.rows||[];
    const n=Math.max(rows.length,items?.length||0);
    const scored=group?.mode==="score";
    const item=i=>{
      const value=items?.[i]?.items?items[i].passed:items?.[i];
      return value==null||scored?value:!!value;
    };
    const passed=items?.filter((_,i)=>item(i)===true).length||0;
    const known=items?.filter((_,i)=>typeof item(i)==="boolean").length||0;
    const logic=({all:"全部成立",any:"任一成立",count:"至少 "+group?.threshold+" 项",score:"加权分 ≥ "+group?.threshold})[group?.mode];
    const box=el("section",null,"flow-rules qx-checks");
    box.dataset.side=side||"";
    const heading=el("div",null,"flow-rule-head");
    heading.append(el("strong",title));
    if(n&&logic)heading.append(el("small",logic));
    const summary=verdict==null?(items?"缺值":"待评估"):verdict?"已通过":"未通过";
    heading.append(badge(summary,tone(verdict)));
    box.append(heading);
    if(!n){box.append(el("small",empty,"form-note"));return box;}
    if(!scored&&known){
      const status=el("div",null,"flow-conditions");
      const count=el("span",passed+" / "+n+" 项成立");
      const bars=el("div");
      bars.setAttribute("aria-hidden","true");
      for(let i=0;i<n;i++){
        const part=el("i");
        part.dataset.tone=tone(item(i));
        bars.append(part);
      }
      status.append(bars,count);
      box.append(status);
    }
    for(let i=0;i<n;i++){
      const row=rows[i],v=items?.[i];
      if((row?.group||v?.items)&&depth<10){
        box.append(conditions(row?.group,v?.items,v?.passed,"子条件 "+(i+1),null,empty,defs,depth+1));
        continue;
      }
      const line=el("div",null,"flow-condition");
      line.dataset.tone=scored?"idle":tone(item(i));
      line.append(el("span",String(i+1).padStart(2,"0")),expression(row?.formula||"条件 "+(i+1),defs));
      if(items)line.append(badge(scored?num(v)+" × "+num(row?.weight):v==null?"缺值":v?"成立":"未成立",line.dataset.tone));
      box.append(line);
    }
    return box;
  }
  function checkpoint(m){
    if(!m.job?.result)return "data";
    const v=m.activity?.requirements;
    if(!m.task)return m.job.result.signals?.length?"signal":"regime";
    if(!m.active||m.task.error)return "monitor";
    if(m.activity?.view?.pending||v?.matching?.pending||v?.long?.pending||v?.short?.pending)return "execution";
    if(!v||v.valid===false||v.warmed===false)return "data";
    if(v.paused||v.liquidating||v.long?.lots||v.short?.lots||v.allocation?.lots||v.allocations?.some(x=>x.lots))return "monitor";
    if(v.flagged||v.long?.market===false&&v.short?.market===false)return "regime";
    return "signal";
  }
  return {projection,decision,conditions,checkpoint,routing};
})();
