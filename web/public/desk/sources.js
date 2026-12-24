"use strict";
(()=>{
  const byId=id=>document.getElementById("qx-"+id);
  const dialog=byId("sources"),source=byId("source"),info=byId("source-info");
  const platform=byId("source-venue");
  dialog.addEventListener("click",e=>{if(e.target.closest("a[href]"))dialog.close();});
  for(const [id,name] of Object.entries(QuantDesk.venues))platform.add(new Option(name,id));
  const switcher=byId("source-confirm"),history=byId("history"),revisions=byId("revisions");
  const note=byId("revision-note"),restore=byId("restore");
  let editor=false,loaded=false,latest=0;
  const stamp=t=>new Date(t*1000).toISOString().slice(0,16).replace("T"," ");
  document.addEventListener("qx:session",({detail})=>{
    editor=detail.role==="editor";
    byId("source-name").textContent=QuantDesk.label();
    byId("source-open").title="默认行情平台 · "+QuantDesk.platform();
    byId("source-open").hidden=false;
    restore.hidden=!editor;
  });
  const descriptions=new Map([
    ["public","使用所选交易所的公开 K 线，无需账户密钥。切换默认平台不会更改已启动任务或历史报告。"],
    ["sample","确定性离线数据，仅用于练习操作和验证策略。ETH、BTC 和 SOL 均为模拟价格。"]
  ]);
  function describe(){
    const fixed=!descriptions.has(source.value)||!["public","sample"].includes(source.value);
    platform.parentElement.hidden=fixed;
    switcher.disabled=!source.value||source.value===QuantDesk.selected()&&(fixed||platform.value===QuantDesk.preferred());
    info.textContent=descriptions.get(source.value)||"该归档在此工作区不可用。";
  }
  source.onchange=platform.onchange=describe;
  switcher.onclick=()=>QuantDesk.onTape(source.value,platform.value);
  byId("source-open").onclick=async()=>{
    history.open=false;
    loaded=false;
    dialog.showModal();
    source.replaceChildren(new Option("交易所公开行情","public"),new Option("示例行情 · 离线","sample"));
    source.value=QuantDesk.selected();
    platform.value=QuantDesk.preferred();
    describe();
    try{
      const res=await fetch("/api/market",{headers:{"X-Quant-Workspace":QuantDesk.workspace()}});
      if(!res.ok)throw Error("暂时无法读取工作区归档。");
      const data=await res.json(),seen=new Set();
      for(const scope of ["private","shared"]){
        for(const row of data[scope]){
          if(seen.has(row.id))continue;
          seen.add(row.id);
          const inst=row.instrument,range=stamp(row.from-row.interval_secs)+" 至 "+stamp(row.to);
          source.add(new Option([scope==="private"?"私有":"共享",inst.exchange,inst.symbol,row.interval_secs+"s",range,row.id.slice(0,8)].join(" · "),row.id));
          descriptions.set(row.id,inst.exchange+" · "+inst.symbol+" · UTC "+range+" · "+row.rows.toLocaleString()+" 根");
        }
      }
      if(!source.value)source.value=QuantDesk.selected();
      describe();
    }catch(error){info.textContent=error.message;}
  };
  revisions.onchange=()=>{restore.disabled=Number(revisions.value)===latest;};
  history.ontoggle=async()=>{
    if(!history.open||loaded)return;
    note.textContent="正在读取…";
    try{
      const rows=await QuantDesk.read("profiles/versions");
      latest=rows[0].revision;
      revisions.replaceChildren(...rows.map(r=>new Option("v"+r.revision+" · "+r.changed+(r.created?" · "+stamp(r.created)+" UTC":""),r.revision)));
      revisions.onchange();
      note.textContent="历史回测与模拟账本保持原样";
      loaded=true;
    }catch(error){note.textContent=error.message;}
  };
  restore.onclick=async()=>{
    const target=Number(revisions.value);
    if(!editor||!confirm("将整个工作区的策略和指标恢复到 v"+target+"？当前版本会保留，未保存的草稿会丢失。"))return;
    try{
      await QuantDesk.read("profiles/restore",{revision:latest,target});
      location.reload();
    }catch(error){note.textContent=error.message;}
  };
})();
