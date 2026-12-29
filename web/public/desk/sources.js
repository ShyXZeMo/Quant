"use strict";
(()=>{
  const byId=id=>document.getElementById("qx-"+id);
  const dialog=byId("sources"),source=byId("source"),info=byId("source-info");
  const platform=byId("source-venue");
  const group=QuantExecution.marketGroup("qx-source-aggregate",dialog);
  platform.parentElement.after(group.box);
  dialog.addEventListener("click",e=>{if(e.target.closest("a[href]"))dialog.close();});
  for(const [id,name] of Object.entries(QuantDesk.venues))platform.add(new Option(name,id));
  const switcher=byId("source-confirm"),history=byId("history"),revisions=byId("revisions");
  const note=byId("revision-note"),restore=byId("restore");
  let editor=false,loaded=false,latest=0;
  const stamp=t=>new Date(t*1000).toISOString().slice(0,16).replace("T"," ");
  document.addEventListener("qx:session",({detail})=>{
    editor=detail.role==="editor";
    toggle.hidden=!editor;
    if(!editor)setImport(false);
    byId("source-name").textContent=QuantDesk.label();
    byId("source-open").title="默认行情平台 · "+QuantDesk.platform();
    byId("source-open").hidden=false;
    restore.hidden=!editor;
  });
  const descriptions=new Map([
    ["public","使用所选交易所的公开 K 线，无需账户密钥。切换默认平台不会更改已启动任务或历史报告。"],
    ["sample","确定性离线数据，仅用于练习操作和验证策略。ETH、BTC 和 SOL 均为模拟价格。"]
  ]);
  const toggle=byId("import-toggle"),form=byId("import"),feedback=byId("import-status");
  function setImport(visible){
    form.hidden=!visible;
    toggle.setAttribute("aria-expanded",String(visible));
  }
  toggle.onclick=()=>setImport(form.hidden&&editor);
  function bars(file,text){
    if(!/\.csv$/i.test(file.name)){
      const json=JSON.parse(text),rows=Array.isArray(json)?json:json.bars;
      if(!Array.isArray(rows))throw Error("行情 JSON 应为数组或包含 bars 的对象。");
      return rows;
    }
    const [head,...lines]=text.trim().split(/\r?\n/);
    const fields=head.toLowerCase().split(",").map(k=>k.trim());
    if(new Set(fields).size!==fields.length||!["ts","open","high","low","close","volume"].every(k=>fields.includes(k)))
      throw Error("CSV 缺少必要列或含重复列。");
    return lines.map((line,i)=>{
      const values=line.split(",").map(v=>v.trim());
      if(values.length!==fields.length||values.some(v=>!v||!Number.isFinite(Number(v))))
        throw Error("第 "+(i+2)+" 行列数不符或数值无效。");
      return Object.fromEntries(fields.map((key,j)=>[key,Number(values[j])]));
    });
  }
  form.onsubmit=async e=>{
    e.preventDefault();
    const button=form.querySelector("button"),data=new FormData(form),file=data.get("file");
    if(!editor||button.disabled)return;
    const ws=QuantDesk.workspace();
    if(!ws)return;
    button.disabled=true;
    feedback.dataset.error="false";
    feedback.textContent="正在校验并导入…";
    try{
      if(!(file instanceof File)||!file.size||file.size>12*1024*1024)throw Error("请使用 12 MB 以内的行情文件。");
      const rows=bars(file,(await file.text()).replace(/^\uFEFF/,""));
      if(ws!==QuantDesk.workspace()||!editor)throw Error("工作区已变更。");
      const instrument={exchange:String(data.get("exchange")).trim(),symbol:String(data.get("symbol")).trim(),
        tick_size:Number(data.get("tick_size")),lot_size:Number(data.get("lot_size")),contract_size:Number(data.get("contract_size"))};
      const response=await fetch("/api/market",{method:"POST",headers:{"Content-Type":"application/json","X-QuantXZeMo":"1","X-Quant-Workspace":ws},
        body:JSON.stringify({instrument,interval_secs:Number(data.get("interval_secs")),bars:rows})});
      if(!response.ok){
        const text=await response.text();
        let reason=text;
        try{reason=JSON.parse(text).error||text;}catch{}
        throw Error(reason||"导入失败，请检查行情格式。");
      }
      const row=await response.json();
      if(ws!==QuantDesk.workspace())return;
      addArchive(row,"private");
      source.value=row.id;
      describe();
      feedback.textContent="已写入私有归档 "+row.id.slice(0,10)+"，点击「切换行情」后生效。";
    }catch(error){feedback.dataset.error="true";feedback.textContent=error.message;}
    finally{button.disabled=false;}
  };
  function addArchive(row,scope){
    if(Array.from(source.options).some(o=>o.value===row.id))return;
    const inst=row.instrument,range=stamp(row.from-row.interval_secs)+" 至 "+stamp(row.to);
    source.add(new Option([scope==="private"?"私有":"共享",inst.exchange,inst.symbol,row.interval_secs+"s",range,row.id.slice(0,8)].join(" · "),row.id));
    descriptions.set(row.id,inst.exchange+" · "+inst.symbol+" · UTC "+range+" · "+row.rows.toLocaleString()+" 根");
  }
  function describe(){
    const fixed=!descriptions.has(source.value)||!["public","sample"].includes(source.value);
    platform.parentElement.hidden=fixed;
    group.draw(platform.value,source.value==="public");
    switcher.disabled=!source.value||source.value===QuantDesk.selected()&&(fixed||platform.value===QuantDesk.preferred()&&JSON.stringify(group.value())===JSON.stringify(QuantDesk.group()));
    info.textContent=descriptions.get(source.value)||"该归档在此工作区不可用。";
  }
  source.onchange=platform.onchange=group.box.onchange=describe;
  switcher.onclick=()=>QuantDesk.onTape(source.value,platform.value,group.value());
  byId("source-open").onclick=async()=>{
    history.open=false;
    setImport(false);
    loaded=false;
    dialog.showModal();
    source.replaceChildren(new Option("交易所公开行情","public"),new Option("示例行情 · 离线","sample"));
    source.value=QuantDesk.selected();
    platform.value=QuantDesk.preferred();
    group.draw(platform.value,source.value==="public",QuantDesk.group());
    describe();
    try{
      const res=await fetch("/api/market",{headers:{"X-Quant-Workspace":QuantDesk.workspace()}});
      if(!res.ok)throw Error("暂时无法读取工作区归档。");
      const data=await res.json();
      for(const scope of ["private","shared"]){
        for(const row of data[scope])addArchive(row,scope);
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
