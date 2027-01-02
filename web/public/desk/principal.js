"use strict";

// Display only. The engine repeats validation after resolving each account.
const QuantPrincipal=(()=>{
  const amount=n=>Number(n.toPrecision(12)).toLocaleString("zh-CN",{maximumFractionDigits:10});
  function defaults(p){
    return {base_usdt:p.costs.simulation.capital,rounding:"exact",notional:p.context.cap>0?"fixed":"none",scale_budget:true,scale_targets:true};
  }
  function policy(profile){return profile?.projection||profile?.execution_modules;}
  function quote(p,capital){
    const a=p?.allocation,mod=a?.principal;
    if(!mod)return null;
    const base=mod.base_usdt;
    const ratio=capital/base;
    if(!(base>0&&capital>0&&ratio>=1e-8&&ratio<=1e12))return {error:"请填写有效的分配本金和基准本金。"};
    const exact=Math.abs(ratio-Math.round(ratio))<=ratio*8*Number.EPSILON;
    if(!exact&&mod.rounding==="exact")return {error:"精确等比需要分配金额为 "+amount(base)+" USDT 的整数倍。"};
    const k=exact?Math.round(ratio):ratio;
    const ceiling=mod.notional==="none"?null:p.context.cap*(mod.notional==="scaled"?k:1);
    const budget=a.budget*(mod.scale_budget?k:1);
    if(!(budget>0&&budget<=1e12)||ceiling!=null&&!(ceiling>0&&ceiling<=1e12))return {error:"请检查风险金额上限和名义上限。"};
    const limit=ceiling==null?"不设策略名义上限":"名义上限 "+amount(ceiling)+" USDT";
    const risk=Math.min(budget,capital*a.risk_pct/100);
    const riskNote=Number.isFinite(risk)?" · 初始风险预算 "+amount(risk)+" USDT":"";
    const pilot=Number.isFinite(a.pilot_risk_share)?" · 首仓风险份额 "+amount(a.pilot_risk_share*100)+"%":"";
    const summary="按基准 "+amount(base)+" USDT 等比 "+amount(k)+" 倍 · 风险预算上限 "+amount(budget)+" USDT"+riskNote+pilot+" · "+limit;
    return {k,budget,ceiling,limit,summary:summary+(exact?"":" · 不足一手跳过，向下取整")};
  }
  function label(p){
    const x=quote(p,p?.costs?.simulation?.capital);
    return x?x.error||x.summary:"名义上限 "+p.context.cap+" USDT";
  }
  return {defaults,policy,quote,label};
})();
