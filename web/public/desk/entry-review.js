"use strict";
// This view is shared by the saved strategy dialog and the original report.
// Input values affect only this independent calculation, never a saved profile.
window.QuantEntryReview=(()=>{
  const modal=document.createElement("dialog");
  modal.id="entry-review";
  modal.setAttribute("aria-labelledby","entry-review-title");
  modal.innerHTML='<header><h2 id="entry-review-title">逐笔复核</h2><button type="button" class="text-link" id="entry-close">关闭</button></header>'+
    '<p id="entry-origin"></p><form id="entry-form">'+
    '<label>止损轨道因子<select id="entry-factor" required></select></label>'+
    '<label>单次名义额 (USDT)<input id="entry-notional" type="number" value="12000" min="0.01" max="1000000000" step="any" required></label>'+
    '<label>入场及止损滑点 (跳)<input id="entry-slip" type="number" value="1" min="0" max="100" required></label>'+
    '<label>止盈手续费 (%)<input id="entry-fee" type="number" value="0.016" min="0" max="1" step="any" required></label>'+
    '<p id="entry-explain"></p><div class="qx-actions"><button id="entry-run" class="button primary" type="submit">独立核算</button>'+
    '<button id="entry-csv" class="button secondary" type="button" hidden>导出逐笔 CSV</button></div></form>'+
    '<p id="entry-state" role="status"></p><section hidden><div class="entry-scroll" tabindex="0" aria-label="独立核算明细">'+
    '<table><thead><tr></tr></thead><tbody></tbody></table></div><p>触发时间为首个触及条件的分钟起点。同一分钟双触无法判断先后，和未平仓一起不计净盈亏。此处不合并加仓，不计算资金约束、强平或资金费，不改变回测账本。</p></section>';
  document.body.append(modal);
  const get=id=>modal.querySelector("#entry-"+id);
  const form=get("form"),status=get("state"),run=get("run"),csv=get("csv"),factor=get("factor");
  const section=modal.querySelector("section"),tbody=modal.querySelector("tbody");
  const labels=["序号","入场 (北京)","方向","动作","入场价","数量","止损价","止盈价","结果","首触分钟 (北京)","触发价","估算退出价","手续费 (USDT)","净盈亏 (USDT)"];
  const outcomes={target:"止盈",stop:"止损",ambiguous:"同分钟双触",open:"未平仓"};
  const field=(tag,value)=>{const cell=document.createElement(tag);cell.textContent=value;return cell;};
  modal.querySelector("thead tr").append(...labels.map(v=>field("th",v)));
  const stamp=t=>t==null?"":new Date((t+28800)*1000).toISOString().slice(0,16).replace("T"," ");
  const clean=x=>x==null?"":String(x);
  const compact=x=>x==null?"—":x.toLocaleString("zh-CN",{maximumFractionDigits:4});
  let epoch=0,job=null,workspace=null,output=null;
  function clear(){
    section.hidden=csv.hidden=true;
    output=null;
    tbody.replaceChildren();
    status.textContent="";
    status.removeAttribute("data-error");
  }
  function fail(err){
    status.dataset.error="true";
    status.textContent=err.message||"无法复核该报告。";
  }
  function reset(){
    ++epoch;
    workspace=job=null;
    clear();
    get("origin").textContent=get("explain").textContent="";
    form.hidden=true;
    factor.replaceChildren();
  }
  function eligible(row){
    return row?.status==="done"&&row.source==="binance-daily"&&row.sample_seconds===60;
  }
  async function open(row){
    reset();
    const generation=epoch;
    workspace=QuantDesk.workspace();
    modal.showModal();
    status.textContent="正在读取已保存的报告…";
    try{
      const full=row.result?.indicators?row:await QuantDesk.read("job?id="+encodeURIComponent(row.id));
      if(generation!==epoch||!modal.open||workspace!==QuantDesk.workspace())return;
      if(full.id!==row.id||!eligible(full)||!full.result?.archive)throw Error("请选择已完成的币安 1 分钟日档报告。");
      const options=full.result.indicators||[];
      if(!options.length||!full.result.order_fills?.some(x=>x.action==="open"))throw Error("该报告没有可复核的入场和因子记录。");
      job=full;
      get("origin").textContent=full.name+" · "+full.symbol+" · "+stamp(full.result.start_ts)+" 至 "+stamp(full.result.end_ts)+" 北京时间";
      factor.append(new Option("请选择价格轨道",""),...options.map(v=>new Option((v.name||v.id)+" · "+v.id,v.id)));
      const info=full.result,fee=Number((info.simulation.fee_bps/100).toFixed(8));
      get("explain").textContent="按已保存的入场逐次计算。下一分钟开盘和止损均按不利方向偏移，每跳 "+info.instrument.tick_size+" USDT。止损线取信号当时的因子值，止盈等距且须穿过目标价。入场和止损手续费各 "+fee+"%。";
      form.reset();
      if(options.some(v=>v.id==="protective_line"))factor.value="protective_line";
      form.hidden=false;
      run.disabled=false;
      status.textContent="可修改上述假设。核算使用整份报告，不读取外部交易记录。";
    }catch(err){if(generation===epoch)fail(err);}
  }
  function render(data){
    let plus=0,minus=0,net=0;
    const rows=data.rows.map((r,i)=>{
      if(r.outcome==="target")plus++;
      if(r.outcome==="stop")minus++;
      if(r.net!=null)net+=r.net;
      return [i+1,stamp(r.ts),r.side==="long"?"多":"空",r.add?"加仓":"首仓",r.price,r.qty,r.stop,r.target,
        outcomes[r.outcome],stamp(r.minute),r.trigger,r.exit,r.fees,r.net].map(clean);
    });
    const frag=document.createDocumentFragment();
    for(const row of rows){
      const tr=document.createElement("tr");
      tr.append(...row.map((v,i)=>field("td",i>=12&&v?compact(Number(v)):v||"—")));
      tr.dataset.result=row[8];
      frag.append(tr);
    }
    tbody.replaceChildren(frag);
    status.textContent=rows.length+" 次入场 · 止盈 "+plus+" · 止损 "+minus+" · 待定 "+(rows.length-plus-minus)+" · 已结算净盈亏 "+compact(net)+" USDT";
    const tail=["订单编号","合约","单次名义额","滑点跳数","入场及止损费率_基点","止盈费率_基点","止损因子","任务编号"];
    const config=data.settings;
    const lines=[[...labels,...tail],...rows.map((v,i)=>[...v,data.rows[i].order_id,data.symbol,config.notional,config.slip_ticks,
      data.fee_bps,config.target_fee_bps,config.factor,config.id])];
    output=lines.map(line=>line.map(value=>{
      const s=String(value);
      return '"'+(/^[=+@\t\r]|^-(?!\d)/.test(s)?"'":"")+s.replaceAll('"','""')+'"';
    }).join(",")).join("\r\n");
    csv.hidden=section.hidden=false;
    modal.querySelector(".entry-scroll").scrollTo(0,0);
  }
  form.oninput=()=>{++epoch;run.disabled=false;clear();};
  form.onsubmit=async e=>{
    e.preventDefault();
    if(run.disabled||!job||!form.reportValidity())return;
    if(workspace!==QuantDesk.workspace()){modal.close();return;}
    const generation=++epoch,q=new URLSearchParams({id:job.id,factor:factor.value,
      notional:get("notional").value,slip_ticks:String(get("slip").valueAsNumber),
      target_fee_bps:String(get("fee").valueAsNumber*100)});
    clear();
    run.disabled=true;
    status.textContent="正在校验已冻结的分钟行情，并核算每次入场…";
    try{
      const data=await QuantDesk.read("job/entry-review?"+q);
      if(generation!==epoch||!modal.open||workspace!==QuantDesk.workspace())return;
      if(data.archive!==job.result.archive||data.settings.id!==job.id||data.symbol!==job.symbol)throw Error("复核结果与当前报告不符。");
      render(data);
    }catch(err){if(generation===epoch)fail(err);}
    finally{if(generation===epoch)run.disabled=false;}
  };
  csv.onclick=()=>{
    if(!output||workspace!==QuantDesk.workspace())return;
    const link=document.createElement("a");
    link.href=URL.createObjectURL(new Blob(["\uFEFF",output],{type:"text/csv;charset=utf-8"}));
    link.download=job.symbol+"-"+job.id+"-entries.csv";
    link.click();
    setTimeout(()=>URL.revokeObjectURL(link.href),5000);
  };
  get("close").onclick=()=>modal.close();
  modal.addEventListener("close",reset);
  function leave(){if(modal.open)modal.close();reset();}
  window.addEventListener("pagehide",leave);
  window.addEventListener("qx:leaving-session",leave);
  return {open,eligible};
})();
