"use strict";

// A job publishes a cursor into its own committed prefix. A new attempt,
// navigation or cancellation invalidates the cursor and any request in flight.
const ResearchProgress=(()=>{
  const when=t=>beijingTime(t,t%60!==0);
  const span=(a,b)=>when(a)+" → "+when(b)+" 北京时间";
  let current=null;

  function title(job){
    const view=job.market?.preview;
    if(view?.transfer)return view.transfer.received===view.transfer.total?"校验 Gate 月档":"下载 Gate 月档";
    if(view?.activity&&job.market.phase)return view.activity.label;
    if(view?.replay&&!job.market.phase)return "实时回测";
    return "";
  }
  function details(job){
    const {transfer,activity,loaded_from}=job.market?.preview||{};
    if(transfer){
      const mib=n=>number(n/1048576,1);
      return transfer.symbol+" · "+transfer.month.slice(0,4)+" 年 "+transfer.month.slice(4)+" 月 · "+
        mib(transfer.received)+" / "+mib(transfer.total)+" MiB";
    }
    if(activity?.total>0&&job.market.phase)return "已完成 "+number(activity.done,0)+" / "+number(activity.total,0);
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
    detail.append(node("span",phase?(waiting?"等待后台处理":marketSummary(job)):job.progress));
    const link=node("a","回测记录 ↗","text-link");
    link.href="#records";detail.append(link);
    section.append(header,bar);
    const extra=details(job);
    if(extra)section.append(node("small",extra,"bt-transfer"));
    section.append(detail,node("small","任务已保存，关闭页面后仍会继续。"));
    return section;
  }

  function clear(restore=true){
    if(!current)return;
    const previous=current;
    current=null;
    previous.controller?.abort();
    if(previous.displayed){
      window.GateIntraday.onReplayFrame=null;
      window.GateIntraday.endPreview(restore);
      state.orders?.attach(null);
      $("report-orders").hidden=true;
    }
  }

  function candle(row){
    if(!Array.isArray(row)||row.length!==6||!row.every(Number.isFinite))throw new Error("回测 K 线格式错误");
    const [ts,open,high,low,close,volume]=row;
    return {ts,open,high,low,close,volume};
  }

  function group(data,width,step){
    if(width===step)return data;
    const out=[];
    for(const b of data){
      const ts=Math.floor(b.ts/width)*width,prior=out.at(-1);
      if(prior?.ts===ts){
        prior.high=Math.max(prior.high,b.high);prior.low=Math.min(prior.low,b.low);
        prior.close=b.close;prior.volume+=b.volume;
      }else out.push({...b,ts});
    }
    return out;
  }

  function update(session){
    if(current!==session||!session.head||state.section!=="replay")return;
    const {head,closed,fills,job}=session;
    const rows=head.partial?[...closed,candle(head.partial)]:closed;
    const width=session.width||head.step;
    const bars=group(rows,width,head.step);
    const chart=window.GateIntraday;
    if(!session.displayed)chart.beginPreview();
    if(!chart.preview({symbol:job.symbol,exchange:job.exchange,start:head.start,end:head.end,
        bars,step:width,base:head.step,stream:head.id}))return;
    session.displayed=true;
    chart.onReplayFrame=next=>{
      if(current!==session||next<head.step||next%head.step)return;
      session.width=next;update(session);
    };
    if(session.attached!==fills){
      session.attached=fills;
      const hint=!fills.length?"回测推进中，尚无模拟成交。":head.truncated?"仅显示前 50,000 笔成交。":"回测进行中，最终结果以完成的报告为准。";
      state.orders.attach({id:job.id,preview:true,status:"running",symbol:job.symbol,exchange:job.exchange,
        sample_seconds:job.sample_seconds,result:{start:head.start,end:head.end,order_fills:fills,order_note:hint}});
    }
    present(session);
  }
  function present(session){
    const job=session.job;
    $("result").replaceChildren();
    $("report-tabs").hidden=true;
    $("report-orders").hidden=false;
    const percent=job.total_bars>0?Math.min(100,100*job.completed_bars/job.total_bars):null;
    $("status").textContent="实时回测"+(Number.isFinite(percent)?" · "+number(percent,1)+"%":"");
    $("status").title="已模拟至 "+when(session.head.end)+" 北京时间 · "+session.fills.length+" 笔成交";
  }

  async function extend(session){
    const controller=session.controller=new AbortController();
    const q=new URLSearchParams({id:session.job.id,stream:session.id,after:String(session.after)});
    try{
      const response=await QuantDesk.request("/api/job/timeline?"+q,{cache:"no-store",
        signal:AbortSignal.any([controller.signal,AbortSignal.timeout(15000)])});
      if(!response.ok)throw new Error("读取实时回测失败");
      const data=await response.json();
      if(current!==session||!data||state.selected!==session.job.id||!active(state.job))return;
      const {head,events,after}=data;
      if(head.id!==session.id||after!==session.after||head.bytes<after||head.end<=(session.head?.end??head.start)||
         head.end>utcSeconds(session.job.end)||head.start!==utcSeconds(session.job.start))return;
      const more=[],fills=[];
      for(const event of events){
        if(Array.isArray(event))more.push(candle(event));
        else if(Number.isFinite(event.ts)&&event.ts>=head.start&&event.ts<head.end&&event.visible_at<=head.end)fills.push(event);
        else throw new Error("成交超过已计算的时段");
      }
      if(head.bars!==session.closed.length+more.length||head.fills!==session.fills.length+fills.length)throw new Error("回测进度不连续");
      if(more.length)session.closed=session.closed.concat(more);
      if(fills.length)session.fills=session.fills.concat(fills);
      session.after=head.bytes;session.head=head;
      update(session);
    }catch(error){
      if(current!==session||controller.signal.aborted)return;
      $("status").textContent="正在重新同步回测";
      $("status").title=error.message;
      session.after=0;session.closed=[];session.fills=[];session.head=null;
    }finally{session.controller=null;}
  }
  function sync(job){
    const head=job.market?.preview?.replay;
    if(!head||job.status!=="running"||job.market?.phase||state.section!=="replay"||!state.orders||!window.GateIntraday){
      clear();return false;
    }
    if(current?.id!==head.id||current?.job.id!==job.id){
      clear();
      current={job,id:head.id,after:0,closed:[],fills:[]};
    }
    current.job=job;
    if(!current.controller&&(!current.head||head.end>current.head.end||head.bytes>current.after))extend(current);
    if(current.displayed&&current.head){present(current);return true;}
    return false;
  }
  return {title,render,sync,clear,showing:()=>!!current?.displayed};
})();
