"use strict";

// Resolve historical shared definitions when reading saved strategy versions.
function metricParameters(source){
  return source.metric==="formula_bps"?{metric:source.metric,formula:(source.formula||"").trim()}:
    {metric:source.metric,lookback_minutes:source.lookback_minutes};
}
function expandSharedMetrics(profile){
  if(!profile||!Array.isArray(profile.return_metrics))return profile;
  const definitions=new Map(profile.return_metrics.map(d=>[d.id,d]));
  return {...profile,entry_factors:(profile.entry_factors||[]).map(row=>{
    const def=definitions.get(row.metric_id);
    return def?{...row,...metricParameters(def)}:row;
  })};
}

const indicatorRows=[],factorCards=[];
let selectedFactor=null;
let catalogBase=null,groupBase=[],catalogConflict=false,catalogBusy=false;
// Earlier strategies may contain chart-only outputs. Retain them across edits.
let chartRoots=new Set();
// Previously valid indicator IDs such as "utCross" can still be used as bare references.
const indicatorReserved=new Set(("open high low close volume o h l c v vol tr sma ema rma wma std hhv llv rsi ref atr abs min max neg and or not tanh softsign cross crossunder if uttrail stc hull stdir qqetrail").split(" "));
const indicatorTemplates={
  custom:[{id:"indicator",name:"数值",expression:"",pane:"separate"}],
  ema:[{id:"ema20",name:"EMA 20",expression:"EMA(close, 20)",pane:"price"}],
  ut:[
    {id:"ut_trail",name:"UT Bot 跟踪线",expression:"UTTRAIL(2, 6)",pane:"price"},
    {id:"ut_signal",name:"UT Bot 交叉方向",expression:"UTCROSS(ut_trail, 1)",pane:"separate"}
  ],
  hull:[
    {id:"hull_ma",name:"Hull 均线",expression:"HULL(55)",pane:"price"},
    {id:"hull_signal",name:"Hull 价格方向",expression:"(close > hull_ma) - (close < hull_ma)",pane:"separate"}
  ],
  stc:[
    {id:"stc_line",name:"STC",expression:"STC(80, 27, 50, 0.5)",pane:"separate"},
    {id:"stc_signal",name:"STC 高低位方向",expression:"STCTURN(stc_line, 25, 75)",pane:"separate"}
  ],
  macd:[
    {id:"macd_line",name:"MACD 快慢线差",expression:"EMA(close, 12) - EMA(close, 26)",pane:"separate"},
    {id:"macd_signal",name:"MACD 信号线",expression:"EMA(macd_line, 9)",pane:"separate"}
  ],
  boll:[
    {id:"bb_mid",name:"布林中轨",expression:"SMA(close, 20)",pane:"price"},
    {id:"bb_upper",name:"布林上轨",expression:"bb_mid + 2 * STD(close, 20)",pane:"price"},
    {id:"bb_lower",name:"布林下轨",expression:"bb_mid - 2 * STD(close, 20)",pane:"price"}
  ]
};
function readIndicatorLibrary(){
  return indicatorRows.map(row=>({id:row.id.value.trim(),name:row.name.value.trim(),
    expression:row.expression.value.trim(),pane:row.pane.value}));
}
function indicatorLibraryKey(library){
  return JSON.stringify((library||[]).map(d=>[d.id,d.name,d.expression,d.pane??"separate"]));
}
const factorTemplateNames={custom:"自定义因子",ema:"EMA",macd:"MACD",boll:"布林带",ut:"UT Bot",stc:"STC",hull:"Hull"};
function singletonFactorGroups(library){
  return library.map(d=>({id:d.id,name:d.name,kind:"custom",outputs:[d.id]}));
}
function savedFactorGroups(){
  const groups=state.profiles?.factor_groups||[];
  const known=new Set(groups.flatMap(g=>g.outputs.map(k=>k.toLowerCase())));
  return [...groups,...singletonFactorGroups(savedIndicatorCatalog().filter(d=>!known.has(d.id.toLowerCase())))];
}
function readFactorGroups(){
  return factorCards.map(card=>({id:card.id,name:card.name.value.trim(),kind:card.kind,outputs:card.rows.map(row=>row.boundId)}));
}
function factorGroupsKey(groups){
  return JSON.stringify(groups.map(g=>[g.id,g.name,g.kind,g.outputs]));
}
function catalogDirty(){
  return catalogBase!==null&&(indicatorLibraryKey(readIndicatorLibrary())!==indicatorLibraryKey(catalogBase)
    ||factorGroupsKey(readFactorGroups())!==factorGroupsKey(groupBase));
}
function savedIndicatorCatalog(){
  // An older service still supplies complete, strategy-local snapshots.
  const common=state.profiles?.indicator_catalog??state.draft?.indicator_library??[];
  if(typeof decisionEdit!=="undefined"&&decisionEdit&&state.draft?.score_only){
    const local=decisionEdit.indicator_library;
    const ids=new Set(local.map(x=>x.id.toLowerCase()));
    return [...local,...common.filter(x=>!ids.has(x.id.toLowerCase()))];
  }
  return common;
}
function indicatorInputs(definition,ids){
  const inputs=new Set();
  replaceIndicatorNames(definition.expression,{get(id){if(ids.has(id))inputs.add(id);}});
  return inputs;
}
function scoreIndicatorIds(profile){
  return [profile?.regime_score,profile?.direction_score].flatMap(layer=>
    (layer?.factors||[]).filter(f=>f.metric==="custom_indicator"&&f.metric_id).map(f=>f.metric_id.toLowerCase()));
}
function indicatorSubset(defs,roots){
  const byId=new Map(defs.map(d=>[d.id.toLowerCase(),d])),wanted=new Set(),todo=[...roots];
  while(todo.length){
    const id=todo.pop(),d=byId.get(id);
    if(!d||wanted.has(id))continue;
    wanted.add(id);for(const dep of indicatorInputs(d,byId))todo.push(dep);
  }
  return defs.filter(d=>wanted.has(d.id.toLowerCase()));
}
function profileIndicatorSubset(profile){
  const selected=indicatorSubset(savedIndicatorCatalog(),[...chartRoots,...scoreIndicatorIds(profile)]);
  const byId=new Map(selected.map(d=>[d.id.toLowerCase(),d])),ordered=[];
  for(const prior of state.draft?.indicator_library||[]){
    const id=prior.id.toLowerCase();
    if(byId.has(id)){ordered.push(byId.get(id));byId.delete(id);}
  }
  return [...ordered,...byId.values()];
}
function loadChartRoots(profile){
  const defs=profile?.indicator_library||[],ids=new Map(defs.map(d=>[d.id.toLowerCase(),d]));
  const implicit=new Set(scoreIndicatorIds(profile));
  for(const d of defs)for(const input of indicatorInputs(d,ids))implicit.add(input);
  chartRoots=new Set([...ids.keys()].filter(id=>!implicit.has(id)));
}
function replaceIndicatorNames(expression,rename){
  // A numeric exponent (1e-3) contains a letter too. Match the whole number first.
  return expression.replace(/(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?|[a-zA-Z][a-zA-Z0-9_]*/g,
    (token,offset)=>/^\s*\(/.test(expression.slice(offset+token.length))?token:rename.get(token.toLowerCase())??token);
}
function formulaTokens(expression){
  return (expression.toLowerCase().match(/(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?|[a-z][a-z0-9_]*|<=|>=|==|!=|\S/g)||[]).join(" ");
}
function resolveIndicatorTemplate(template,library){
  const available=new Map(library.map(d=>[d.id.toLowerCase(),d]));
  const additions=[],resolvedIds=new Map();
  // A custom file may contain forward references. Resolve the whole graph
  // before choosing names to avoid binding to an unrelated local definition.
  const byId=new Map(template.map(d=>[d.id.toLowerCase(),d])),ordered=[],visiting=new Set(),done=new Set();
  function visit(def){
    const key=def.id.toLowerCase();
    if(done.has(key))return;
    if(visiting.has(key))throw Error("指标循环引用 "+def.id);
    visiting.add(key);
    for(const k of indicatorInputs(def,byId))visit(byId.get(k));
    visiting.delete(key);done.add(key);ordered.push(def);
  }
  for(const d of template)visit(d);
  for(const def of ordered){
    const expression=replaceIndicatorNames(def.expression,resolvedIds),key=formulaTokens(expression);
    let selected;
    if(key){
      const sameFormula=d=>formulaTokens(d.expression)===key;
      const named=available.get(def.id.toLowerCase());
      selected=named&&sameFormula(named)?named:Array.from(available.values()).find(sameFormula);
    }
    if(!selected){
      let id=def.id;
      for(let n=2;available.has(id.toLowerCase());n++){
        const suffix="_"+n;
        id=def.id.slice(0,32-suffix.length)+suffix;
      }
      selected={...def,id,expression};
      available.set(id.toLowerCase(),selected);additions.push(selected);
    }
    resolvedIds.set(def.id.toLowerCase(),selected.id);
  }
  return {additions,resolvedIds};
}
function fillIndicatorSelect(row,selected,groupId){
  const groups=savedFactorGroups(),defs=new Map(savedIndicatorCatalog().map(d=>[d.id.toLowerCase(),d]));
  const group=groupId!==undefined?groups.find(g=>g.id===groupId):
    groups.find(g=>g.outputs.some(id=>id.toLowerCase()===selected.toLowerCase()));
  const picker=row.factorSelect,output=row.indicatorSelect;
  picker.replaceChildren(new Option(groups.length?"选择因子":"请先在因子库添加因子",""));
  for(const g of groups)picker.add(new Option(g.name,g.id));
  picker.value=group?.id??"";
  const outputs=(group?.outputs??[]).map(id=>defs.get(id.toLowerCase())).filter(Boolean);
  output.replaceChildren(...outputs.map(d=>new Option(d.name,d.id)));
  const present=outputs.find(d=>d.id.toLowerCase()===selected.toLowerCase());
  if(selected&&!present)output.add(new Option("缺少输出（"+selected+"）",selected));
  const directionOutput={ut:/^\s*UTCROSS\s*\(/i,stc:/^\s*STCTURN\s*\(/i,
    hull:/^\s*\(\s*(?:close|c)\s*>\s*([a-z][\w]*)\s*\)\s*-\s*\(\s*(?:close|c)\s*<\s*\1\s*\)\s*$/i}[group?.kind];
  const initial=outputs.find(d=>directionOutput?.test(d.expression))??outputs[0];
  output.value=present?.id??(selected||initial?.id||"");
  output.parentElement.hidden=!selected&&!group||!!group&&outputs.length===1;
  output.setCustomValidity(selected&&!present?"所引用的因子输出不存在，请重新选择。":"");
}
function fillReferenceOptions(row){
  row.insert.replaceChildren(new Option("选择要插入的因子输出",""));
  for(const card of factorCards){
    const group=el("optgroup");group.label=card.name.value.trim();
    for(const other of card.rows)if(other!==row)group.append(new Option(other.name.value.trim()+"（"+other.boundId+"）",other.boundId));
    if(group.children.length)row.insert.append(group);
  }
}
function rememberFactorSelection(id){
  const key="gatequant.factor-selection."+JSON.stringify(state.user?.id??null);
  try{
    if(id===undefined)return window.sessionStorage?.getItem(key);
    if(id)window.sessionStorage?.setItem(key,id);
    else window.sessionStorage?.removeItem(key);
  }catch{} // The catalog remains usable when the browser disables storage.
}
function updatePreviewScope(keepAll=false){
  const selection=$("indicator-preview-selection");
  selection.replaceChildren();
  if(!selectedFactor)return;
  selection.add(new Option("当前因子",selectedFactor.id));
  const canShowAll=factorCards.length>1&&indicatorRows.length<=24;
  if(canShowAll)selection.add(new Option("全部因子",""));
  selection.value=canShowAll&&keepAll?"":selectedFactor.id;
}
function selectFactorCard(card,redraw=true){
  const wasOpen=indicatorPreviewRequested;
  const changed=selectedFactor!==card||$("indicator-preview-selection").value!==(card?.id??"");
  selectedFactor=card;
  for(const item of factorCards){
    const active=item===card;
    item.box.hidden=!active;
    item.button.className=active?"selected":"";
    item.button.setAttribute("aria-pressed",String(active));
  }
  $("factor-empty").hidden=!!card;
  rememberFactorSelection(card?.id??null);
  updatePreviewScope();
  if(changed&&wasOpen){
    resetIndicatorPreview();
    if(redraw&&card)return drawIndicatorPreview(false);
  }
}
function syncIndicatorReferences(){
  for(const row of indicatorRows){
    row.insert.parentElement.hidden=indicatorRows.length<2;
    if(indicatorRows.length<=24||row.insert===document.activeElement)fillReferenceOptions(row);
    else row.insert.replaceChildren(new Option("选择要插入的因子输出",""));
  }
  updatePreviewScope($("indicator-preview-selection").value==="");
}
function syncScoreIndicatorOptions(renames=new Map()){
  const renamed=id=>renames.get(id?.toLowerCase())??id;
  for(const row of [...marketScoreRows,...scoreRows]){
    if(row.active==="custom_indicator"&&row.indicatorSelect){
      const current=row.indicatorSelect.value;
      fillIndicatorSelect(row,renamed(current));
      updateIndicatorLink(row);
    }
    const saved=row.cache?.custom_indicator;
    if(saved?.metric_id)saved.metric_id=renamed(saved.metric_id);
  }
}
function selectedIndicator(row){
  const id=row.indicatorSelect.value.toLowerCase();
  return indicatorRows.find(def=>def.originalId?.toLowerCase()===id);
}
function updateIndicatorLink(row){
  row.indicatorLink.textContent=selectedIndicator(row)?"编辑因子并查看 K 线图":"打开因子库";
}
function openScoreIndicator(row){
  setStrategyStep(0,true);
  const def=selectedIndicator(row);
  if(!def){
    $("indicator-library-title").scrollIntoView({block:"center"});
    $("indicator-add").focus({preventScroll:true});
    return;
  }
  selectFactorCard(def.card,false);
  def.box.scrollIntoView({block:"start"});def.box.tabIndex=-1;def.box.focus({preventScroll:true});
  let minutes=0,bestWeight=0;
  for(const frame of row.frames){
    const weight=row.frameWeights[frame.value].valueAsNumber;
    if(frame.checked&&weight>bestWeight){minutes=Number(frame.value);bestWeight=weight;}
  }
  const interval=minutes?(minutes%60===0?minutes/60+"h":minutes+"m"):undefined;
  return drawIndicatorPreview(true,interval);
}
let indicatorPreviewTimer,indicatorPreviewVersion=0,indicatorPreviewRequested=false;
function resetIndicatorPreview(){
  clearTimeout(indicatorPreviewTimer);indicatorPreviewVersion++;indicatorPreviewRequested=false;
  window.resetIndicatorChartPreview?.();
  $("indicator-chart-preview").hidden=true;
  txt("indicator-library-message","");
}
// Preview the draft formulas without updating the saved strategy. The
// chart subset can omit dependencies still needed by the decision rules.
function previewIndicatorProfile(profile,defs){
  const target=profile?.rules??profile;
  const library=target?.indicator_library;
  if(!library?.length)return profile;
  const current=new Map(defs.map(def=>[def.id.toLowerCase(),def]));
  const changed=library.some(def=>{
    const edit=current.get(def.id.toLowerCase());
    return edit&&edit.expression!==def.expression;
  });
  if(!changed)return profile;
  const ids=new Set(library.map(def=>def.id.toLowerCase()));
  const updated=library.map(def=>current.get(def.id.toLowerCase())??def);
  const deps=indicatorSubset(defs,ids).filter(def=>!ids.has(def.id.toLowerCase()));
  const next={...target,indicator_library:[...updated,...deps]};
  return profile.rules?{...profile,rules:next}:next;
}
async function drawIndicatorPreview(report,interval){
  clearTimeout(indicatorPreviewTimer);indicatorPreviewRequested=true;
  const version=++indicatorPreviewVersion;
  const selected=$("indicator-preview-selection").value;
  const defs=readIndicatorLibrary().map((def,i)=>({...def,id:indicatorRows[i].boundId}));
  const group=selected&&readFactorGroups().find(g=>g.id===selected);
  const subset=selected?indicatorSubset(defs,(group?.outputs??[]).map(id=>id.toLowerCase())):defs;
  const included=new Set(subset.map(d=>d.id.toLowerCase()));
  const rows=selected?indicatorRows.filter(row=>included.has(row.boundId.toLowerCase())):indicatorRows;
  if(!subset.length||rows.some(row=>row.id.value.trim()!==row.boundId)){
    txt("indicator-library-message","完成 ID 编辑后更新图表。");return;
  }
  const field=rows.flatMap(r=>[r.id,r.name,r.expression]).find(input=>!input.validity.valid);
  if(field){
    txt("indicator-library-message","图表等待有效的因子输出。"+field.validationMessage);
    if(report)reportFactorField(field);
    return;
  }
  const symbol=$("indicator-preview-symbol").value.trim().toUpperCase();
  if(!symbol){
    txt("indicator-library-message","请填写要预览的合约。");
    if(report)$("indicator-preview-symbol").focus();
    return;
  }
  const host=$("indicator-chart-preview");host.hidden=false;
  txt("indicator-library-message","正在按当前公式绘图…");
  try{
    if(subset.length>24)throw new Error("每张图最多预览 24 个输出，请检查所选因子及其依赖。");
    const profile=previewIndicatorProfile(state.draft,defs);
    await window.previewIndicatorChart({host,symbol,indicator_library:subset,interval,profile});
    if(version===indicatorPreviewVersion)txt("indicator-library-message","");
  }catch(error){
    if(version===indicatorPreviewVersion&&error.name!=="AbortError")
      txt("indicator-library-message",error.message||"暂时无法绘制因子。");
  }
}
function scheduleIndicatorPreview(){
  clearTimeout(indicatorPreviewTimer);indicatorPreviewVersion++;
  if(!indicatorRows.length){resetIndicatorPreview();return;}
  if(!indicatorPreviewRequested)return;
  txt("indicator-library-message","正在等待当前公式更新图表…");
  indicatorPreviewTimer=setTimeout(()=>drawIndicatorPreview(false),450);
}
function indicatorIdIssue(row){
  const key=row.id.value.trim().toLowerCase();
  if(!/^[a-z][a-z0-9_]{0,31}$/.test(key))return "ID 需为 1–32 位，使用英文字母开头。";
  if(indicatorReserved.has(key))return "ID 与字段或函数重名。";
  if(indicatorRows.some(other=>other!==row&&other.boundId.toLowerCase()===key))return "输出 ID 重复。";
  return "";
}
function savedIndicatorUses(id){
  const uses=id&&state.profiles?.indicator_usage?.[id];
  return Array.isArray(uses)?uses:[];
}
function reportFactorField(field){
  const card=factorCards.find(c=>c.box.contains(field));
  if(card&&card!==selectedFactor)selectFactorCard(card);
  const details=field.closest?.("details");if(details)details.open=true;
  field.reportValidity();field.focus();
}
function scoreReferenceControl(row){
  return row.indicatorSelect.parentElement.hidden?row.factorSelect:row.indicatorSelect;
}
function addFactorCard(group){
  const box=el("fieldset",undefined,"band-factor-row factor-card"),legend=el("legend",group.name);
  box.id="factor-detail-"+group.id;box.hidden=true;
  const button=el("button",group.name);
  button.type="button";button.dataset.factorId=group.id;
  button.setAttribute("aria-controls",box.id);button.setAttribute("aria-pressed","false");
  const header=el("div",undefined,"factor-card-header"),name=scoreField(header,"因子名称",el("input"));
  name.value=group.name;name.required=true;name.maxLength=64;
  const summary=el("span",undefined,"field-hint"),usageNote=el("small",undefined,"field-hint");
  const parameters=el("div",undefined,"field-grid three factor-parameters");
  const details=el("details",undefined,"factor-outputs"),content=el("div",undefined,"factor-output-list");
  const uses=el("div",undefined,"indicator-references");
  const card={id:group.id,kind:group.kind,box,button,legend,name,summary,parameters,details,content,usageNote,uses,rows:[]};
  button.onclick=()=>selectFactorCard(card);
  button.addEventListener("keydown",event=>{
    const visible=factorCards.filter(item=>!item.button.hidden);
    const index=visible.indexOf(card),last=visible.length-1;
    const next={ArrowDown:Math.min(index+1,last),ArrowUp:Math.max(index-1,0),Home:0,End:last}[event.key];
    if(next===undefined)return;
    event.preventDefault();selectFactorCard(visible[next]);visible[next].button.focus();
  });
  $("factor-list").append(button);
  header.append(summary);
  const copy=scoreAction("复制因子",()=>{
    independentFactor(card.name.value+" 副本",card.rows.map(r=>[r.boundId,r.name.value,r.expression.value,r.pane.value]));
  });
  header.append(copy);
  const add=scoreAction("添加输出",()=>{
    const {additions}=resolveIndicatorTemplate(indicatorTemplates.custom,readIndicatorLibrary());
    const row=appendIndicatorDefinition(additions[0],null,card);
    details.open=true;syncIndicatorReferences();catalogEdited();row.expression.focus();
  });
  details.append(el("summary","输出与公式"),content,add);
  box.append(legend,header,parameters,details,usageNote,uses,scoreAction("移除因子",()=>removeFactorOutputs(card,card.rows.slice())));
  box.addEventListener("input",()=>{txt("indicator-library-message","");catalogEdited();});
  name.addEventListener("change",syncIndicatorReferences);
  $("indicator-library-rows").append(box);factorCards.push(card);
  return card;
}
function appendIndicatorDefinition(def,originalId=null,card){
  const section=el("div",undefined,"factor-output"),grid=el("div",undefined,"field-grid three");
  const name=scoreField(grid,"输出名称",el("input")),id=scoreField(grid,"公式引用 ID",el("input"),
    "以英文字母开头，可含数字和下划线。例如 fast_ma。");
  name.value=def.name;name.required=true;name.maxLength=64;
  id.value=def.id;id.required=true;id.spellcheck=false;id.maxLength=32;
  const pane=scoreField(grid,"绘图位置",scoreOptions([["price","价格主图"],["separate","独立副图"]],def.pane??"separate"));
  section.append(grid);
  const expression=scoreField(section,"输出公式",el("input"));
  expression.type="text";expression.spellcheck=false;expression.required=true;expression.maxLength=512;
  expression.placeholder="例如 EMA(close, 20)";expression.value=def.expression;
  expression.className="studio-expression";
  const parameterGrid=installIndicatorParameters(card.parameters,expression);
  const insert=scoreField(section,"插入因子输出",el("select"));
  insert.addEventListener("input",event=>event.stopPropagation());
  insert.addEventListener("change",()=>{
    if(!insert.value)return;
    if(expression.value.length+insert.value.length+expression.selectionStart-expression.selectionEnd>512){
      insert.value="";txt("indicator-library-message","插入后超过 512 个字符，请先精简公式。");return;
    }
    expression.setRangeText(insert.value,expression.selectionStart,expression.selectionEnd,"end");
    insert.value="";expression.focus();expression.dispatchEvent(new Event("input",{bubbles:true}));
  });
  const row={id,name,expression,pane,insert,section,card,parameterGrid,details:card.details,box:card.box,
    usageNote:card.usageNote,boundId:def.id,originalId};
  installFormulaTools(row);
  insert.addEventListener("focus",()=>fillReferenceOptions(row));
  row.remove=scoreAction("移除输出",()=>removeFactorOutputs(card,[row]));
  section.append(row.remove);card.content.append(section);card.rows.push(row);indicatorRows.push(row);
  name.addEventListener("change",syncIndicatorReferences);
  id.addEventListener("change",()=>{
    const next=id.value.trim(),issue=indicatorIdIssue(row);
    if(issue){
      clearTimeout(indicatorPreviewTimer);
      id.value=row.boundId;id.setCustomValidity("");
      txt("indicator-library-message",issue+" 已保留原 ID "+row.boundId+"。");
      updateCatalogControls();return;
    }
    const old=row.boundId.toLowerCase();
    if(next!==row.boundId){
      for(const other of indicatorRows){
        other.expression.value=replaceIndicatorNames(other.expression.value,new Map([[old,next]]));
        other.syncNumbers?.();
      }
      row.boundId=next;
    }
    syncIndicatorReferences();catalogEdited();
  });
  return row;
}
function removeFactorOutputs(card,removed){
  const references=[];
  for(const row of removed){
    const key=row.boundId.toLowerCase();
    const original=(row.originalId||"").toLowerCase();
    for(const f of [...marketScoreRows,...scoreRows]){
      if(!original||f.active!=="custom_indicator"||f.indicatorSelect.value.toLowerCase()!==original)continue;
      references.push({name:(f.layer==="market"?"市场状态":"交易信号")+" / "+f.name.value.trim(),
        open:()=>{setStrategyStep(f.layer==="market"?2:3);const node=scoreReferenceControl(f);revealWorkField(node);node.focus();}});
    }
    if(original&&chartRoots.has(original))references.push({name:"当前草稿 / 图表因子",open:()=>{setStrategyStep(1);$("chart-strategy-note")?.focus();}});
    for(const use of savedIndicatorUses(row.originalId)){
      references.push({name:"已保存策略 / "+use.name,open:()=>{
        if(state.draft?.id!==use.profile_id){
          if(!confirmSwitch())return;
          const profile=getStored(use.profile_id);if(!profile)return;editProfile(profile);
        }
        const f=[...marketScoreRows,...scoreRows].find(f=>f.active==="custom_indicator"&&f.indicatorSelect.value.toLowerCase()===original);
        setStrategyStep(f?(f.layer==="market"?2:3):1);
        const node=f?scoreReferenceControl(f):$("chart-strategy-note");
        if(node){revealWorkField(node);node.focus();}
      }});
    }
    for(const other of indicatorRows){
      if(removed.includes(other)||!key)continue;
      if(replaceIndicatorNames(other.expression.value,new Map([[key,"#"]]))!==other.expression.value)
        references.push({name:other.card.name.value+" / "+other.name.value.trim(),open:()=>{
          selectFactorCard(other.card);other.details.open=true;other.expression.focus();
        }});
    }
  }
  if(references.length){
    card.uses.replaceChildren(el("span","请先调整引用"),...references.map(ref=>scoreAction(ref.name,()=>{
      card.uses.replaceChildren();ref.open();
    })));
    txt("indicator-library-message","请先调整这些引用："+[...new Set(references.map(ref=>ref.name))].join("、")+"。");
    return;
  }
  for(const row of removed){
    indicatorRows.splice(indicatorRows.indexOf(row),1);card.rows.splice(card.rows.indexOf(row),1);
    row.section.remove();row.parameterGrid.remove();
  }
  if(!card.rows.length){
    const index=factorCards.indexOf(card);factorCards.splice(index,1);card.box.remove();card.button.remove();
    if(card===selectedFactor){
      const next=factorCards[index]??factorCards.at(-1)??null;
      selectFactorCard(next);(next?.button??$("indicator-add")).focus();
    }
  }
  else card.uses.replaceChildren();
  syncIndicatorReferences();txt("indicator-library-message","");catalogEdited();
}
function editIndicatorLibrary(library,groups=singletonFactorGroups(library||[])){
  const previous=selectedFactor?.id??rememberFactorSelection();
  const expanded=new Set(factorCards.filter(c=>c.details.open).map(c=>c.id));
  const wasOpen=indicatorPreviewRequested;
  const all=wasOpen&&$("indicator-preview-selection").value==="";
  resetIndicatorPreview();
  $("indicator-library-rows").replaceChildren();$("factor-list").replaceChildren();indicatorRows.length=0;factorCards.length=0;
  catalogBase=library||[];groupBase=groups;catalogConflict=false;
  const byId=new Map(catalogBase.map(d=>[d.id,d])),byOutput=new Map();
  for(const group of groupBase){
    const card=addFactorCard(group);
    card.details.open=expanded.has(card.id);
    for(const output of group.outputs){
      const d=byId.get(output);
      byOutput.set(output,appendIndicatorDefinition(d,d.id,card));
    }
  }
  // The flat snapshot order participates in historical strategy comparisons.
  indicatorRows.splice(0,indicatorRows.length,...catalogBase.map(d=>byOutput.get(d.id)));
  selectFactorCard(factorCards.find(card=>card.id===previous)??factorCards[0]??null,false);
  syncIndicatorReferences();
  if(wasOpen&&selectedFactor){updatePreviewScope(all);drawIndicatorPreview(false);}
}
function acceptIndicatorCatalog(registry,force=false){
  if(!registry)return;
  const library=registry.indicator_catalog??state.draft?.indicator_library??[];
  const groups=registry.factor_groups??singletonFactorGroups(library);
  const changed=indicatorLibraryKey(catalogBase)!==indicatorLibraryKey(library)
    ||factorGroupsKey(groupBase)!==factorGroupsKey(groups);
  if(force||catalogBase===null||changed&&!catalogDirty()){
    editIndicatorLibrary(library,groups);
  }else if(changed)catalogConflict=true;
  syncScoreIndicatorOptions();
}
function catalogEdited(){
  scheduleIndicatorPreview();updateCatalogControls();
}
function updateCatalogControls(){
  const supported=Array.isArray(state.profiles?.indicator_catalog);
  const locked=!supported||!!state.readOnly||!!state.profileBusy||catalogBusy;
  updateIndicatorEditor(locked,supported&&!catalogBusy);
  const dirty=catalogDirty();
  $("save-indicator-catalog").disabled=locked||!dirty||catalogConflict;
  $("indicator-catalog-reload").hidden=!dirty&&!catalogConflict;
  $("indicator-catalog-reload").disabled=catalogBusy||!!state.profileBusy;
  txt("indicator-catalog-status",catalogConflict?"其他页面已更新因子库。请核对当前修改，再载入已保存版本。":
    catalogBusy?"正在保存因子库…":dirty?"因子库有未保存的修改":supported?"已保存 · 当前工作区共享":
    state.profiles?"因子库暂不可用，请刷新后重试。":"等待读取共享因子库");
}
async function saveIndicatorCatalog(event){
  event.preventDefault();updateCatalogControls();
  if($("save-indicator-catalog").disabled)return;
  for(const row of indicatorRows){
    if(row.id.value.trim()===row.boundId)continue;
    const issue=indicatorIdIssue(row);
    if(issue){row.id.setCustomValidity(issue);reportFactorField(row.id);return;}
    row.id.dispatchEvent(new Event("change"));
  }
  const field=Array.from($("indicator-library-controls").elements).find(input=>input.willValidate&&!input.validity.valid);
  if(field){reportFactorField(field);return;}
  const renames=Object.fromEntries(indicatorRows.filter(r=>r.originalId&&r.originalId!==r.boundId)
    .map(r=>[r.originalId,r.boundId]));
  const mapped=new Map(Object.entries(renames).map(([from,to])=>[from.toLowerCase(),to]));
  catalogBusy=true;state.profileBusy=true;formControls();
  let failure=null;
  try{
    const registry=await api("/api/indicators/save",{revision:state.profiles.revision,indicator_catalog:readIndicatorLibrary(),factor_groups:readFactorGroups(),renames});
    state.profiles=registry;
    chartRoots=new Set([...chartRoots].map(id=>(mapped.get(id)||id).toLowerCase()));
    syncScoreIndicatorOptions(mapped);
    acceptIndicatorCatalog(registry,true);
    // Keep any other form edits intact. The server only changed the indicator snapshot and references.
    const fresh=getStored(state.draft?.id);
    if(fresh&&!state.isNew&&!state.profileConflict)state.draft={...fresh};
    syncProfiles();txt("indicator-library-message","已保存到工作区因子库。");
  }catch(e){failure=e;}
  finally{catalogBusy=false;state.profileBusy=false;formControls();}
  if(failure){
    if(failure.status===409){
      try{await fetchProfiles();}catch(e){notice(e.message);}
    }
    txt("indicator-library-message",failure.message);
  }
}
function updateIndicatorEditor(locked,editable){
  filterFactorCards();
  const {issues,deps}=studioDependencies(readIndicatorLibrary());
  $("factor-create-controls").disabled=locked;
  $("indicator-library-controls").disabled=locked;
  $("indicator-preview").disabled=!editable||!indicatorRows.length;
  for(const card of factorCards){
    const name=card.name.value.trim(),names=card.rows.map(row=>row.name.value.trim()||row.boundId);
    card.name.setCustomValidity(name?"":"请输入因子名称。");
    card.button.textContent=name||"自定义因子";
    card.legend.textContent=name||"自定义因子";card.summary.textContent="输出 · "+names.join("、");
    const uses=new Set(card.rows.flatMap(row=>savedIndicatorUses(row.originalId).map(use=>use.name)));
    const snapshots=new Set(card.rows.flatMap(row=>(state.profiles?.indicator_snapshots?.[row.originalId]||[]).map(use=>use.name)));
    card.usageNote.textContent=[uses.size?"已保存策略引用 · "+[...uses].join("、"):"",
      snapshots.size?"相同公式的独立副本 · "+[...snapshots].join("、")+"。修改因子库不会改动这些策略。":""].filter(Boolean).join("　");
    card.usageNote.hidden=!uses.size&&!snapshots.size;
    syncBundleParameters(card);
  }
  for(const row of indicatorRows){
    row.remove.hidden=row.card.rows.length===1;
    row.id.setCustomValidity(indicatorIdIssue(row));
    row.name.setCustomValidity(row.name.value.trim()?"":"请输入输出名称。");
    const key=row.boundId.toLowerCase(),issue=issues.get(key),refs=[...(deps.get(key)||[])];
    row.info.textContent=issue||[row.expression.value.length+" / 512",refs.length?"引用 "+refs.join("、"):"直接计算"].join(" · ");
    row.info.dataset.invalid=issue?"yes":"no";
    row.expression.setCustomValidity(row.expression.value.trim()?issue||"":"请输入输出公式。");
  }
}
function createTemplateFactor(kind){
  const template=indicatorTemplates[kind],library=readIndicatorLibrary(),byId=new Map(library.map(d=>[d.id.toLowerCase(),d]));
  // Linked outputs store a reference to the original calculation. Compare the underlying formulas
  // so adding the same preset again finds the existing card, including any local output aliases.
  for(const candidate of factorCards.filter(card=>card.kind===kind)){
    const aliases=new Map(candidate.rows.filter(r=>byId.has(r.expression.value.trim().toLowerCase()))
      .map(r=>[r.expression.value.trim().toLowerCase(),r.boundId]));
    const local=candidate.rows.map(r=>{
      const source=byId.get(r.expression.value.trim().toLowerCase());
      return {id:r.boundId,expression:source?replaceIndicatorNames(source.expression,aliases):r.expression.value};
    });
    if(!resolveIndicatorTemplate(template,local).additions.length)return candidate;
  }
  const {additions,resolvedIds}=resolveIndicatorTemplate(template,library);
  const existing=template.map(d=>indicatorRows.find(row=>row.boundId===resolvedIds.get(d.id)));
  const first=existing.find(Boolean);
  if(!additions.length&&first&&existing.every(row=>row?.card===first.card))return first.card;
  // A matching standalone legacy line can become the first output, preserving its ID and every reference.
  let card=first?.card;
  if(existing[0]&&card.rows.length===1&&(card.kind===kind||card.kind==="custom"&&!state.profiles?.factor_groups)){
    if(card.kind!==kind){card.kind=kind;card.name.value=factorTemplateNames[kind];}
  }else{
    let id=kind,name=factorTemplateNames[kind];
    for(let n=2;factorCards.some(c=>c.id.toLowerCase()===id);n++)id=kind+"_"+n;
    for(let n=2;factorCards.some(c=>c.name.value===name);n++)name=factorTemplateNames[kind]+" "+n;
    card=addFactorCard({id,name,kind});
  }
  const aliases=new Map();
  for(const def of template){
    const target=resolvedIds.get(def.id),match=indicatorRows.find(row=>row.boundId===target);
    if(match?.card===card)continue;
    const added=additions.find(d=>d.id===target);
    if(added){
      appendIndicatorDefinition({...added,expression:replaceIndicatorNames(added.expression,aliases)},null,card);
    }else{
      // An output supplied by another factor is linked, so its calculation is still configured once.
      const alias=resolveIndicatorTemplate([{...def,expression:""}],readIndicatorLibrary()).additions[0];
      appendIndicatorDefinition({...alias,expression:target},null,card);aliases.set(target.toLowerCase(),alias.id);
    }
  }
  if(kind==="custom")card.details.open=true;
  syncIndicatorReferences();selectFactorCard(card);catalogEdited();return card;
}

// Templates that compile to ordinary, portable indicator definitions.
const studioTemplates={
  volatility:["ATR 波动与过滤",[
    ["atr_pct","ATR 波动率 %","100 * ATR(14) / close"],
    ["atr_ok","低波动通过","atr_pct < 0.30"]]],
  strength:["RSI 双向回归",[
    ["rsi_line","RSI 快线","RSI(close, 14)"],
    ["rsi_back","超卖回升 / 超买回落","CROSS(rsi_line, 30) - CROSSUNDER(rsi_line, 70)"]]],
  channel:["区间突破 · 前高前低",[
    ["prev_upper","前 20 根高点","REF(HHV(high, 20), 1)","price"],
    ["prev_lower","前 20 根低点","REF(LLV(low, 20), 1)","price"],
    ["channel_side","突破方向","(close > prev_upper) - (close < prev_lower)"]]],
  volume:["成交量放大",[
    ["relative_vol","相对成交量","volume / REF(SMA(volume, 20), 1)"],
    ["vol_pass","量能通过","relative_vol >= 1.5"]]],
  trendfilter:["UT + Hull + ATR 条件",[
    ["trail_line","UT 跟踪线","UTTRAIL(2, 6)","price"],
    ["trail_side","UT 交叉","UTCROSS(trail_line, 1)"],
    ["filter_hma","Hull 均线","HULL(55)","price"],
    ["volatility_pct","ATR 占比 %","100 * ATR(14) / close"],
    ["filter_side","同向且低波动","IF(volatility_pct < 0.30, (trail_side > 0) * (close > filter_hma) - (trail_side < 0) * (close < filter_hma), 0)"]]]
};
function independentFactor(name,definitions){
  const used=new Set(indicatorRows.map(r=>r.boundId.toLowerCase())),mapping=new Map();
  for(const [key] of definitions){
    let next=key;
    for(let n=2;used.has(next.toLowerCase());n++){
      const suffix="_"+n;next=key.slice(0,32-suffix.length)+suffix;
    }
    used.add(next.toLowerCase());mapping.set(key.toLowerCase(),next);
  }
  let id="bundle";
  for(let n=2;factorCards.some(c=>c.id.toLowerCase()===id);n++)id="bundle_"+n;
  const card=addFactorCard({id,name:name.slice(0,64),kind:"custom"});
  for(const [key,title,formula,pane="separate"] of definitions){
    appendIndicatorDefinition({id:mapping.get(key.toLowerCase()),name:title,expression:replaceIndicatorNames(formula,mapping),pane},null,card);
  }
  $("factor-filter").value="";card.details.open=true;
  syncIndicatorReferences();selectFactorCard(card);catalogEdited();
  return card;
}
function filterFactorCards(){
  const query=$("factor-filter").value.trim().toLowerCase();
  let matches=0;
  for(const card of factorCards){
    const haystack=[card.name.value,...card.rows.flatMap(r=>[r.name.value,r.boundId,r.expression.value])].join(" ").toLowerCase();
    card.button.hidden=!!query&&!haystack.includes(query);
    if(!card.button.hidden)matches++;
  }
  $("factor-no-match").hidden=!query||!!matches;
}
function studioDependencies(library){
  const available=new Map(library.map(row=>[row.id.toLowerCase(),row]));
  const allowed=new Set("open high low close volume o h l c v vol tr time bar_index mark_price funding_bps oi open_interest true false self".split(" "));
  const deps=new Map(),issues=new Map();
  for(const d of library){
    const key=d.id.toLowerCase(),refs=new Set();
    replaceIndicatorNames(d.expression,{get(name){
      if(!/^[a-z]/.test(name))return;
      if(available.has(name))refs.add(name);
      else if(!allowed.has(name))issues.set(key,"未知字段或输出 "+name);
    }});
    if(d.expression.length>512)issues.set(key,"公式不能超过 512 个字符");
    deps.set(key,refs);
  }
  const seen=new Set(),visiting=new Set();
  function visit(key){
    if(visiting.has(key)){issues.set(key,"存在循环引用 · "+available.get(key).id);return;}
    if(seen.has(key))return;
    visiting.add(key);
    for(const child of deps.get(key)){
      visit(child);
      if(issues.has(child)&&!issues.has(key))issues.set(key,"请先检查 "+available.get(child).id);
    }
    visiting.delete(key);seen.add(key);
  }
  for(const key of deps.keys())visit(key);
  return {issues,deps};
}
function formulaLiterals(source){
  // Never expose the digits of EMA20, the exponent in 1e-3, or signs of subtraction as independent parameters.
  return Array.from(source.matchAll(/[A-Za-z][A-Za-z0-9_]*|(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?/g))
    .filter(m=>!/[A-Za-z]/.test(m[0][0])).map(m=>{
      const prefix=source.slice(0,m.index),before=prefix.trimEnd();
      const period=/(?:ATR\s*\(|(?:REF|SMA|EMA|RMA|WMA|HHV|LLV|STD|RSI)\s*\([^()]+,)\s*$/i.exec(prefix);
      const title=period?period[0].split("(")[0].trim()+" 周期":/[<>!=]=?$/.test(before)?"比较阈值":/[*\/]$/.test(before)?"系数":"常量";
      return {at:m.index,value:m[0],title};
    });
}
function installLiteralControls(row){
  const detail=el("details",undefined,"formula-literals"),title=el("summary"),grid=el("div",undefined,"field-grid three");
  detail.append(title,grid);row.section.append(detail);
  const box=row.expression;
  let editing=false;
  function sync(){
    if(editing)return;
    const numbers=formulaLiterals(box.value);
    detail.hidden=!numbers.length||!!editableIndicatorCall(box.value)||row.card.kind!=="custom";
    grid.replaceChildren();
    if(detail.hidden)return;
    title.textContent="调整公式数值 · "+numbers.length+" 项";
    numbers.forEach(({value,title},i)=>{
      const input=scoreNumber(grid,(i+1)+" · "+title,Number(value),null,null,"调整该处数值会同步改写公式。");
      input.required=false;
      input.step="any";input.addEventListener("input",event=>{
        event.stopPropagation();
        if(!Number.isFinite(input.valueAsNumber)||input.valueAsNumber<0){
          input.setCustomValidity("在原公式中修改正负号，此处填写非负数。");return;
        }
        const item=formulaLiterals(box.value)[i];if(!item)return;
        const updated=box.value.slice(0,item.at)+input.value+box.value.slice(item.at+item.value.length);
        if(updated.length>512){input.setCustomValidity("更新后超过 512 个字符。");return;}
        input.setCustomValidity("");editing=true;
        try{box.value=updated;box.dispatchEvent(new Event("input",{bubbles:true}));}
        finally{editing=false;}
      });
    });
  }
  row.syncNumbers=sync;box.addEventListener("input",sync);sync();
}
function installFormulaTools(row){
  const bar=el("div",undefined,"formula-tools"),info=el("small",undefined,"field-hint");
  const helper=el("select");
  helper.setAttribute("aria-label","插入函数示例");
  helper.add(new Option("插入函数或示例",""));
  for(const formula of ["EMA(close, 20)","SMA(close, 20)","RSI(close, 14)","ATR(14)","100 * ATR(14) / close",
      "REF(close, 1)","HHV(high, 48)","LLV(low, 48)","STD(close, 20)","CROSS(close, EMA(close, 20))",
      "CROSSUNDER(close, EMA(close, 20))","IF(close > open, 1, 0)","UTTRAIL(2, 6)","HULL(55)","MAX(high, REF(close, 1))"]){
    helper.add(new Option(formula,formula));
  }
  helper.addEventListener("input",e=>e.stopPropagation());
  helper.addEventListener("change",()=>{
    if(!helper.value)return;
    const box=row.expression;
    if(box.value.length-box.selectionEnd+box.selectionStart+helper.value.length>512){
      txt("indicator-library-message","插入后超过 512 个字符，请先精简公式。");
    }else{
      box.setRangeText(helper.value,box.selectionStart,box.selectionEnd,"end");
      box.dispatchEvent(new Event("input",{bubbles:true}));box.focus();
    }
    helper.value="";
  });
  const attach=scoreAction(state.draft?.rules?"加入当前策略":"加入交易评分",()=>{
    if(state.readOnly||state.profileBusy||catalogBusy)return;
    if(state.draft?.rules){
      if(catalogDirty()||!row.originalId||catalogConflict){txt("indicator-library-message","请先保存共享因子。");return;}
      try{
        attachFactor(row.originalId);setStrategyStep(2,true);
        const section=document.querySelector('#factor-step-2 [data-section="factors"]');
        if(section){section.open=true;section.querySelector("summary").focus();}
        txt("profile-message","该因子已在本策略中，可在第 2–4 步的公式内插入。");
      }
      catch(e){txt("indicator-library-message",e.message);}
      return;
    }
    if(!state.draft||(!state.isNew&&state.draft.id==="baseline")||editingDemo()){
      txt("indicator-library-message","先在策略库新建或选择可编辑的策略。");return;
    }
    if(catalogDirty()||!row.originalId||catalogConflict){txt("indicator-library-message","请先保存因子库，再加入交易评分。");return;}
    if(scoreRows.length>=16){txt("indicator-library-message","当前交易因子已达 16 个。");return;}
    const existing=scoreRows.find(r=>r.active==="custom_indicator"&&r.indicatorSelect.value.toLowerCase()===row.originalId.toLowerCase());
    const defs=profileIndicatorSubset(readDraft()),roots=defs.map(d=>d.id.toLowerCase());
    if(!existing&&indicatorSubset(savedIndicatorCatalog(),[...roots,row.originalId.toLowerCase()]).length>24){
      txt("indicator-library-message","加入后将超过每个策略 24 个输出上限，请先减少图表输出或评分因子。");return;
    }
    const target=existing||appendScoreFactor({name:nextScoreName(scoreRows,row.name.value.trim().slice(0,24)),metric:"custom_indicator",
      metric_id:row.originalId,weight:1,scoring:"formula",score_formula:"100 * x",sample_minutes:[15],sample_weights:{"15":100}},"entry");
    if(!existing)scoreChanged();
    setStrategyStep(3,true);revealWorkField(target.scoreFormula);target.scoreFormula.focus();
    txt("profile-message",existing?"已定位当前评分因子。":"已加入草稿，默认按 15 分钟、100 × x 评分。请核对输出单位、权重与门槛再保存。");
  });
  bar.append(helper,attach);row.section.append(bar,info);row.info=info;
  installLiteralControls(row);
}
function buildSignalOutputs(id,groups){
  const out=[],ids=new Set(indicatorRows.map(r=>r.boundId.toLowerCase()));
  const add=(suffix,name,expression)=>{
    const key=id+suffix;
    if(!/^[A-Za-z][A-Za-z0-9_]{0,31}$/.test(key)||indicatorReserved.has(key.toLowerCase())||ids.has(key.toLowerCase()))
      throw new Error("请更换方向 ID，输出 "+key+" 重复、过长或不合法。");
    if(expression.length>512)throw new Error(name+" 公式超过 512 字，请将部分条件拆成独立因子。");
    out.push([key,name,expression]);return key;
  };
  function group(which,suffix,title){
    const {mode,rows}=groups[which];
    if(!rows.length)return "";
    const parts=rows.map(([a,op,b])=>{
      if(!a||!b)throw new Error(title+" 存在未填写的条件。");
      if(![">",">=","<","<=","==","!=","CROSS","CROSSUNDER"].includes(op))throw new Error("请选择比较方式。");
      return op.startsWith("CROSS")?op+"("+a+", "+b+")":"("+a+" "+op+" "+b+")";
    });
    const expression=mode==="all"?parts.join(" * "):"("+parts.join(" + ")+" > 0)";
    return add(suffix,title,expression);
  }
  const filter=group(0,"_ok","共同过滤"),bull=group(1,"_long","做多条件"),bear=group(2,"_short","做空条件");
  if(!bull&&!bear)throw new Error("请至少保留一条做多或做空条件。");
  const spread=(bull||"0")+" - "+(bear||"0");
  add("","交易方向",filter?"IF("+filter+", "+spread+", 0)":spread);
  const defs=[...readIndicatorLibrary(),...out.map(([key,name,expression])=>({id:key,name,expression}))];
  if(indicatorSubset(defs,[id.toLowerCase()]).length>24)throw new Error("组合的依赖超过 24 个输出，请精简条件。");
  const {issues}=studioDependencies(defs);
  for(const [key] of out)if(issues.has(key.toLowerCase()))throw new Error(issues.get(key.toLowerCase()));
  return out;
}
function initSignalComposer(){
  const dialog=$("compose-dialog"),host=$("compose-groups"),groups=[];
  function preview(){
    try{
      const result=buildSignalOutputs($("compose-id").value.trim(),groups.map(g=>({
        mode:g.mode.value,rows:g.rows.map(row=>row.fields.map(field=>field.value.trim()))})));
      txt("compose-preview",result.map(([id,,formula])=>id+" = "+formula).join("\n"));
      txt("compose-feedback","");$("compose-add").disabled=false;return result;
    }catch(e){txt("compose-feedback",e.message);txt("compose-preview","");$("compose-add").disabled=true;return null;}
  }
  function insert(g,defaults=["close",">","open"]){
    if(g.rows.length>=6)return;
    const box=el("div",undefined,"studio-condition"),fields=[el("input"),el("select"),el("input")];
    const row={box,fields};
    for(const op of [">",">=","<","<=","==","!=","CROSS","CROSSUNDER"]){
      fields[1].add(new Option(({CROSS:"上穿",CROSSUNDER:"下穿"})[op]||op,op));
    }
    fields.forEach((f,i)=>{
      f.setAttribute("aria-label",["左值","比较方式","右值"][i]);
      if(i!==1){f.setAttribute("list","compose-operands");f.spellcheck=false;f.maxLength=100;f.placeholder="字段 / 公式 / 数值";}
      f.value=defaults[i];box.append(f);
    });
    const remove=scoreAction("移除",()=>{g.rows.splice(g.rows.indexOf(row),1);box.remove();g.add.disabled=false;preview();});
    box.append(remove);g.rows.push(row);g.box.append(box);g.add.disabled=g.rows.length>=6;preview();
  }
  $("compose-signal").onclick=()=>{
    host.replaceChildren();groups.length=0;
    const list=el("datalist");list.id="compose-operands";
    for(const [id,name] of [...["open","high","low","close","volume","ATR(14)","EMA(close, 20)","RSI(close, 14)"].map(k=>[k,k]),
        ...indicatorRows.map(r=>[r.boundId,r.name.value])])list.append(new Option(name,id));
    host.append(list);
    let n=1;
    while(indicatorRows.some(r=>r.boundId.toLowerCase().startsWith("side"+n+"_")||r.boundId.toLowerCase()==="side"+n))n++;
    $("compose-id").value="side"+n;$("compose-name").value="多空条件组合 "+n;
    for(const title of ["共同过滤","做多条件","做空条件"]){
      const box=el("fieldset"),heading=el("div",undefined,"studio-bar"),mode=el("select");
      mode.setAttribute("aria-label",title+"合并方式");
      mode.add(new Option("全部符合","all"));mode.add(new Option("任一符合","any"));
      const g={box,mode,rows:[]};g.add=scoreAction("＋ 条件",()=>insert(g));
      heading.append(el("strong",title),mode,g.add);box.append(heading);host.append(box);groups.push(g);
    }
    insert(groups[0],["100 * ATR(14) / close","<","0.30"]);
    insert(groups[1],["close","CROSS","EMA(close, 20)"]);
    insert(groups[2],["close","CROSSUNDER","EMA(close, 20)"]);
    preview();dialog.showModal();
  };
  dialog.addEventListener("input",preview);
  dialog.querySelectorAll("[data-dismiss]").forEach(btn=>btn.onclick=()=>dialog.close());
  $("compose-add").onclick=()=>{
    const name=$("compose-name").value.trim(),outputs=preview();
    if(!name||!outputs||state.readOnly||state.profileBusy||catalogBusy){
      if(!name)txt("compose-feedback","请输入因子名称。");return;
    }
    dialog.close();independentFactor(name,outputs);txt("indicator-library-message","组合已添加到草稿。可以修改下方各输出公式，保存后可加入交易评分。");
  };
}

document.addEventListener("DOMContentLoaded",()=>{
  $("factor-filter").addEventListener("input",filterFactorCards);
  $("factor-filter").addEventListener("keydown",event=>{if(event.key==="Enter")event.preventDefault();});
  for(const [key,[name]] of Object.entries(studioTemplates))$("indicator-template").add(new Option(name,key));
  if($("compose-dialog")?.querySelectorAll)initSignalComposer();
  $("indicator-catalog-form").addEventListener("submit",saveIndicatorCatalog);
  $("indicator-catalog-reload").onclick=async()=>{
    if(catalogDirty()&&!window.confirm("放弃未保存的因子库修改，载入已保存的定义？"))return;
    try{
      await fetchProfiles();acceptIndicatorCatalog(state.profiles,true);updateCatalogControls();
    }catch(e){txt("indicator-library-message",e.message);}
  };
  $("indicator-preview-selection").onchange=scheduleIndicatorPreview;
  $("indicator-preview-symbol").onchange=scheduleIndicatorPreview;
  $("indicator-template").addEventListener("input",event=>event.stopPropagation());
  $("indicator-add").onclick=()=>{
    $("factor-filter").value="";
    const kind=$("indicator-template").value,card=Object.hasOwn(studioTemplates,kind)?independentFactor(...studioTemplates[kind]):createTemplateFactor(kind);
    filterFactorCards();
    selectFactorCard(card);
    card.box.scrollIntoView({block:"nearest"});(kind==="custom"?card.rows[0].expression:card.name).focus();
  };
  $("indicator-preview").onclick=()=>drawIndicatorPreview(true);
});
