"use strict";

// Job clocks belong to a launch or report, never to the editable profile.
const QuantExecution=(()=>{
  const venues=[["gate","Gate"],["bitget","Bitget"],["okx","OKX"],["binance","Binance"]];
  const intervals=[1,5,10,30,60,300];
  const time=n=>n>=60&&n%60===0?n/60+" 分钟":n+" 秒";
  const evaluation={trade:"逐笔", "20ms":"20 毫秒","200ms":"200 毫秒", close:"采样收盘"};
  const match={trades:"逐笔撮合",bars:"K 线撮合",exchange:"交易所回执"};
  const options=(node,values,preferred)=>{
    const value=values.some(([k])=>k===String(preferred))?String(preferred):values[0][0];
    if(values.length!==node.options.length||values.some(([k,v],i)=>node.options[i].value!==k||node.options[i].text!==v))
      node.replaceChildren(...values.map(([k,v])=>new Option(v,k)));
    node.value=value;
    node.title=node.selectedOptions[0]?.text||"";
  };
  const rate=value=>({"20":"20ms","200":"200ms"}[value]||value);
  const code=value=>({"20ms":"20","200ms":"200"}[value]||value);
  const clock=r=>r?.runtime?.evaluation||r?.playback?.runtime?.evaluation||
    (r?.evaluation_ms===0?"trade":r?.evaluation_ms?rate(String(r.evaluation_ms)):"close");
  const frequency=r=>evaluation[clock(r)]||"采样收盘";
  const matching=(r,remote)=>remote?match.exchange:match[r?.runtime?.matching||r?.playback?.runtime?.matching]||
    (r?.result?.realtime?match.trades:match.bars);
  function controls(prefix){
    const field=id=>document.getElementById(prefix+"-"+id);
    const signal=field("signal"),sample=field(prefix==="bt"?"sampling":"sample");
    const evaluate=field("evaluation"),matching=field("matching");
    const read=()=>({evaluation:rate(evaluate.value),matching:matching.value==="exchange"?"auto":matching.value});
    let paperMatch,previous;
    function reset(p,saved,source){
      const cfg=p?.projection?.context;
      const ordinary=p?.rules?.timing||p?.score_timing;
      const base=prefix==="bt"||cfg||ordinary==="close"?"close":"200ms";
      previous={source:source||saved?.result?.signal_source||"account",
        sample:saved?.sample_seconds??cfg?.interval??60,
        rate:saved?clock(saved):base};
      paperMatch=saved?.runtime?.matching|| (cfg?"trades":"bars");
    }
    function draw(sources,remote=false,lockedStep){
      const current=previous||{source:signal.value,sample:sample.value,rate:rate(evaluate.value)};
      const local=prefix!=="bt"&&current.source==="sample"&&sources.some(([k])=>k==="sample");
      if(!previous&&!matching.disabled&&match[matching.value])paperMatch=matching.value;
      options(signal,sources,current.source);
      signal.disabled=sources.length===1;
      const steps=lockedStep?[lockedStep]:local?[10,60,300]:intervals;
      options(sample,steps.map(v=>[String(v),time(v)]),current.sample);
      sample.disabled=!!lockedStep;
      const choices=local?["close"]:["trade","20ms","200ms","close"];
      options(evaluate,choices.map(k=>[code(k),evaluation[k]]),code(current.rate));
      evaluate.disabled=local;
      const modes=remote?["exchange"]:local?["bars"]:["trades","bars"];
      options(matching,modes.map(k=>[k,match[k]]),paperMatch);
      matching.disabled=modes.length===1;
      previous=null;
    }
    return {signal,sample,evaluate,matching,read,reset,draw};
  }
  return {venues,intervals,time,controls,clock,frequency,matching,evaluation,match};
})();
