"use strict";

// A report is browsable in full. During playback only the matching prefix
// may contribute to the default list, including each trade's totals.
const researchOrders=(()=>{
  const pageSize=40;
  const formats=new Map();
  function money(n,k=8){
    if(!Number.isFinite(n))return "—";
    if(n!==0&&Math.abs(n)<10**-k){
      if(Math.abs(n)<1e-8)return n.toExponential(2);
      k=Math.min(8,1-Math.floor(Math.log10(Math.abs(n))));
    }
    if(!formats.has(k))formats.set(k,new Intl.NumberFormat("zh-CN",{maximumFractionDigits:k}));
    return formats.get(k).format(n);
  }
  const localTime=(ts,offset=28800)=>new Date(Math.round((ts+offset)*1000)).toISOString()
    .replace("T"," ").replace(/(?:\.000)?Z$/,"");
  function reportPeriod(job,symbol){
    const r=job?.result;
    if(!r||!symbol||r.archive_omitted)return null;
    const seconds=value=>typeof value==="string"?
      Date.parse(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2})?$/.test(value)?value+"Z":value)/1000:value;
    const start=seconds(r.oos_start??r.start_ts??r.start??job.start);
    const end=seconds(r.oos_end??r.end_ts??r.end??job.end);
    if(!Number.isSafeInteger(start)||!Number.isSafeInteger(end)||start<0||
      start>=end||start>=Date.now()/1000||end>8640000000000-86400)return null;
    return {symbol,start,end,exchange:job.exchange||"gate",archive:r.archive,sample:job.sample_seconds};
  }
  const leverage=f=>Number.isFinite(f.leverage)?money(f.leverage)+"×":
    Number.isFinite(f.leverage_cap)?"上限 "+money(f.leverage_cap)+"×":"";
  const profit=f=>Number.isFinite(f.pnl)?(f.pnl>0?"+":"")+money(f.pnl):"";
  function csv(fills){
    const rows=["成交时间 UTC,交易组,买卖,动作,成交价,数量,单位,手续费 USDT,盈亏 USDT,时刻口径,名义金额 USDT,基础保证金 USDT,杠杆倍数,杠杆上限,盈亏口径"];
    const value=x=>Number.isFinite(x)?String(x):"";
    for(const {fill:f,buy,label} of intradayStudy.indexFills(fills)){
      const unit=/^[\p{L}\p{N}]{1,95}$/u.test(f.unit||"")?f.unit:"";
      const group=/^\d+$/.test(f.trade_id||"")?f.trade_id:"";
      rows.push([localTime(f.ts,0),group,buy?"买入":"卖出",label,value(f.price),value(f.qty),unit,
        value(f.fee),value(f.pnl),f.at_close?"收盘观测":"模拟成交",value(f.notional),value(f.margin),
        value(f.leverage),value(f.leverage_cap),["毛盈亏","净盈亏","整笔净盈亏"].includes(f.pnl_basis)?f.pnl_basis:""].join(","));
    }
    return rows.join("\r\n");
  }
  function target(row,symbol,chart,period=null){
    const step=chart?.step||300;
    const until=Math.min((Math.floor(row.ts/step)+1)*step,period?.end??Infinity);
    return {ts:Math.floor(row.ts),until,symbol,exchange:period?.exchange||"gate",interval:chart?.interval||"5m"};
  }
  const isEntry=row=>row.fill.action==="open"||row.fill.action==="add";
  const isClosed=group=>group.at(-1).fill.action==="close";
  const tradeType=row=>(row.buy?"买入":"卖出")+row.label;
  const tone=n=>n>0?"order-win":n<0?"order-loss":"";
  const signed=(n,k)=>Number.isFinite(n)?(n>0?"+":"")+money(n,k):"—";
  function tradeSummary(group,complete=true){
    const entry=isEntry(group[0])?group[0]:null,exit=isClosed(group)?group.at(-1):null;
    const entries=group.filter(isEntry).map(row=>row.fill);
    const sum=(legs,key)=>legs.reduce((n,f)=>n+f[key],0);
    const known=key=>entry&&complete&&entries.every(f=>Number.isFinite(f[key])&&f[key]>0);
    const qty=known("qty")&&entries.every(f=>f.unit===entry.fill.unit)?sum(entries,"qty"):null;
    const notional=known("notional")?sum(entries,"notional"):null;
    const levels=new Set(entries.map(leverage));
    const level=levels.size>1?(known("leverage")?"多档":"见明细"):levels.values().next().value;
    let pnl=null,basis="";
    if(entry&&exit&&complete){
      const last=exit.fill;
      // Some engines settle the entire trade at the final close. Other
      // reports book individual legs. Gross and net amounts cannot be added.
      if(last.pnl_basis==="整笔净盈亏"&&Number.isFinite(last.pnl)){
        pnl=last.pnl;basis=last.pnl_basis;
      }else if(["毛盈亏","净盈亏"].includes(last.pnl_basis)){
        const exits=group.filter(row=>!isEntry(row)).map(row=>row.fill);
        if(exits.every(f=>Number.isFinite(f.pnl)&&f.pnl_basis===last.pnl_basis)){
          pnl=sum(exits,"pnl");basis=last.pnl_basis;
        }
      }
    }
    const pct=Number.isFinite(pnl)&&notional>0?pnl/notional*100:null;
    const status=!exit?(entry?"OPEN":group[0].label):pnl==null?"已平":pnl>0?"WIN":pnl<0?"LOSS":"FLAT";
    return {entry,exit,qty,unit:entry?.fill.unit,notional,level,pnl,pct,basis,status};
  }
  function create(engine,$,node,showOrders,showChart){
    let chart=null,job=null,rows=[],byIndex=new Map(),fills=[],symbol="",pending=null;
    let visible=true,page=0,selected=null,warning="",filtered=[],groups=[],descending=true;
    let book=null,lastList=null,lastDetail=null,selecting=null;
    const empty=[],filteredAt=new Map();
    const list=$("order-list"),detail=$("order-detail"),scope=$("order-scope"),side=$("order-side");
    const layer=$("layer-toggle"),sort=$("order-sort");
    const tape=globalThis.window?.ResearchPrints?.create($,node,money);
    const matches=()=>chart?.exchange===(job?.exchange||"gate")&&chart.symbol===symbol;
    const all=()=>scope.value==="all";
    const offset=()=>chart?.offset??28800;
    const matchingSide=row=>!side.value||side.value===row.fill.side;
    const qty=f=>money(f.qty)+(Number.isFinite(f.qty)&&f.unit?" "+f.unit:"");
    const setText=(id,value)=>{if($(id).textContent!==value)$(id).textContent=value;};

    function filterRows(){
      filtered=side.value?rows.filter(matchingSide):rows;
      filteredAt.clear();
      filtered.forEach((row,i)=>filteredAt.set(row.index,i));
      book=null;
    }
    function ledger(ready){
      // The engine reuses the index array until a fill enters or leaves
      // the candle window. Panning the chart never sorts the entire report.
      const source=all()?rows:ready?chart.indices:empty;
      if(book?.source===source)return book;
      let trades;
      if(all())trades=groups.filter(group=>matchingSide(group[0]));
      else{
        // Project only visible executions. A missing close must not merge
        // two positions when a later trade reuses the same report ID.
        const visibleGroups=new Map();
        for(const index of source){
          const row=byIndex.get(index);
          if(!row||!matchingSide(row))continue;
          if(!visibleGroups.has(row.group))visibleGroups.set(row.group,[]);
          visibleGroups.get(row.group).push(row);
        }
        trades=[...visibleGroups.values()];
      }
      trades.sort((a,b)=>{
        const aEnd=isClosed(a),bEnd=isClosed(b);
        if(aEnd!==bEnd)return aEnd?1:-1;
        const x=a.at(-1),y=b.at(-1);
        return (descending?-1:1)*(x.ts-y.ts||x.index-y.index);
      });
      const locations=new Map();
      let opens=0,adds=0;
      trades.forEach((group,i)=>group.forEach(row=>{
        locations.set(row.index,i);
        if(row.fill.action==="open")opens++;
        else if(row.fill.action==="add")adds++;
      }));
      book={source,trades,locations,opens,adds};
      return book;
    }

    function setLayer(on){
      visible=on;
      layer.setAttribute("aria-pressed",String(on));
      engine.setOrders(job?{symbol,exchange:job.exchange||"gate",fills,visible:on}:null);
    }
    function dated(tag,stamp){
      const time=node(tag,stamp.slice(5));
      time.prepend(node("span",stamp.slice(0,5),"order-year"));
      return time;
    }
    function drawDetail(row){
      detail.hidden=!row;
      detail.replaceChildren();
      detail.title="";
      if(!row)return;
      const f=row.fill,head=node("div",undefined,"order-detail-head"),stamp=localTime(f.ts,offset());
      head.append(node("b",tradeType(row),row.buy?"ir-gain":"ir-loss"),dated("time",stamp),
        node("span",money(f.price)),node("span","× "+qty(f)));
      detail.append(head);
      const position=node("p"),amounts=node("p");
      const lines=[[tradeType(row),stamp,"成交价 "+money(f.price),"数量 "+qty(f)].join(" · ")];
      const facts=[],settlement=[];
      if(Number.isFinite(f.notional)){
        position.append(node("span","金额 "+money(f.notional,2)));
        facts.push("名义金额 "+money(f.notional)+" USDT");
      }
      if(leverage(f)){
        position.append(node("span",leverage(f)));
        facts.push("杠杆 "+leverage(f));
      }
      if(Number.isFinite(f.margin)){
        position.append(node("span","保证金 "+money(f.margin,2)));
        facts.push("基础保证金 "+money(f.margin)+" USDT");
      }
      if(facts.length){detail.append(position);lines.push(facts.join(" · "));}
      if(profit(f)){
        const label=f.pnl_basis||"盈亏";
        amounts.append(node("span",label+" "+signed(f.pnl,4),tone(f.pnl)));
        settlement.push(label+" "+profit(f)+" USDT");
      }
      if(Number.isFinite(f.fee)){
        amounts.append(node("span","手续费 "+money(f.fee,4)));
        settlement.push("手续费 "+money(f.fee)+" USDT");
      }
      if(Number.isFinite(f.funding)&&f.funding!==0){
        amounts.append(node("span","资金费 "+signed(f.funding,4)));
        settlement.push("全笔资金费 "+money(f.funding)+" USDT，正数为支出");
      }
      if(f.fallback){amounts.append(node("small","首笔价补位"));lines.push("逐笔窗口不足，使用下一可成交首笔价。");}
      if(f.reason)amounts.append(node("small",QuantEvidence.reason(f.reason)));
      if(settlement.length||f.reason)detail.append(amounts);
      if(settlement.length)lines.push(settlement.join(" · "));
      if(f.pnl_basis==="整笔净盈亏")lines.push("整笔净盈亏已含此前减仓。");
      if(f.reason)lines.push(f.reason);
      detail.title=lines.join("\n");
    }
    function action(css,title,click){
      const button=node("button",undefined,css);
      button.type="button";button.onclick=click;button.title=title;
      return button;
    }
    function inspect(row){
      jump(row,{inspect:true});
      tape.open({symbol,exchange:job.exchange,fill:row.fill,label:tradeType(row),offset:offset(),quantity:qty(row.fill)});
    }
    function printButton(row,group=false){
      const title=group?"查看选中成交或首笔成交前后最多各 2 分钟，展开可逐笔选择":
        "查看"+tradeType(row)+" "+localTime(row.fill.ts,offset())+" 前后最多各 2 分钟";
      const button=action("order-prints",title,()=>inspect(group&&byIndex.get(selected)?.group===row.group?
        byIndex.get(selected):row));
      // A model version identifies both public replays and private snapshots.
      // Older reports only identified a plain public feed by its source key.
      const publicHistory=job?.public_history??(job?.source==="public");
      const supported=!job.result?.archive_omitted&&publicHistory===true&&QuantDesk.selected()==="public"&&
        ["gate","okx","bitget","binance"].includes(job?.exchange);
      button.textContent="查看逐笔";
      button.disabled=!supported;
      if(!supported)button.title=job.result?.archive_omitted?"精简备份未保留逐笔行情。":
        "该报告或当前行情源不提供公开逐笔。可直接选择成交定位报告 K 线。";
      button.setAttribute("aria-label",button.textContent+" · "+button.title);
      return button;
    }
    function drawFills(container,group,active,start=0){
      const head=node("div",undefined,"order-fill order-labels");
      for(const label of ["交易类型","时间 ↓","数量","成交价","金额","盈亏",""]){
        head.append(node("span",label));
      }
      container.replaceChildren(head);
      const end=Math.min(start+pageSize,group.length);
      for(let i=start;i<end;i++){
        const row=group[group.length-1-i],f=row.fill,stamp=localTime(f.ts,offset());
        const label=tradeType(row);
        const title=["定位成交",label,stamp,"数量 "+qty(f),"价格 "+money(f.price),leverage(f),
          Number.isFinite(f.notional)&&"金额 "+money(f.notional)+" USDT",
          profit(f)&&(f.pnl_basis||"盈亏")+" "+profit(f)+" USDT",f.reason].filter(Boolean).join(" · ");
        const fill=action("order-fill",title,()=>jump(row));
        fill.dataset.index=String(row.index);
        fill.setAttribute("aria-pressed",String(row.index===active));
        fill.setAttribute("aria-label",title);
        const dir=node("b",label,row.buy?"ir-gain":"ir-loss");
        const time=node("time",stamp.slice(11,19));
        time.prepend(dated("small",stamp.slice(0,10)));
        const size=node("span",qty(f));
        if(leverage(f))size.append(node("small",leverage(f)));
        const pnl=node("span",signed(f.pnl,4),tone(f.pnl));
        if(f.pnl_basis)pnl.append(node("small",f.pnl_basis));
        const go=node("span","↗","order-go");
        go.setAttribute("aria-hidden","true");
        fill.append(dir,time,size,node("span",money(f.price)),node("span",money(f.notional,2)),pnl,go);
        if(tape&&!job?.preview){
          const execution=node("div",undefined,"order-exec");
          execution.append(fill,printButton(row));
          container.append(execution);
        }else container.append(fill);
      }
      if(group.length>pageSize){
        const more=node("div",undefined,"order-fill-pages");
        const step=(label,delta)=>{
          const button=action("",label,()=>drawFills(container,group,active,start+delta));
          button.textContent=label;button.disabled=start+delta<0||start+delta>=group.length;
          return button;
        };
        more.append(step("上一页",-pageSize),node("span",(start+1)+"–"+end+" / "+group.length),step("下一页",pageSize));
        container.append(more);
      }
    }
    function revealInList(item){
      if(!item)return;
      const top=item.offsetTop,bottom=top+item.offsetHeight;
      if(top<list.scrollTop||item.offsetHeight>list.clientHeight)list.scrollTop=top;
      else if(bottom>list.scrollTop+list.clientHeight)list.scrollTop=bottom-list.clientHeight;
    }
    function tradeRow(group){
      const first=group[0],f=first.fill,long=f.side==="long";
      const summary=tradeSummary(group,group.at(-1).ordinal===group.length);
      const {entry,exit,notional,level,pnl,pct,basis,status}=summary;
      const number=f.trade_id||String(first.index+1);
      const wrap=node("div",undefined,"order-trade"),line=node("div",undefined,"order-line");
      const inner=node("div",undefined,"order-fills");
      inner.hidden=true;inner.id="trade-fills-"+first.index;
      const title=[number,long?"多仓":"空仓",tradeType(first)+" "+localTime(f.ts,offset()),
        exit&&exit!==first&&tradeType(exit)+" "+localTime(exit.fill.ts,offset()),"入场数量 "+qty(summary),level,
        Number.isFinite(notional)&&"入场金额 "+money(notional)+" USDT",
        basis&&basis+" "+signed(pnl)+" USDT",Number.isFinite(pct)&&"盈亏 / 入场金额 "+signed(pct,4)+"%"
      ].filter(Boolean).join(" · ");
      const main=action("order-row",title,()=>jump(first));
      main.dataset.index=String(first.index);
      main.setAttribute("aria-label","定位 "+title);
      const id=node("span",number,"order-id");
      const arrow=node("b",long?"↗":"↘",long?"ir-gain":"ir-loss");
      arrow.title=long?"多仓":"空仓";
      id.append(arrow,node("small",status,"order-badge "+tone(pnl)));
      const dates=node("span",undefined,"order-times");
      for(const row of [entry,exit||(!entry&&first)]){
        const stamp=row?localTime(row.fill.ts,offset()):"";
        const time=node("time",stamp?stamp.slice(5,16):"—");
        if(stamp){
          time.title=stamp;
          time.prepend(node("span",stamp.slice(0,5),"order-year"));
          time.append(node("span",stamp.slice(16,19),"order-seconds"));
        }
        dates.append(time);
      }
      const size=node("span",qty(summary),"order-size");
      size.append(node("small",level||"—"));
      const amount=node("span",money(notional,2),"order-value");
      const gain=node("span",(basis==="毛盈亏"?"毛 ":"")+signed(pnl,2),"order-profit "+tone(pnl));
      gain.append(node("small",Number.isFinite(pct)?signed(pct,2)+"%":"—"));
      main.append(id,dates,size,amount,gain);
      const toggle=action("order-toggle","",()=>{
        expand(inner.hidden);
        if(!inner.hidden)revealInList(wrap);
      });
      toggle.setAttribute("aria-controls",inner.id);
      main.setAttribute("aria-pressed","false");
      line.append(toggle,main);wrap.append(line,inner);list.append(wrap);
      if(tape&&!job?.preview)line.append(printButton(first,true));
      let active=null;
      function expand(open){
        inner.hidden=!open;
        toggle.title=(open?"收起":"展开")+"交易 "+number+" 的 "+group.length+" 笔成交";
        toggle.setAttribute("aria-label",toggle.title);
        toggle.setAttribute("aria-expanded",String(open));
        if(open){
          const at=active==null?0:group.length-1-group.findIndex(row=>row.index===active);
          drawFills(inner,group,active,Math.floor(at/pageSize)*pageSize);
        }else inner.replaceChildren();
      }
      expand(false);
      return (index,reveal)=>{
        if(index!==active||reveal){
          active=index;
          expand(!inner.hidden||reveal);
        }
        main.setAttribute("aria-pressed",String(active!=null));
      };
    }
    function drawRows(reveal,follow){
      const {trades,locations}=book,pos=locations.get(selected);
      const maxPage=Math.max(0,Math.ceil(trades.length/pageSize)-1);
      if(reveal&&pos!=null)page=Math.floor(pos/pageSize);
      page=Math.min(page,maxPage);
      if(follow)page=Math.floor((locations.get(chart.indices.at(-1))||0)/pageSize);
      const key=[offset(),page].join("|");
      const changed=lastList?.book!==book||lastList.key!==key;
      if(changed){
        const items=new Map();
        lastList={key,book,items};
        list.replaceChildren();
        for(let i=page*pageSize;i<Math.min(trades.length,(page+1)*pageSize);i++){
          items.set(i,tradeRow(trades[i]));
        }
      }
      if(changed||reveal||lastList.selected!==selected){
        if(lastList.pos!==pos)lastList.items.get(lastList.pos)?.(null,false);
        lastList.items.get(pos)?.(selected,reveal);
        lastList.selected=selected;lastList.pos=pos;
      }
      const onPage=lastList.items.has(pos);
      const detailKey=[offset(),onPage?selected:""].join("|");
      if(lastDetail!==detailKey){
        drawDetail(onPage?byIndex.get(selected):null);
        lastDetail=detailKey;
      }
      $("order-pages").hidden=!maxPage;
      $("order-page-back").disabled=!page;
      $("order-page-next").disabled=page>=maxPage;
      setText("order-page",(page+1)+" / "+(maxPage+1));
      if(reveal&&selected!=null||follow){
        const index=follow?chart.indices.at(-1):selected;
        const first=trades[locations.get(index)]?.[0].index;
        const item=list.querySelector('.order-fill[data-index="'+index+'"]')||
          list.querySelector('.order-row[data-index="'+first+'"]');
        revealInList(item);
      }
    }
    function render(reveal=false,follow=false){
      layer.hidden=!rows.length||!!job?.result?.archive_omitted;
      if(!job)return;
      const zone=offset()?"UTC+8":"UTC";
      const ready=matches()&&chart.status==="ready";
      const {trades,locations,opens,adds}=ledger(ready);
      setText("order-window",chart?.browse?"已加载窗口":"已播放窗口");
      const entries=adds?" · "+(opens+adds)+" 次入场（首仓 "+opens+"，加仓 "+adds+"）":"";
      setText("order-context",symbol+" · "+zone+" · "+trades.length+" 笔交易 · "+locations.size+" 笔成交"+entries);
      let message=warning;
      if(!rows.length)message=job.result.order_note||"这份报告没有可标注的成交。";
      else if(!filtered.length)message="此方向没有成交。";
      else if(job.result.archive_omitted)message="已还原全部成交。逐根回放需补回原始行情归档。";
      else if(!message){
        if(!matches())message="图表平台或合约与报告不同。点「首笔」定位报告行情。";
        else if(chart.status==="loading")message="正在加载行情…";
        else if(chart.status==="error")message=chart.message;
        else if(!visible)message="图表标记已隐藏，点选订单可重新显示。";
        else if(!trades.length)message="当前窗口没有匹配成交。点「首笔」定位报告行情。";
        else if(all()&&!chart.browse)message="包含回放时刻之后的成交。点选可跳转。";
      }
      setText("order-message",message);
      setText("order-note",rows.length?["模拟成交 · 盈亏单位 USDT，百分比按累计入场金额计算。",job.result.order_note].filter(Boolean).join(" "):"");
      $("first-order").disabled=!filtered.length||pending!=null;
      $("prev-order").disabled=pending!=null||!adjacent(-1);
      $("next-order").disabled=pending!=null||!adjacent(1);
      drawRows(reveal,follow);
    }
    function focus({index,fromList,inspect}){
      // focusOrder synchronously publishes a single indexed selection.
      selecting=fromList;
      const found=fromList?engine.focusOrder(index,[index]):engine.focusOrder(index,[index],{silent:true});
      selecting=null;
      if(!found)return false;
      if(fromList&&!inspect)showChart?.();
      return true;
    }
    function jump(row,{fromList=true,inspect=false}={}){
      if(!row)return;
      if(job?.result?.archive_omitted){selected=row.index;render(true);return;}
      if(!inspect)tape?.close();
      engine.pause();
      warning="";
      const entry=target(row,symbol,chart,reportPeriod(job,symbol));
      if(chart?.browse)entry.browse=true;
      const selection={index:row.index,entry,fromList,inspect};
      if(focus(selection))return;
      if(job?.preview){warning="等待本次回测的成交行情。";render();return;}
      if(entry.until>Date.now()/1000){
        warning="该成交所在的 K 线尚未收盘。";render();return;
      }
      pending=selection;
      engine.open(entry);
    }
    function adjacent(direction){
      const pos=filteredAt.get(selected);
      if(pos!=null)return filtered[pos+direction];
      const clock=matches()?chart.until:null;
      if(!clock)return null;
      let lo=0,hi=filtered.length;
      while(lo<hi){
        const mid=(lo+hi)>>1;
        if(filtered[mid].ts<clock)lo=mid+1;else hi=mid;
      }
      return filtered[direction>0?lo:lo-1];
    }
    function update(info){
      const before=chart;
      chart=info;
      if(!job||job.result?.archive_omitted)return;
      if(before?.offset!==chart.offset)tape?.setOffset?.(offset());
      if(!!before?.browse!==!!info.browse||!!before?.continuous!==!!info.continuous||info.playing&&all()){
        page=0;scope.value=info.browse?"all":"played";
      }
      if(!all()&&!info.continuous&&before?.date!==info.date)page=0;
      if(pending&&(!matches()||info.interval!==pending.entry.interval||
        info.start>pending.entry.ts||info.end<=pending.entry.ts||
        info.status==="ready"&&!info.browse&&info.until<pending.entry.until))pending=null;
      if(info.status==="ready"&&pending!=null){
        const selection=pending;
        pending=null;
        if(focus(selection))return;
        warning="此时段缺少对应 K 线，成交未标注。";
      }else if(info.status!=="loading"){
        warning="";
        pending=null;
      }
      if(info.visible!==visible){
        visible=info.visible;
        layer.setAttribute("aria-pressed",String(visible));
      }
      const reveal=info.focusedByChart||(selecting??(selected!==info.selected));
      selected=info.selected;
      if(selected!=null&&!matchingSide(byIndex.get(selected))){
        if(info.focusedByChart){side.value="";filterRows();}
        else selected=null;
      }
      if(info.focusedByChart){tape?.close();showOrders();}
      const follow=info.playing&&!all()&&info.indices.length>0&&info.indices.at(-1)!==before?.indices.at(-1)&&
        matchingSide(byIndex.get(info.indices.at(-1)));
      render(reveal,follow);
    }
    function attach(report,align=false){
      const extending=report?.preview&&job?.preview&&job.id===report.id&&job.symbol===report.symbol&&job.exchange===report.exchange&&
        job.result.start===report.result.start&&report.result.end>=job.result.end||
        report?.rolling_snapshot&&job?.rolling_snapshot&&job.symbol===report.symbol&&job.exchange===report.exchange;
      pending=lastList=lastDetail=null;warning="";
      if(!extending){
        tape?.close();
        page=0;selected=null;side.value="";
        scope.value=report?.preview||chart?.browse?"all":"played";
      }
      job=report;symbol=report?.result?.symbol||report?.symbol||"";
      const omitted=!!job?.result?.archive_omitted;
      const overview=$("ir-restored");
      if(omitted||overview?.hidden===false)restoredOverview(overview,job);
      scope.disabled=omitted||!!job?.preview;
      scope.hidden=!!job?.preview;
      if(omitted)scope.value="all";
      fills=report?.result?.order_fills||[];
      const review=$("order-review");
      if(review&&globalThis.window?.QuantEntryReview){
        review.hidden=omitted||!window.QuantEntryReview.eligible(job)||!fills.length||!job.result?.indicators?.length;
        review.onclick=review.hidden?null:()=>window.QuantEntryReview.open(job);
      }
      rows=intradayStudy.indexFills(fills);
      byIndex=new Map(rows.map(row=>[row.index,row]));
      groups=intradayStudy.groupFills(rows);
      groups.forEach((group,id)=>group.forEach((row,i)=>{
        row.group=id;row.ordinal=i+1;
      }));
      filterRows();
      list.replaceChildren();drawDetail(null);
      for(const id of ["order-context","order-message","order-note"])$(id).textContent="";
      setLayer(!omitted&&(extending?visible:!!report));
      const period=reportPeriod(job,symbol);
      engine.setPeriod?.(period);
      render(!!extending&&selected!=null);
      if(omitted){
        if(align)engine.open({archiveOmitted:true,symbol,exchange:job.exchange});
        return;
      }
      if(report?.preview)return;
      if(align&&period&&chart?.status!=="closed"){
        if((state.tail||report?.follow_id)&&engine.latest){
          if(!extending)engine.latest({symbol,exchange:period.exchange,interval:chart?.interval||"5m"});
          return;
        }
        // Open at the most recent closed edge. The order list can still
        // jump to any earlier execution, and Home retains the full range.
        engine.open({symbol,exchange:period.exchange,interval:chart?.interval||"5m",
          ts:period.end-1,until:period.end,startPeriod:true,browse:true});
        return;
      }
      if(!align||!rows.length||chart?.status==="closed")return;
      // Keep an in-progress replay on its own date whenever it intersects
      // the report. For unrelated dates start at the first recorded fill.
      if(matches()&&rows.some(row=>row.ts>=chart.start&&row.ts<chart.end)){
        if(chart.indices.length)focus({index:chart.indices[0],fromList:false});
      }else jump(rows[0],{fromList:false});
    }
    engine.onChange=update;
    layer.onclick=()=>{setLayer(!visible);render();};
    scope.onchange=side.onchange=()=>{
      page=0;filterRows();
      if(all())engine.pause();
      if(selected!=null&&!matchingSide(byIndex.get(selected)))selected=null;
      render();
    };
    sort.onclick=()=>{
      descending=!descending;
      sort.textContent="进入 / 退出 "+(descending?"↓":"↑");
      sort.title=descending?"退出时间从新到旧，点击升序":"退出时间从旧到新，点击降序";
      book=null;page=0;render();list.scrollTop=0;
    };
    $("first-order").onclick=()=>jump(filtered[0]);
    $("prev-order").onclick=()=>jump(adjacent(-1));
    $("next-order").onclick=()=>jump(adjacent(1));
    $("order-page-back").onclick=()=>{page=Math.max(0,page-1);render();list.scrollTop=0;};
    $("order-page-next").onclick=()=>{page++;render();list.scrollTop=0;};
    return {attach,current:()=>chart,closePrints:()=>tape?.close()};
  }
  return {create,target,localTime,csv,tradeSummary};
})();
