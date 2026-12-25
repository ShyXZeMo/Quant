"use strict";

// Use values frozen by the engine, including prices at the signal, not those
// in the chart at the time the user opens the inspector.
const QuantEvidence = (() => {
  const make=(tag,text,cls)=>{
    const el=document.createElement(tag);
    if(text!=null)el.textContent=text;
    if(cls)el.className=cls;
    return el;
  };
  const precision=new Intl.NumberFormat("zh-CN",{maximumSignificantDigits:9});
  const num=v=>Number.isFinite(v)?precision.format(v):"—";
  const when=new Intl.DateTimeFormat("zh-CN",{timeZone:"Asia/Shanghai",month:"2-digit",day:"2-digit",hour:"2-digit",minute:"2-digit",second:"2-digit",hour12:false});
  const clock=t=>Number.isFinite(t)?when.format(t*1000):"—";
  const dir=s=>({long:"做多",short:"做空"})[s]||"—";
  const action=a=>({open:"开仓",close:"平仓",add:"加仓",reduce:"减仓",exit:"平仓"})[a]||a;
  const reason=r=>({stop:"触发止损",target:"目标止盈",trailing:"跟踪止盈",stop_loss:"触发止损",take_profit:"目标止盈",
    signal:"策略入场",formula:"公式退出",liquidation:"保证金不足",giveback:"盈利回吐",time_limit:"持仓到期",maintenance:"保证金保护",pullback:"回调入场",rule:"公式退出",opposite:"方向反转",trail:"跟踪止盈",max_age:"持仓到期",reduction:"分仓减仓",net_target:"净收益目标",tail:"止盈保留尾仓",weak:"弱势反弹锁盈",recovery:"恢复分级减仓",lot_reduce:"分仓减仓",lot_stop:"分仓止损",lot_take:"分仓止盈"})[r]||r||"—";
  const label=s=>s?.evidence?.reason||(s?.allowed?"通过":"未通过");
  const source=value=>value==="public"?"公开行情":value==="sample"?"示例行情":"本地归档";
  const passes=v=>v==null?"缺值":v?"通过":"未通过";
  function facts(entries,cls="qx-facts"){
    const box=make("dl",null,cls);
    for(const [k,v,color] of entries){
      const col=make("div");col.append(make("dt",k),make("dd",v??"—",color));box.append(col);
    }
    return box;
  }
  function table(columns,rows){
    const wrap=make("div",null,"holding-scroll qx-table"),table=make("table"),head=table.createTHead().insertRow();
    for(const x of columns){const th=make("th",x);th.scope="col";head.append(th);}
    const tbody=table.createTBody();
    for(const row of rows){
      const tr=tbody.insertRow();
      for(const x of row){
        const td=tr.insertCell();
        if(x instanceof Node)td.append(x);
        else td.textContent=x??"—";
      }
    }
    wrap.append(table);return wrap;
  }
  function logic(g){
    return ({all:"全部成立",any:"任一成立",count:"至少 "+g?.threshold+" 项",score:"加权分 ≥ "+g?.threshold})[g?.mode]||"";
  }
  function checks(group,items,verdict,title){
    const block=make("div",null,"qx-checks");
    block.append(make("b",[title,logic(group),passes(verdict)].filter(Boolean).join(" · ")));
    if(!items?.length)block.append(make("span","未设置额外筛选条件","form-note"));
    for(const [i,value] of (items||[]).entries()){
      const row=group?.rows?.[i];
      if(value?.items){block.append(checks(row?.group,value.items,value.passed,"子条件 "+(i+1)));continue;}
      const line=make("div",null,"qx-rule"),scored=group?.mode==="score";
      line.append(make("span",scored?num(value)+" × "+num(row?.weight):passes(value),value==null?"":scored?"":value?"positive":"negative"),
        make("code",row?.formula||"条件 "+(i+1)));
      block.append(line);
    }
    return block;
  }
  function indicators(s,profile){
    const defs=profile?.computed||profile?.rules?.indicator_library||profile?.indicator_library||[];
    const values=Object.entries(s?.evidence?.indicators||{});
    const frames=[...new Set(values.flatMap(([,v])=>Object.keys(v)))];
    const titles={cur:"当前",prev:"上根收盘",bar:"过滤后收盘",hour:"1 小时收盘"};
    frames.sort((a,b)=>["cur","prev","bar","hour"].indexOf(a)-["cur","prev","bar","hour"].indexOf(b));
    const rows=values.map(([id,val])=>{
      const d=defs.find(x=>x.id===id);
      const caption=make("span",d?.name||id);caption.title=id;
      return [caption,...frames.map(f=>num(val[f])),d?.expression||id];
    });
    return table(["指标",...frames.map(f=>titles[f]||(/^m\d+$/.test(f)?f.slice(1)+" 分钟":f)),"公式"],rows);
  }
  function qualification(e,profile){
    const q=e.qualification,v=q.setup,c=q.confirmation;
    const box=make("div",null,"qx-checks");
    box.append(make("b",[v?"5 分钟条件":"方向信号",e.primary?"允许首仓":"仅可加仓",clock(q.at)].join(" · ")));
    const names={firm:"5 分钟反转",aligned:"1 小时与 4 小时同向",adx:"小时 ADX",
      vol_ratio:"5 分钟量比",pullback:"趋势回调",room:"剩余空间 / ATR",votes:"振荡指标票数",
      recent:"近期同向信号",burst:"放量突破",rsi_bias:"RSI 偏离",atr_pct:"主周期 ATR %",side:"方向值"};
    box.append(facts([["候选价",num(q.price)],["主周期 ATR",num(q.atr)],["仓位系数",num(e.grade)]]));
    if(v){
      const rules=profile?.rules?.execution?.setup;
      for(const [key,title] of [["primary","首仓条件"],["additional","额外加仓条件"]]){
        const line=make("div",null,"qx-rule");
        line.append(make("span",title+" · "+passes(v[key]),v[key]?"positive":"negative"));
        if(rules?.[key])line.append(make("code",rules[key]));
        box.append(line);
      }
      box.append(facts(Object.entries(names).map(([key,title])=>[title+" · "+key,num(v[key])])));
    }
    if(c){
      const test=(x,min)=>num(x)+" ≥ "+num(min);
      const retest=c.kind==="retest";
      box.append(make("b",["1 分钟确认",retest?"回踩反弹":"直接突破",clock(c.at)].join(" · ")),
        facts([["确认收盘价",num(c.close)],["前一分钟突破位",num(c.level)],
          [retest?"回踩深度 / ATR":"突破区间 / ATR",test(c.depth_atr,c.min_depth_atr)],
          ["反弹幅度 / ATR",test(c.rebound_atr,c.min_rebound_atr)]]));
    }
    return box;
  }
  function details(s,profile,groups){
    const e=s.evidence||{},g=groups||profile?.rules?.groups||profile?.decision_rules?.groups,order=e.order;
    const body=make("section",null,"qx-evidence");
    body.append(facts([["信号时间 · 北京",clock(s.ts)],["可见时间",clock(s.visible_at)],["方向",dir(s.side)],["判定",label(s)],
      ["信号价",num(e.price)],["权益 · USDT",num(e.equity)],["委托手数",num(order?.lots)],["止损距离",Number.isFinite(order?.stop_pct)?num(order.stop_pct)+"%":"—"]]));
    if(e.source==="calibrated"){
      body.append(facts([["信号序号",e.id],["标记价格",num(e.mark)],["信号 ATR",num(e.atr)],
        ["计划手数",num(order?.plan_lots)],["风险预算 · USDT",num(order?.risk_budget)],
        ["首仓命中规则",order?.tags?.join(" / ")||"—"]]));
      if(e.features&&Object.keys(e.features).length)body.append(make("h4","信号时已知的特征"),facts(Object.entries(e.features).map(([name,value])=>[name,num(value)])));
      return body;
    }
    if(s.evidence){
      if(e.staged){
        const v=e.staged,i=v.intent,m=profile?.execution_modules;
        const linked=m?.market?.filter==="basis"||m?.entry?.entry==="adaptive"||m?.allocation?.weighting==="model";
        body.append(facts([["原始信号",dir(v.original)+" · "+clock(v.pulse_at)],["方向修正分",num(v.rank)],
          ["基差分位",num(v.percentile)],["4 小时相对涨跌",linked?num(v.relative*100)+"%":"—"],["信号 ATR",num(v.atr)],
          ["入场确认",v.waiting||(v.confirmed?"预警已确认":v.pulse_at<s.ts?"回踩已确认":"直接判断")],
          ["计划仓位",i?(i.reduced?"缩量至 20%":"足额"):"—"],["允许追加",i?(i.reserve?"是":"否"):"—"]]));
      }
      if(e.qualification)body.append(qualification(e,profile));
      if(e.events)body.append(facts([["事件方向分",num(e.events.score)],["事件风险",num(e.events.risk)],
        ["事件可信度 %",num(e.events.confidence)],["有效事件数",num(e.events.count)],
        ["最近事件 · "+(e.events.minutes?"分钟":"秒"),num(e.events.age)],["公布与预期差",num(e.events.surprise)]]));
      if(e.scores?.direction_score!=null)body.append(facts([["方向分",num(e.scores.direction_score)],["市场分",num(e.scores.regime_score)],["市场状态",({"1":"上涨","0":"震荡","-1":"下跌"})[e.scores.trend]],["5 分钟 ATR",num(e.scores.atr_pct)+"%"]]));
      const context=e.qualification?.setup||e.qualification?.at<s.ts||e.staged?.pulse_at<s.ts||e.staged&&e.staged.original!==s.side;
      body.append(checks(g?.market,e.market_checks,e.market,"市场过滤"),
        checks(g?.[s.side],e.conditions,e.direction,context?"当前时刻的方向条件 · 供对照":"入场条件"),indicators(s,profile));
    }
    return body;
  }
  function inspector(signals,profile,total,groups,jobId){
    const box=make("details",null,"qx-inspector"),n=signals.length;
    box.append(make("summary","开仓依据 · "+total+" 次候选信号"));
    if(!n){box.append(make("p","此回测区间没有候选信号。","form-note"));return box;}
    const menu=make("select");menu.setAttribute("aria-label","选择候选信号");
    const counts=make("p","","form-note"),host=make("div");
    const controls=make("div",null,"qx-actions qx-tools");
    const newer=make("button","上一页","text-link"),older=make("button","更早记录","text-link"),index=make("span","","qx-source-note");
    newer.type=older.type="button";
    controls.append(newer,index,older);
    const stack=[];
    let current;
    function choosePage(rows,before){
      const reasons=new Map();current={before,rows};menu.replaceChildren();
      for(let i=rows.length-1;i>=0;i--){
        const s=rows[i],note=label(s);
        reasons.set(note,(reasons.get(note)||0)+1);
        menu.add(new Option(clock(s.ts)+" · "+dir(s.side)+" · "+note,i));
      }
      menu.onchange=()=>host.replaceChildren(details(rows[+menu.value],profile,groups));
      counts.textContent=(total>rows.length?"本页　":"")+[...reasons].map(([s,c])=>s+" "+c+" 次").join("　");
      index.textContent=(before+1)+"–"+(before+rows.length)+" / "+total;
      older.hidden=before<=0;
      newer.hidden=!stack.length;
      controls.hidden=older.hidden&&newer.hidden;
      if(box.open)menu.onchange();
    }
    async function load(before,back=false){
      older.disabled=newer.disabled=true;
      try{
        const data=before===total?{signals,before:total-n}:await QuantDesk.read("job/evidence?id="+encodeURIComponent(jobId)+"&before="+before);
        if(back)stack.pop();else stack.push(current.before+current.rows.length);
        choosePage(data.signals,data.before);
      }catch(error){counts.textContent=error.message;}
      finally{older.disabled=newer.disabled=false;}
    }
    older.onclick=()=>load(current.before);
    newer.onclick=()=>load(stack.at(-1),true);
    box.ontoggle=()=>{if(box.open&&!host.childElementCount)menu.onchange();};
    box.append(controls,counts,menu,host);
    choosePage(signals,total-n);
    return box;
  }
  return {num,clock,dir,reason,action,label,facts,table,details,indicators,checks,inspector,source,passes};
})();
