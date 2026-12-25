"use strict";
const QuantReport=(()=>{
  function actions(host,job){
    const result=job.result;
    if(job.follow_id){
      $("result").append(QuantEvidence.inspector(result.signals||[],{...job.profile,computed:result.indicators},result.raw_candidates,result.rules,job.id));
      return;
    }
    if(result.calibrated){
      const link=node("a","执行流水 JSONL","text-link");
      link.href="/api/jobs/"+encodeURIComponent(job.id)+"/files/execution.jsonl";
      link.download=job.id+"-execution.jsonl";
      host.append(link);
    }else{
    const run=node("button","在运行页查看","button primary");
    run.type="button";run.id="qx-open-run";
    run.onclick=()=>{
      sessionStorage.removeItem("qx.task."+QuantDesk.workspace());
      sessionStorage.setItem("qx.report."+QuantDesk.workspace(),job.id);
      location.assign("/#run");
    };
    const jump=node("div",undefined,"qx-report-jump");jump.append(run);$("result").append(jump);
    }
    for(const [name,title] of [["trades","成交"],["signals","信号"],["evidence","依据"],["equity","权益"],["orders","委托"]]){
      const link=node("a",title+" Parquet","text-link");
      link.href="/api/jobs/"+encodeURIComponent(job.id)+"/files/"+name+".parquet";
      link.download=job.id+"-"+name+".parquet";
      host.append(link);
    }
    $("result").append(QuantEvidence.inspector(result.signals||[],{...job.profile,computed:result.indicators},result.raw_candidates,result.rules,job.id));
  }
  return {actions};
})();

start();
