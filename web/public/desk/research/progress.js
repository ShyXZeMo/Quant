"use strict";

// The in-progress projection never enters the report, order or export paths.
const ResearchProgress=(()=>{
  const when=t=>beijingTime(t,t%60!==0);
  const span=(a,b)=>when(a)+" → "+when(b)+" 北京时间";
  const amount=n=>number(n,Math.abs(n)<1?6:4);
  const gain=v=>100*(v.equity/v.capital-1);
  const signed=n=>(n>0?"+":"")+number(n,3)+"%";
  function duration(seconds){
    if(seconds>=86400&&seconds%86400===0)return number(seconds/86400,0)+" 天";
    if(seconds>=3600)return number(seconds/3600,1)+" 小时";
    return number(seconds/60,1)+" 分钟";
  }
  function svg(tag,attrs){
    const el=document.createElementNS("http://www.w3.org/2000/svg",tag);
    for(const [k,v] of Object.entries(attrs))el.setAttribute(k,String(v));
    return el;
  }
  function curve(view){
    const values=(view.curve||[]).filter(([t,v])=>Number.isFinite(t)&&Number.isFinite(v)&&t>=view.start&&t<=view.end);
    if(values.length<2||view.end<=view.start)return null;
    const money=values.map(p=>p[1]),lo=Math.min(...money),hi=Math.max(...money);
    const x=t=>4+392*(t-view.start)/(view.end-view.start);
    const y=v=>hi===lo?39:69-60*(v-lo)/(hi-lo);
    const plot=svg("svg",{viewBox:"0 0 400 78",preserveAspectRatio:"none",role:"img",
      "aria-label":"预览权益曲线，期初 "+amount(view.capital)+" USDT，当前 "+amount(view.equity)+" USDT"});
    const path=values.map(([t,v])=>x(t).toFixed(2)+","+y(v).toFixed(2)).join(" L");
    const base=y(view.capital);
    plot.append(svg("path",{d:"M4,"+base+" H396",class:"bt-origin"}),
      svg("path",{d:"M"+path+" V74 H4 Z",class:"bt-area"}),
      svg("path",{d:"M"+path,class:"bt-line","vector-effect":"non-scaling-stroke"}),
      svg("circle",{cx:396,cy:y(view.equity),r:3.4}));
    return plot;
  }
  function performance(job,view,running){
    const card=node("article",undefined,"bt-projection");
    const ret=gain(view);
    card.dataset.tone=ret>0?"up":ret<0?"down":"flat";
    const title=node("header"),name=running?"全程回测进行中":"最近 "+duration(view.end-view.start)+" · 独立预览";
    title.append(node("strong",name),node("small",job.symbol));
    const equity=node("div",undefined,"bt-balance");
    equity.append(node("span","权益"),node("strong",amount(view.equity)),node("small","USDT"),node("b",signed(ret)));
    const stats=node("dl");
    const metrics=[["最大回撤",number(view.max_drawdown_pct,2)+"%"],["平仓",number(view.trades,0)+" 笔"],
      ["胜率",view.trades?number(100*view.wins/view.trades,1)+"%":"—"],["成交",number(view.fills,0)+" 笔"]];
    for(const [label,value] of metrics){
      const group=node("div");
      group.append(node("dt",label),node("dd",value));
      stats.append(group);
    }
    card.append(title,node("time",span(view.start,view.end)),equity);
    const plot=curve(view);
    if(plot)card.append(plot);
    card.append(stats);
    const hints=[running?"按所选起点累计，完成后生成报告":"期初 "+amount(view.capital)+" USDT，分段收益不累加"];
    if(view.replaced)hints.push("含跨平台补源");
    if(job.playback?.estimated)hints.push("K 线估算");
    if(job.source==="sample")hints.push("示例行情");
    card.append(node("small",hints.join(" · "),"bt-preview-note"));
    return card;
  }
  function title(job){
    const view=job.market?.preview;
    if(view?.transfer)return view.transfer.received===view.transfer.total?"校验 Gate 月档":"下载 Gate 月档";
    if(view?.activity&&job.market.phase)return (view.loading_from?"预览 · ":"")+view.activity.label;
    if(view?.loading_from)return view.latest?"扩展回测预览":"回测最近时段";
    return "";
  }
  function details(job){
    const {transfer,loading_from,loaded_from,activity}=job.market?.preview||{};
    if(transfer){
      const mib=n=>number(n/1048576,1);
      return transfer.symbol+" · "+transfer.month.slice(0,4)+" 年 "+transfer.month.slice(4)+" 月 · "+
        mib(transfer.received)+" / "+mib(transfer.total)+" MiB";
    }
    if(activity&&job.market.phase){
      const range=loading_from?"最近 "+duration(utcSeconds(job.end)-loading_from)+" · ":"";
      if(activity.total>0)return range+"已完成 "+number(activity.done,0)+" / "+number(activity.total,0);
      if(loading_from)return "预览区间 "+span(loading_from,utcSeconds(job.end));
      return "主行情已就绪 · "+span(utcSeconds(job.start),utcSeconds(job.end));
    }
    if(loading_from)return "预览区间 "+span(loading_from,utcSeconds(job.end));
    if(loaded_from&&job.market.phase==="loading"){
      const start=Math.max(loaded_from,utcSeconds(job.start));
      return "已加载 "+span(start,utcSeconds(job.end));
    }
    return "";
  }
  function render(job){
    const view=job.market?.preview;
    const section=node("section",undefined,"bt-background"),phase=job.market?.phase;
    const waiting=phase==="waiting"||phase==="checking",total=job.total_bars;
    const count=phase?job.market.reused+job.market.fetched:job.completed_bars;
    const header=node("header"),bar=node("progress"),detail=node("div");
    const elapsed=Math.max(0,Math.floor(Date.now()/1000-job.created_at));
    const label=jobPhase(job);
    const part=view?.transfer,activity=phase&&view?.activity;
    bar.setAttribute("aria-label",label);
    if(part?.total>0){bar.max=part.total;bar.value=part.received;}
    else if(activity?.total>0){bar.max=activity.total;bar.value=activity.done;}
    else if(!activity&&!waiting&&phase!=="writing"&&total>0&&Number.isFinite(count)){
      bar.max=total;bar.value=Math.min(total,count);
    }
    header.append(node("strong",label),node("span",(bar.hasAttribute("value")?number(bar.value/bar.max*100,1)+"% · ":"")+
      Math.floor(elapsed/60)+" 分 "+elapsed%60+" 秒"));
    detail.append(node("span",phase?(waiting?(view?.loading_from?"从所选结束时间向前加载":"等待后台处理"):marketSummary(job)):job.progress));
    const link=node("a","回测记录 ↗","text-link");
    link.href="#records";detail.append(link);
    section.append(header,bar);
    const extra=details(job);
    if(extra)section.append(node("small",extra,"bt-transfer"));
    section.append(detail,node("small","任务已保存，关闭页面后仍会继续。"));
    const current=view?.running||view?.latest;
    if(!current)return section;
    const box=node("div",undefined,"bt-stream");
    box.append(performance(job,current,!!view.running));
    if(view.running&&view.latest){
      const tail=view.latest;
      box.append(node("small","最近 "+duration(tail.end-tail.start)+" 独立预览收益 "+signed(gain(tail)),"bt-recent"));
    }
    box.append(section);
    return box;
  }
  return {title,render};
})();
