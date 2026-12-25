"use strict";

// Scoring is an optional producer of five shared formula variables. Layers
// reference the same local indicators and sample clocks as all other rules.
const SignalLayers=(()=>{
  const sources={direction:"direction",direction_score:"direction",trend:"regime",regime_score:"regime",atr_pct:"atr"};
  const names={regime:"市场评分",direction:"方向评分",atr:"5 分钟波动率"};
  const active=(m,k)=>!!m?.scores?.[sources[k]];
  function refs(m){
    const out=[];
    for(const key of ["regime","direction"]){
      for(const item of m.scores?.[key]?.components||[])out.push([item,"output",names[key]]);
    }
    if(m.scores?.atr)out.push([m.scores,"atr",names.atr]);
    return out;
  }
  function dependencies(values){
    const set=new Set();
    for(const formula of values){
      if(typeof formula!=="string")continue;
      for(const [,token] of formula.matchAll(/(?<![.\w])(direction|direction_score|trend|regime_score|atr_pct)\b/gi))
        set.add(sources[token.toLowerCase()]);
    }
    return [...set];
  }
  function issues(m,linked){
    const result=[];
    for(const key of dependencies(ruleTerms(m,linked).map(([,v])=>v))){
      if(!m.scores?.[key])result.push("公式引用了"+names[key]+"，请添加该组件或修改公式。");
    }
    for(const [item,k,label] of refs(m)){
      if(!m.indicator_library.some(d=>d.id===item[k]))result.push(label+"缺少指标 "+item[k]);
    }
    for(const key of ["regime","direction"]){
      const layer=m.scores?.[key];
      if(!layer)continue;
      if(!(layer.upper>layer.lower))result.push(names[key]+"上界须大于下界。");
      if(!layer.components.some(c=>c.weight>0))result.push(names[key]+"至少需要一个正权重。");
      for(const c of layer.components){
        if(!c.periods.some(pair=>pair[1]>0))result.push(c.name+" 至少需要一个正采样权重。");
        const points=c.mapping.points||c.mapping.cuts||[];
        if(points.some(([x],i)=>i&&x<=points[i-1][0]))result.push(c.name+" 的评分坐标须严格递增。");
      }
    }
    return result;
  }
  function item(m,output){
    const d=m.indicator_library.find(d=>d.id===output)||m.indicator_library[0];
    return {name:d?.name||"评分因子",output:d?.id||"",weight:100,periods:[[60*m.minutes,1]],mapping:mapping("function")};
  }
  function mapping(kind){
    if(kind==="function")return {kind,expression:"100 * x",bounded:true};
    if(kind==="linear")return {kind,points:[[-1,-100],[1,100]]};
    return {kind,base:-100,cuts:[[0,0],[1,100]]};
  }
  function bindDirection(m,key){
    const variable=key==="regime"?"trend":"direction";
    const bothEmpty=!m.groups.long.rows.length&&!m.groups.short.rows.length;
    for(const [side,op] of [["long",">"],["short","<"]]){
      const group=m.groups[side];
      if(!bothEmpty&&!group.rows.length)continue;
      const formula=variable+" "+op+" 0";
      if(groupLeaves(group).some(row=>formulaTokens(row.formula)===formulaTokens(formula)))continue;
      const term={formula,weight:1};
      if(group.mode==="all"||!group.rows.length)group.rows.push(term);
      else m.groups[side]={mode:"all",threshold:1,rows:[{group,weight:1},term]};
    }
  }
  function render(ui,slots,m){
    const {grid,input,choice,button,toggle,panel,note,refresh}=ui;
    const choices=m.indicator_library.map(d=>[d.id,d.name+" · "+d.id]);
    const set=(key,value)=>{
      if(value){m.scores??={};m.scores[key]=value;}
      else if(m.scores){
        delete m.scores[key];
        if(!Object.values(m.scores).some(Boolean))delete m.scores;
      }
    };
    function controls(c,root){
      const output=choice(c,"output","指标输出",choices,id=>{
        const selected=m.indicator_library.find(d=>d.id===id);
        if(selected){c.name=selected.name;refresh(root);}
      });
      const fields=[grid(output,input(c,"name","名称",{text:true}),input(c,"weight","因子权重",{min:0,max:100}))];
      const remove=(list,i,title)=>button(title,()=>{list.splice(i,1);refresh(root);},"cmp-delete");
      for(const [i,pair] of c.periods.entries()){
        fields.push(grid(input(pair,0,"采样周期 · 分钟",{integer:true,min:1,max:10080,scale:1/60,convert:s=>Number(s)*60}),
          input(pair,1,"周期权重",{min:0,max:10000}),c.periods.length>1&&remove(c.periods,i,"移除周期")));
      }
      if(c.periods.length<8)fields.push(button("＋ 添加采样周期",()=>{
        const seconds=[300,900,1800,3600,14400,86400].find(n=>!c.periods.some(p=>p[0]===n))||600;
        c.periods.push([seconds,1]);refresh(root);
      }));
      const map=c.mapping;
      const mode=choice(map,"kind","映射方式",[["function","公式"],["linear","线性插值"],["bands","分档"]],kind=>{
        c.mapping=mapping(kind);refresh(root);
      });
      if(map.kind==="function"){
        fields.push(grid(mode,input(map,"expression","评分公式 · x 为指标值",{text:true}),toggle(map,"bounded","限制到 ±100 分")));
      }else{
        const bands=map.kind==="bands",rows=bands?map.cuts:map.points;
        const score={min:-100,max:100};
        fields.push(grid(mode,bands&&input(map,"base","首档分值",score)));
        for(const [i,pair] of rows.entries()){
          fields.push(grid(input(pair,0,bands?"分档下界":"指标值"),input(pair,1,"映射得分",score),
            rows.length>(bands?0:2)&&remove(rows,i,"移除坐标")));
        }
        if(rows.length<128)fields.push(button("＋ 添加坐标",()=>{rows.push([(rows.at(-1)?.[0]??-1)+1,0]);refresh(root);}));
      }
      return fields;
    }
    for(const [key,host,token,score] of [["regime",slots.market,"trend","regime_score"],["direction",slots.entry,"direction","direction_score"]]){
      const id=key+"-scores",layer=m.scores?.[key],market=key==="regime";
      const hint=layer?layer.components.length+" 个因子 · 上界 "+layer.upper+" / 下界 "+layer.lower:"把指标映射成 "+score+" 和 "+token;
      host.append(panel(id,names[key],hint,()=>{
        const list=layer.components;
        const rows=[grid(input(layer,"upper",market?"上涨门槛":"做多门槛"),input(layer,"lower",market?"下跌门槛":"做空门槛")),
          note(score+" 是加权得分，"+token+" 表示方向（1、0、−1）。可在条件组和仓位公式中引用。")];
        for(const [i,c] of list.entries()){
          const sub=id+"-"+i;
          rows.push(panel(sub,c.name||"未命名因子",c.output+" · 权重 "+c.weight+" · "+c.periods.map(p=>p[0]/60).join("/")+" 分钟",
            ()=>[...controls(c,sub),list.length>1&&button("移除此因子",()=>{list.splice(i,1);refresh(id);},"cmp-delete")]));
        }
        rows.push(grid(list.length<64&&button("＋ 添加评分因子",()=>{
          const output=choices.find(([name])=>!list.some(c=>c.output===name))?.[0];
          list.push(item(m,output));refresh(id+"-"+(list.length-1));
        }),button("加入多空入场条件",()=>{bindDirection(m,key);refresh(id);})));
        return rows;
      },!!layer,on=>{
        set(key,on?{upper:50,lower:-50,components:[item(m)]}:null);
        if(on)ui.expanded.add(id+"-0");
      }));
    }
    slots.market.append(panel("score-volatility",names.atr,m.scores?.atr||"供公式引用 atr_pct",()=>[
      grid(choice(m.scores,"atr","5 分钟采样输出",choices)),note("atr_pct 读取所选输出，按百分数使用。")
    ],!!m.scores?.atr,on=>{
      if(!on)return set("atr",null);
      const model={id:"atr_pct_5m",name:"5 分钟 ATR 占比",expression:"100 * ATR(14) / close",pane:"separate"};
      const {additions,resolvedIds}=resolveIndicatorTemplate([model],m.indicator_library);
      m.indicator_library.push(...additions);set("atr",resolvedIds.get(model.id));
    }));
  }
  return {active,dependencies,refs,render,issues,names};
})();
