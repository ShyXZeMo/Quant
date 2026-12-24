"use strict";

const eventLabels={event_score:"事件方向分 ±100",event_risk:"事件风险 0–100",event_confidence:"事件可信度 %",event_age:"最近事件 · 分钟",event_surprise:"公布值 − 预期值",event_count:"有效事件数"};
let eventSnapshot=null;
const macroNames={"BLS-NFP":"美国非农 · 千人","BLS-CPI":"美国 CPI · 月率 %","BLS-PPI":"美国 PPI · 月率 %"};
const eventSources={...macroNames,FOMC:"美联储 · 利率决议原文", "Federal Reserve":"美联储 · 货币政策公告", Gate:"Gate · 官方公告",
  CoinDesk:"CoinDesk · 新闻",Jin10:"金十 · 可选快讯",Archive:"导入历史文件 · 仅回测"};
function eventTemplate(source){
  const init={source,match:"",exclude:"",score:"0",risk:50,confidence:100,weight:1,ttl:120,half:30};
  if(Object.hasOwn(macroNames,source))Object.assign(init,{match:source.slice(4),score:"-50 * surprise / sigma",ttl:1440,half:360});
  if(source==="FOMC")Object.assign(init,{match:"FOMC",score:"-2 * change_bp"});
  if(source==="Federal Reserve")Object.assign(init,{match:"FOMC statement",risk:90});
  if(source==="Gate")Object.assign(init,{match:"暂停交易|安全事件|维护",exclude:"恢复|完成",risk:95});
  return init;
}
function eventIssues(config){
  if(!config||!Array.isArray(config.rules)||!config.rules.length||config.rules.length>16||
      config.rules.some(r=>!r||typeof r.match!=="string"||typeof r.source!=="string"||typeof r.score!=="string"))
    return "事件配置需要 1 至 16 条规则。";
  if(config.rules.some(r=>r.source==="Archive")!==!!config.archive)return "请选择并导入对应的历史文件。";
  return "";
}
function eventFeaturesSummary(config){
  if(!config)return "";
  return "事件规则 "+config.rules.length+" 条 · 风险 ≥ "+config.halt+" 暂停 · "+
    [...new Set(config.rules.map(r=>eventSources[r.source]||r.source))].join("、");
}
function eventVerdict(config){
  if(!config)return null;
  const snap=eventSnapshot;
  if(!snap||snap.config!==config||snap.key!==JSON.stringify(config)||Math.abs(Date.now()/1000-snap.asof)>45)return {blocked:true,status:"unavailable"};
  return snap.values;
}
function eventPanel(model){
  const cfg=model.events;
  const panel=workSection("events","事件因子"+(cfg?" · "+cfg.rules.length+" 条":" · 未启用"));
  panel.id="event-factors";
  const redraw=()=>{
    work.sections.add("events");eventSnapshot=null;ruleChanged(true,true);
  };
  const add=source=>{
    if(!model.events)model.events={halt:80,delay:300,rules:[]};
    if(model.events.rules.length>=16){a3Message("最多 16 条事件规则。",true);return;}
    const rule=eventTemplate(source);model.events.rules.push(rule);work.open.set(rule,true);redraw();
  };
  const actions=el("div",undefined,"rule-toolbar event-actions");
  const macro=ruleButton("＋ 非农 / CPI / PPI",()=>{
    const init=!model.events;
    if(init)model.events={halt:80,delay:300,rules:[],weight_mode:"total"};
    const list=model.events.rules;
    const missing=Object.keys(macroNames).filter(s=>!list.some(r=>r.source===s));
    if(list.length+missing.length>16)return a3Message("超过 16 条，请先精简事件规则。",true);
    for(const src of missing)list.push(eventTemplate(src));
    if(missing.length)work.open.set(list.at(-missing.length),true);
    redraw();
  });
  macro.disabled=Object.keys(macroNames).every(s=>cfg?.rules.some(r=>r.source===s));
  actions.append(macro,ruleButton("＋ 美联储利率决议",()=>add("FOMC")),ruleButton("＋ 自定义事件",()=>add("Archive")));
  if(!cfg){
    panel.append(el("p","可回测 BLS 历史发布、美联储利率决议和自行导入的历史事件。启用后可在市场和开仓条件中引用事件分数。","form-note"),actions);
    return panel;
  }
  const preview=el("p","正在检查来源…","event-preview");preview.id="event-current";
  const global=el("div",undefined,"event-fields");
  const mode=ruleSelect("事件权重口径",[["active","仅在有效事件间分配"],["total","按全部规则分配"]],cfg.weight_mode||"active",v=>{cfg.weight_mode=v;redraw();});
  const delay=numberField(cfg,"delay","历史公告接收延迟 · 秒",0,86400);
  if(cfg.delay==null)delay.querySelector("input").value=300;
  global.append(ruleField("事件权重口径",mode),delay);
  panel.append(preview,global,el("p","风险门槛在第 2 步设置。","form-note"));
  if(cfg.rules.some(r=>Object.hasOwn(macroNames,r.source))){
    panel.append(el("p","公布值来自美国劳工统计局，预期取经济日历。surprise 为公布减预期，sigma 为此前最多 12 次预期差的均方根。非农用千人，物价用环比百分点。历史预期缺少逐次采集时间。","field-hint"));
  }
  const shares=el("p",undefined,"form-note");
  function updateShares(){
    const total=cfg.rules.reduce((s,r)=>s+r.weight,0);
    shares.textContent=cfg.weight_mode==="total"?"全部权重　"+cfg.rules.map((r,i)=>(i+1)+" · "+(total>0?(100*r.weight/total).toFixed(1):"—")+"%").join("　"):"仅一条事件有效时，调整它的相对权重不会改变得分。";
  }
  updateShares();panel.append(shares);
  const setText=(r,k,label,required=true)=>{
    const input=el("input");input.type="text";input.required=required;input.maxLength=k==="score"?300:160;
    input.value=r[k]||"";input.dataset.eventField=k;input.setAttribute("aria-label",label);
    input.oninput=()=>{r[k]=input.value;};
    const wrap=ruleField(label,input);if(k==="score")wrap.classList.add("event-formula");
    return wrap;
  };
  cfg.rules.forEach((r,i)=>{
    const summary=el("summary");
    const caption=()=>{summary.textContent=(i+1)+"　"+(eventSources[r.source]||r.source)+" · "+(r.match||"待设置关键词")+" · 权重 "+r.weight;};
    caption();
    const row=workDisclosure(r,summary,"work-details event-row");
    const fields=el("div",undefined,"event-fields");
    const feeds={...macroNames,FOMC:eventSources.FOMC,Archive:eventSources.Archive};
    for(const name of state.eventFeatures?.rss||[])feeds[name]=name;
    if(!Object.hasOwn(feeds,r.source))feeds[r.source]=r.source+"（未连接）";
    const source=ruleSelect("事件来源",Object.entries(feeds),r.source,v=>{
      const previous=eventTemplate(r.source),next=eventTemplate(v);
      for(const key of ["match","exclude","score","risk","half","ttl"])if(previous[key]===r[key])r[key]=next[key];
      r.source=v;
      if(v!=="Archive"&&!cfg.rules.some(x=>x.source==="Archive"))delete cfg.archive;
      work.open.set(r,true);redraw();
    });
    fields.append(ruleField("事件来源",source),setText(r,"match","命中任一关键词 · | 分隔"),setText(r,"exclude","排除词 · | 分隔",false),
      setText(r,"score","方向公式 · −100 到 +100"),numberField(r,"risk","风险分",0,100,"any"),
      numberField(r,"confidence","可信度 %",0,100,"any"),numberField(r,"weight","事件权重",.00001,10000,"any"),
      numberField(r,"ttl","有效期 · 分钟",1,10080),numberField(r,"half","半衰期 · 分钟，0 关闭",0,10080));
    row.append(fields);
    if(r.source==="FOMC")row.append(el("p","change_bp 为加息或降息基点，降息取负。upper、lower 是新目标区间，previous 是上次上限。示例 −2 × 变动基点仅供验证。","field-hint"));
    if(r.source==="Jin10")row.append(el("p",state.eventFeatures?.jin10?"金十已配置，受本机额度限制。":"金十未启用。官方 Token 和免费额度需在服务端单独配置。","form-note"));
    if(r.source==="Archive"){
      const input=el("input");input.type="file";input.accept=".json,application/json";
      input.onchange=async()=>{
        try{
          const file=input.files[0];if(!file)return;
          if(file.size>35000)throw Error("历史文件不能超过 35 KB。");
          const data=JSON.parse((await file.text()).replace(/^\uFEFF/,""));
          if(!Array.isArray(data?.items)||!data.items.length||!data.start||!data.end)throw Error("请检查历史文件格式。");
          if(model===ruleModel()&&cfg===model.events){cfg.archive=data;redraw();}
        }catch(e){a3Message(e.message,true);}
      };
      row.append(ruleField("历史事件 JSON · "+(cfg.archive?.items?.length||0)+" 条",input),
        el("p","文件含 start、end 和 items。每条需 title、published、seen，时间为 UTC 秒。随策略保存及导出，仅限历史研究。","field-hint"));
    }
    const bar=el("div",undefined,"rule-toolbar");
    bar.append(ruleButton("移除规则",()=>{
      if(cfg.rules.length===1&&["long","short","market"].some(k=>groupLeaves(model.groups[k]).some(t=>/\bevent_\w+/.test(t.formula)))){
        a3Message("请先移除市场过滤和开仓信号中对事件变量的引用。",true);return;
      }
      cfg.rules.splice(i,1);
      if(cfg.rules.length===0)delete model.events;
      if(!cfg.rules.some(x=>x.source==="Archive"))delete cfg.archive;
      redraw();
    }));
    row.oninput=caption;row.append(bar);panel.append(row);
  });
  const help=el("details",undefined,"rule-help");
  help.append(el("summary","如何使用方向分和风险分"),el("p","每条方向分 × 可信度 × 时间衰减，按事件权重求平均。加权组可引用 event_score，例 (event_score + 100) / 200。市场条件 side * event_score >= 0 可过滤反向信号。","field-hint"),
    el("p","数值公式可用 actual、forecast、previous、surprise（公布 − 预期）、sigma 和 IF、MIN、MAX、ABS。缺少预期值时不推算。文本公告可填固定分数。","field-hint"));
  const filter=(formula,caption,active,title)=>{
    const current=model.groups.market;
    const filterFormulas=["side * event_score >= 0","side * event_score >= -10"];
    const previous=current.mode==="all"?current.rows.find(t=>filterFormulas.includes(t.formula)):null;
    const applied=previous?.formula===formula;
    const button=ruleButton(applied?active:caption,()=>{
      if(previous){
        previous.formula=formula;
      }else{
        const gate={formula,weight:1};
        const next=current.mode==="all"&&current.rows.length<12?{...current,rows:[...current.rows,gate]}:
          {mode:"all",threshold:1,rows:current.rows.length?[{group:current,weight:1},gate]:[gate]};
        try{checkRuleGroups({...model.groups,market:next});}catch(e){a3Message(e.message,true);return;}
        model.groups.market=next;
      }
      redraw();
    });
    button.title=title+(previous?" · 切换会更新原方向门槛":"");
    button.disabled=applied;actions.append(button);
  };
  filter("side * event_score >= 0","过滤反向事件","已过滤反向事件","市场组额外要求 side × event_score ≥ 0");
  if(cfg.rules.some(r=>Object.hasOwn(macroNames,r.source)))
    filter("side * event_score >= -10","加入强反向过滤","已过滤强反向事件","仅拦截反向超过 10 分的信号");
  const study=ruleButton("历史事件回测与学习 →",()=>{setStrategyStep(5);$("event-validation").open=true;$("event-validation").scrollIntoView({block:"start"});});
  actions.append(study);
  panel.append(help,actions);
  panel.addEventListener("input",()=>{
    eventSnapshot=null;updateShares();scheduleRuleFeed(700);
    $("event-results")?.replaceChildren();
    if($("event-summary"))txt("event-summary",eventFeaturesSummary(cfg));
  });
  return panel;
}
function eventStudyPanel(model){
  const host=$("event-validation");host.hidden=!model?.events;host.replaceChildren();
  if(!model?.events)return;
  const cfg=model.events;
  const intro=el("p",eventFeaturesSummary(cfg),"form-note");intro.id="event-summary";
  const line=el("div",undefined,"event-fields"),output=el("div");output.id="event-results";
  const month=(label,n)=>{
    const x=el("input");x.type="month";x.value=String(n).replace(/(\d{4})(\d{2})/,"$1-$2");
    x.dataset.editorOnly="yes";x.oninput=()=>output.replaceChildren();
    line.append(ruleField(label,x));return x;
  };
  const start=month("研究起月",model.replay?.start_month||202212),end=month("研究止月",model.replay?.end_month||202611);
  const run=ruleButton("运行事件研究",async()=>{
    const data={events:cfg,exchange:QuantDesk.venue(),start:Number(start.value.replace("-","")),end:Number(end.value.replace("-","")),symbol:model.contract||$("paper-symbol").value};
    const key=JSON.stringify(data);
    run.disabled=true;output.replaceChildren(el("p","正在核对事件与所选行情…","form-note"));
    try{
      const response=await api("/api/event-study",data);
      if(!output.isConnected||key!==JSON.stringify(data)||start.value.replace("-","")!=data.start||end.value.replace("-","")!=data.end||
          data.symbol!==(model.contract||$("paper-symbol").value))return;
      drawEventStudy(output,response);
    }catch(e){output.replaceChildren(el("p",e.message,"binding-note"));}
    finally{run.disabled=false;}
  },"button secondary");
  line.append(run);
  host.append(el("summary","历史事件回测与学习"),intro,line,el("p","按首次可用价格统计后续涨跌。事件研究独立于账户盈亏，完整交易结果请使用策略回测。历史文件不可用于在线任务。","field-hint"),output);
}
function drawEventStudy(out,data){
  const percent=n=>Number.isFinite(n)?(n*100).toFixed(1)+"%":"—";
  const price=n=>Number.isFinite(n)?(Math.abs(n)<.005?0:n).toFixed(2)+"%":"—";
  out.replaceChildren(el("p",data.note+"　可配对行情 "+data.measured+" / "+data.matched_times+" 个时点。","form-note"));
  const table=(headers,rows)=>{
    const box=el("div",undefined,"event-table"),t=el("table"),head=el("tr");
    for(const name of headers)head.append(el("th",name));t.append(head);
    for(const row of rows){const tr=el("tr");for(const val of row)tr.append(el("td",val));t.append(tr);}
    box.append(t);out.append(box);
  };
  if(data.impact?.length&&data.coverage?.model_delay!=null){
    const rows=data.impact.filter(x=>x.pairs);
    if(rows.length){
      out.append(el("h4","方向命中对照 · 相同的非零方向样本"),el("p","比较发布后 30 分钟与模拟接收后 30 分钟。发布时点包含尚未来得及交易的反应。方向命中不计成本。","field-hint"));
      table(["事件","配对样本","从公布时起","延迟 "+data.coverage.model_delay+" 秒"],rows.map(x=>[
        eventSources[x.source]||x.source,x.pairs,x.headline_hit+" / "+x.pairs+" · "+percent(x.headline_hit/x.pairs),
        x.delayed_hit+" / "+x.pairs+" · "+percent(x.delayed_hit/x.pairs)]));
    }
  }
  if(data.impact?.length>1){
    out.append(el("h4","按来源比较 · 模拟收到后 30 分钟绝对涨跌幅"),el("p","按中位数从高到低排列。此处衡量波动大小，不代表方向命中率或账户收益。","field-hint"));
    table(["事件来源","有效样本","绝对涨跌中位数","平均绝对涨跌"],data.impact.map(x=>[eventSources[x.source]||x.source,x.n,price(x.median_abs),price(x.mean_abs)]));
  }
  table(["分钟","有效样本","上涨","下跌","平均涨跌","最大上涨","最大下跌","方向命中","方向样本"],
    data.horizons.map(h=>[h.minutes,h.n,percent(h.up),percent(h.down),price(h.mean),price(h.high),price(h.low),percent(h.hit),h.predicted??0]));
  out.append(el("h4","按事件前 1 小时走势分组 · 观察后 30 分钟"));
  table(["事件前走势","有效样本","事件后平均涨跌","方向命中","方向样本"],Object.entries(data.regimes).map(([key,r])=>[
    {up:"上涨",down:"下跌",flat:"持平"}[key],r.n,price(r.mean),percent(r.hit),r.predicted??0]));
  out.append(el("h4","按时间留出后 30% 验证"),el("p","训练期至少 5 条方向样本，按命中率及样本量选择观察时长。留出期至少 3 条才显示权重参考。中性事件不计方向命中。学习结果不会自动写入策略。","field-hint"));
  for(const row of data.learning.rules){
    const text=row.train?"训练 "+percent(row.train.hit)+"（"+row.train.n+"） · 留出 "+percent(row.test.hit)+"（"+row.test.n+"） · "+row.minutes+" 分钟":"训练样本不足";
    out.append(el("p","规则 "+(row.index+1)+"　"+text+(row.ready?(row.weight>0?" · 训练权重参考 "+row.weight:" · 无正向依据"):" · 暂不给出权重"),"form-note"));
  }
  const list=el("details",undefined,"work-details");
  list.append(el("summary","核对事件记录 · "+data.details.length+" 条"));
  for(const d of data.details){
    const row=el("div",undefined,"event-record");
    row.append(el("small",checkedTime(d.ts)+" · 规则 "+(d.rule+1)+" · 方向 "+(d.score??"未计算")),el("span",d.title),
      el("small",(d.surprise!=null?"预期差 "+fmt(d.surprise,3)+"　":"")+"5 分钟 "+price(d.returns[5])+"　30 分钟 "+price(d.returns[30])+"　60 分钟 "+price(d.returns[60])));
    if(d.url?.startsWith("https://")){const a=el("a","原文 ↗");a.href=d.url;a.target="_blank";a.rel="noopener noreferrer";row.append(a);}
    list.append(row);
  }
  out.append(list);
}
