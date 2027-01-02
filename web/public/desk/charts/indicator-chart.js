"use strict";

function chartSeriesStyle(def,fallback){
  const expr=(def.expression||"").trim();
  if(/^(?:UTTRAIL|SUPERTREND)\s*\(/i.test(expr))return {style:"trail",color:"#52dbad"};
  if(/^HULL\s*\(/i.test(expr))return {style:"hull",color:"#8eb9ff"};
  if(/^UTCROSS\s*\(/i.test(expr)||/^hull_signal$/i.test(def.id))
    return {style:"signal",color:"#60d7ae"};
  return {style:"line",color:fallback};
}

function chartTrail(ctx,rows,at,x,y,frame){
  let last=null;
  ctx.save();ctx.lineWidth=1.55;ctx.lineCap="round";ctx.lineJoin="round";
  for(const b of rows){
    const value=at(b.ts);
    if(!Number.isFinite(value)){last=null;continue;}
    const up=b.close>=value,px=x(b.ts),py=y(value);
    ctx.strokeStyle=up?"#4cddb0":"#ff827d";
    ctx.beginPath();
    if(last&&b.ts-last.ts===frame&&last.up===up){
      ctx.moveTo(last.x,last.y);ctx.lineTo(px,last.y);ctx.lineTo(px,py);
    }else{
      ctx.moveTo(px-1,py);ctx.lineTo(px+1,py);
    }
    ctx.stroke();
    last={ts:b.ts,x:px,y:py,up};
  }
  ctx.restore();
}

function chartPulses(ctx,rows,at,x,axis,height){
  const mid=Math.round(height/2)+.5,w=Math.max(1,Math.min(5,axis.step*.5));
  ctx.fillStyle="#354239";ctx.fillRect(axis.left,mid,axis.right-axis.left,1);
  for(const b of rows){
    const v=at(b.ts);
    if(!Number.isFinite(v)||!v)continue;
    ctx.fillStyle=v>0?"#4dd6a7":"#f8857c";
    const h=Math.max(2,Math.min(14,mid-4));
    ctx.fillRect(x(b.ts)-w/2,v>0?mid-h:mid+1,w,h);
  }
}

// Both views send their displayed candles to the strategy's formula evaluator.
function createIndicatorChartLayers(pricePanel, redraw, requestHistory, bindNavigation, paneSettings, volumeCanvas,
                                    dock=null, dockReading=null) {
  const colors=["#93ceff","#edb869","#be9af2","#6bd5c1","#ff9ca4","#c8db72"];
  const formatter=new Intl.NumberFormat("zh-CN",{maximumSignificantDigits:7});
  const clock=new Intl.DateTimeFormat("zh-CN",{timeZone:"Asia/Shanghai",month:"2-digit",day:"2-digit",
    hour:"2-digit",minute:"2-digit",hourCycle:"h23"});
  const host=document.createElement("section"), legend=document.createElement("div");
  const status=document.createElement("span"), ordering=document.createElement("div"), panes=document.createElement("div");
  host.className="tc-indicator-layers";legend.className="tc-layer-legend";host.hidden=true;
  legend.setAttribute("role","group");legend.setAttribute("aria-label","图表指标");
  panes.className="tc-layer-panes";panes.setAttribute("role","group");panes.setAttribute("aria-label","指标副图");
  ordering.className="tc-layer-order";
  status.className="tc-layer-status";status.setAttribute("role","status");
  host.append(legend,panes);pricePanel.after(host);
  let library=[], libraryKey="", layers=[], warmup=0, requestKey="", controller=null, timer=null;
  let timestamps=new Map(), values={}, error="", interestNote="", preferenceScope=null, seriesKey=null,sourceBars=[];
  const transientPreferences=new Map();
  const transientOrders=new Map();
  let drag=null,legendVisible=true,bulkChange=false;
  const allToggle=document.createElement("button");
  allToggle.type="button";allToggle.className="tc-layers-toggle";
  allToggle.onclick=()=>{
    const show=!layers.some(layer=>layer.shown);
    bulkChange=true;
    try{
      for(const layer of layers)if(layer.shown!==show)layer.toggle();
    }finally{bulkChange=false;}
    placePanels();redraw();
  };
  const dockFields=dockReading?readingFields(dockReading):null;
  const dockDeck=dockReading?.closest?.("#terminal-deck");

  function readingFields(parent){
    const value=document.createElement("b"), time=document.createElement("time"), name=document.createElement("span");
    parent.append(name,document.createTextNode(" "),value,document.createTextNode(" "),time);
    return {name,value,time};
  }

  function updateReading(fields,value,ts){
    fields.value.textContent=value;
    fields.time.textContent=ts===null?"":clock.format(ts*1000);
    fields.time.dateTime=ts===null?"":new Date(ts*1000).toISOString();
  }
  function updateDockCursor(x=null){
    if(!dockDeck)return;
    const offset=x===null?null:x-dockDeck.getBoundingClientRect().left-dockDeck.clientLeft;
    const visible=offset!==null&&offset>=0&&offset<=dockDeck.clientWidth;
    dockDeck.classList.toggle("has-chart-cursor",visible);
    if(visible)dockDeck.style.setProperty("--dock-cursor-x",offset+"px");
  }

  function paneToggle(key, name, panel, onToggle, container=paneSettings) {
    const storageKey="gatequant.chart.pane."+JSON.stringify([preferenceScope,key]);
    const label=document.createElement("label"),input=document.createElement("input"),kind=document.createElement("small");
    kind.textContent=panel?"副图":"主图";
    input.type="checkbox";input.setAttribute("role","switch");input.setAttribute("aria-label",name);
    label.append(input,document.createTextNode(name),kind);container.append(label);
    let hidden=transientPreferences.get(storageKey)??false;
    try{
      const storage=window.localStorage;
      if(storage&&!transientPreferences.has(storageKey))hidden=storage.getItem(storageKey)==="hidden";
    }catch{}
    function show(visible,remember){
      input.checked=visible;if(panel)panel.hidden=!visible;onToggle?.(visible,remember);
      if(remember){
        try{
          if(visible)window.localStorage.removeItem(storageKey);else window.localStorage.setItem(storageKey,"hidden");
          transientPreferences.delete(storageKey);
        }catch{transientPreferences.set(storageKey,!visible);}
        if(!bulkChange)redraw();
      }
    }
    show(!hidden,false);
    input.onchange=()=>show(input.checked,true);
    return ()=>show(!input.checked,true);
  }

  const orderKey=()=> "gatequant.chart.order."+JSON.stringify(preferenceScope);
  function syncLegend(){
    const any=layers.some(layer=>layer.shown);
    legend.hidden=!legendVisible||!any;
    host.hidden=legend.hidden&&panes.hidden;
    allToggle.textContent=any?"全部隐藏":"全部显示";
  }
  function placePanels() {
    const visible=layers.filter(layer=>layer.panel&&layer.shown);
    const backdrop=dock?visible.pop():null;
    for(const layer of layers){
      layer.inDock=layer===backdrop;
      if(layer.canvas)layer.canvas.tabIndex=layer.inDock?-1:0;
    }
    if(dock){
      dock.replaceChildren(...(backdrop?[backdrop.panel]:[]));
      dock.hidden=!backdrop;
    }
    if(dockReading){
      dockReading.hidden=!backdrop;
      dockFields.name.textContent=backdrop?.def.name??"";
      updateReading(dockFields,"—",null);
    }
    if(!backdrop)updateDockCursor();
    panes.replaceChildren(...visible.map(layer=>layer.panel));
    panes.hidden=!visible.length;
    syncLegend();
  }
  function applyOrder() {
    legend.replaceChildren(...layers.map(layer=>layer.item),status);
    ordering.replaceChildren(...layers.map(layer=>layer.settingsRow));
    placePanels();
  }
  function moveLayer(layer,target){
    const i=layers.indexOf(layer);
    if(i<0||target<0||target>=layers.length||target===i)return;
    layers.splice(i,1);layers.splice(target,0,layer);
    const key=orderKey(), ids=layers.map(l=>l.id);
    try{window.localStorage.setItem(key,JSON.stringify(ids));transientOrders.delete(key);}
    catch{transientOrders.set(key,ids);}
    applyOrder();
    layer.handle.focus({preventScroll:true});
    layer.settingsRow.scrollIntoView?.({block:"nearest"});
    redraw();
  }

  function dropTarget(y){
    const rows=layers.filter(layer=>layer!==drag.layer);
    const before=rows.findIndex(layer=>{
      const rect=layer.settingsRow.getBoundingClientRect();
      return y<rect.top+rect.height/2;
    });
    const target=before<0?rows.length:before;
    drag.marker?.classList.remove("tc-layer-drop-before","tc-layer-drop-after");
    drag.marker=(rows[target]||rows.at(-1))?.settingsRow;
    drag.marker?.classList.add(before<0?"tc-layer-drop-after":"tc-layer-drop-before");
    drag.target=target;
  }
  function followDrag(){
    if(!drag)return;
    const box=drag.scroll.getBoundingClientRect();
    const delta=drag.y<box.top+23?-7:drag.y>box.bottom-23?7:0;
    const previous=drag.scroll.scrollTop;
    drag.scroll.scrollTop+=delta;
    dropTarget(drag.y);
    drag.frame=drag.scroll.scrollTop!==previous?requestAnimationFrame(followDrag):null;
  }
  function finishDrag(commit){
    if(!drag)return;
    const {layer,target,marker,frame}=drag;
    drag=null;
    if(frame!==null)cancelAnimationFrame(frame);
    layer.settingsRow.classList.remove("tc-layer-dragging");
    marker?.classList.remove("tc-layer-drop-before","tc-layer-drop-after");
    if(commit)moveLayer(layer,target);
  }
  function addSortHandle(layer){
    const handle=document.createElement("button");
    handle.type="button";handle.className="tc-layer-handle";handle.textContent="⠿";
    handle.title="拖动排序，键盘也可用方向键";
    handle.setAttribute("aria-label","排序 "+layer.def.name);
    handle.onkeydown=e=>{
      if(e.key==="Escape"&&drag){e.stopPropagation();finishDrag(false);return;}
      if(!["ArrowUp","ArrowDown"].includes(e.key))return;
      e.preventDefault();
      moveLayer(layer,layers.indexOf(layer)+(e.key==="ArrowUp"?-1:1));
    };
    handle.onpointerdown=e=>{
      if(e.button!==0||drag||layers.length<2)return;
      handle.focus({preventScroll:true});
      handle.setPointerCapture(e.pointerId);
      drag={layer,id:e.pointerId,y:e.clientY,origin:e.clientY,scroll:ordering.closest(".tc-options"),frame:null};
    };
    handle.onpointermove=e=>{
      if(drag?.id!==e.pointerId)return;
      drag.y=e.clientY;
      if(Math.abs(drag.y-drag.origin)<4&&drag.target===undefined)return;
      layer.settingsRow.classList.add("tc-layer-dragging");
      if(drag.frame===null)followDrag();
    };
    handle.onpointerup=e=>{if(drag?.id===e.pointerId)finishDrag(Number.isInteger(drag.target));};
    handle.onpointercancel=handle.onlostpointercapture=e=>{if(drag?.id===e.pointerId)finishDrag(false);};
    layer.settingsRow.prepend(handle);layer.handle=handle;
  }

  function resetData() {
    clearTimeout(timer);controller?.abort();controller=null;requestKey="";
    timestamps=new Map();values={};error="";interestNote="";status.textContent="";seriesKey=null;sourceBars=[];
    if(dockFields)updateReading(dockFields,"—",null);
    updateDockCursor();
    for(const layer of layers){
      layer.panel?.classList.remove("is-inspected");
      layer.value.textContent="—";
      if(layer.reading)updateReading(layer.reading,"—",null);
      if(layer.canvas)layer.canvas.getContext("2d").clearRect(0,0,layer.canvas.width,layer.canvas.height);
    }
  }
  function configure(definitions, scope) {
    const key=JSON.stringify(definitions);
    if(key===libraryKey&&scope===preferenceScope)return false;
    finishDrag(false);
    preferenceScope=scope;
    resetData();libraryKey=key;library=definitions;warmup=0;
    paneSettings.replaceChildren();
    const heading=document.createElement("legend");heading.textContent="图表指标";
    const hint=document.createElement("small");hint.textContent="拖动排序";heading.append(hint);
    heading.append(allToggle);paneSettings.append(heading);
    paneSettings.append(ordering);
    host.hidden=false;
    layers=[...library,{id:"@volume",name:"成交量",pane:"separate"}].map((def,i)=>{
      const isVolume=def.id==="@volume";
      const {color,style}=chartSeriesStyle(def,isVolume?"#a5d981":colors[i%colors.length]);
      const item=document.createElement("div"), button=document.createElement("button");
      const name=document.createElement("span"), value=document.createElement("b"), settingsRow=document.createElement("div");
      item.className="tc-layer-item";settingsRow.className="tc-layer-setting";
      button.type="button";button.title=(def.expression||def.name)+" · 点击隐藏，可在 K 线设置中恢复";button.setAttribute("aria-pressed","true");
      settingsRow.style.setProperty("--series-color",color);
      button.style.setProperty("--series-color",color);value.textContent="—";
      name.textContent=def.name;button.append(name,value);item.append(button);
      const layer={id:def.id.toLowerCase(),def,color,style,value,shown:true,item,settingsRow,isVolume,button,title:button.title};
      button.setAttribute("data-plot",style);
      if(def.pane==="separate"){
        const panel=document.createElement("div"), canvas=isVolume?volumeCanvas:document.createElement("canvas");
        const caption=document.createElement("div");caption.className="tc-pane-header";
        const reading=readingFields(caption);reading.name.textContent=def.name;
        updateReading(reading,"—",null);
        panel.style.setProperty("--series-color",color);
        panel.className="tc-indicator-pane";panel.setAttribute("data-plot",style);
        canvas.hidden=false;
        canvas.setAttribute("role","img");canvas.setAttribute("aria-label",isVolume?"成交量柱图":def.name+" 因子副图");
        bindNavigation(canvas);
        panel.append(caption,canvas);Object.assign(layer,{panel,canvas,reading});
      }
      layer.toggle=button.onclick=paneToggle(isVolume?"volume":"factor:"+layer.id,def.name,layer.panel,(visible,remember)=>{
        layer.shown=visible;item.hidden=!visible;button.setAttribute("aria-pressed",String(visible));
        if(remember&&!bulkChange)placePanels();
      },settingsRow);
      addSortHandle(layer);
      return layer;
    });
    let saved=transientOrders.get(orderKey());
    try{if(!saved)saved=JSON.parse(window.localStorage.getItem(orderKey()));}catch{}
    if(Array.isArray(saved)){
      const rank=new Map(saved.map((id,i)=>[id,i]));
      layers.sort((a,b)=>(rank.get(a.id)??saved.length)-(rank.get(b.id)??saved.length));
    }
    applyOrder();
    return true;
  }
  function request(bars,first,end,interval,revision,symbol,exchange,profile) {
    if(!library.length||first>=end)return;
    const from=Math.max(0,first-Math.max(180,warmup));
    const extra=profile?QuantExecution.strategyMarkets(profile):QuantDesk.group();
    const marketKey=[interval,exchange,symbol,JSON.stringify(extra)].join("/")+"/";
    const key=[marketKey,revision,from,first,end].join("/");
    if(key===requestKey)return;
    requestKey=key;clearTimeout(timer);controller?.abort();controller=null;
    const input=bars.slice(from,end);
    // Keep readings already calculated from the same candles when the user pans or zooms.
    const revisionKey=marketKey+revision;
    if(seriesKey!==revisionKey){
      // A quote refresh usually changes only the forming candle. Preserve the
      // unchanged prefix while replacing every reading after the first change.
      const i=input.findIndex(b=>b.ts===sourceBars[0]?.ts);
      let n=0;
      if(seriesKey?.startsWith(marketKey)&&i>=0){
        while(n<sourceBars.length&&i+n<input.length&&
              ["ts","open","high","low","close","volume"].every(k=>input[i+n][k]===sourceBars[n][k]))n++;
      }
      const through=sourceBars[n-1]?.ts??-Infinity;
      for(const ts of timestamps.keys())if(ts>through)timestamps.delete(ts);
      seriesKey=revisionKey;
    }
    error="";status.textContent=timestamps.size?"":"正在计算因子输出";
    timer=setTimeout(async()=>{
      const current=new AbortController();controller=current;
      try{
        const reply=await api("/api/indicator-series",{indicator_library:library,interval,symbol,exchange,offset:first-from,...QuantDesk.groupParams(extra),
          bars:input.map(b=>[b.ts,b.open,b.high,b.low,b.close,b.volume])},current);
        if(controller!==current||requestKey!==key)return;
        timestamps=new Map(reply.timestamps.map((ts,i)=>[ts,i]));values=reply.series;sourceBars=input;
        const needed=Math.min(4096,Math.max(0,reply.warmup*4));
        const needsHistory=needed>warmup;warmup=needed;
        interestNote=QuantExecution.interestNote(reply.open_interest_coverage);
        status.textContent=interestNote;redraw();
        if(needsHistory)requestHistory(Math.ceil(warmup/180)+2);
      }catch(err){
        if(controller!==current||requestKey!==key)return;
        error=err.message||"读取因子输出失败";status.textContent=error;
      }finally{if(controller===current)controller=null;}
    },70);
  }
  function at(layer,ts){return values[layer.def.id]?.[timestamps.get(ts)];}
  function inspectAt(ts,pane=null){
    return layers.filter(layer=>layer.shown&&!layer.isVolume&&(!pane||layer.canvas===pane)).flatMap(layer=>{
      const value=at(layer,ts);
      return Number.isFinite(value)?[[layer.def.name,formatter.format(value)]]:[];
    });
  }
  function extendPrices(prices,rows){
    // A custom overlay may be in different units (e.g. volatility). Keep its
    // readout without letting it collapse the candles or move the other lines.
    const low=Math.min(...prices),high=Math.max(...prices);
    // Over a multi-month view the visible range can exceed the lowest
    // price. Do not extend it all the way back to zero in that case.
    const slack=Math.min(Math.max(high-low,Math.abs(high)*.002),Math.max(0,low)*.25);
    for(const layer of layers)if(layer.shown&&!layer.canvas){
      const start=prices.length;
      let present=false;
      for(const b of rows){
        const v=at(layer,b.ts);
        if(!Number.isFinite(v))continue;
        present=true;
        if(v>=low-slack&&v<=high+slack)prices.push(v);
      }
      const offScale=present&&prices.length===start;
      if(layer.offScale!==offScale){
        layer.offScale=offScale;
        layer.button.classList.toggle("is-off-scale",offScale);
        layer.button.title=(offScale?"超出当前价格范围，仅显示读数 · ":"")+layer.title;
      }
    }
  }
  function trace(ctx,layer,rows,x,y,frame){
    if(layer.style==="trail")return chartTrail(ctx,rows,ts=>at(layer,ts),x,y,frame);
    ctx.beginPath();ctx.strokeStyle=layer.color;ctx.lineWidth=layer.inDock?2:1.65;
    let last=null;
    for(const b of rows){
      const v=at(layer,b.ts);
      if(!Number.isFinite(v)){last=null;continue;}
      if(last===null||b.ts-last!==frame)ctx.moveTo(x(b.ts),y(v));else ctx.lineTo(x(b.ts),y(v));
      last=b.ts;
    }
    ctx.stroke();
  }
  function volumeBars(ctx,rows,paneX,axis,height,grid,backdrop){
    const peak=Math.max(...rows.map(bar=>bar.volume)), bottom=height-3;
    if(grid){
      ctx.beginPath();ctx.strokeStyle="#293229";
      ctx.moveTo(axis.left,6);ctx.lineTo(axis.right,6);ctx.stroke();
    }
    if(!backdrop){
      ctx.font="11px Consolas, monospace";ctx.fillStyle="#a0a69f";ctx.textAlign="left";
      ctx.fillText(formatter.format(peak),axis.right+6,11);
    }
    if(!peak)return;
    const body=Math.max(1,axis.step*.66);
    for(const bar of rows){
      if(!bar.volume)continue;
      const h=(bottom-6)*bar.volume/peak;
      ctx.fillStyle=bar.close>=bar.open?"#70975b":"#ac6862";
      ctx.fillRect(paneX(bar.ts)-body/2,bottom-h,body,h);
    }
  }
  // Cursor movement never invalidates the cached plot or the indicator series.
  let priceLeft=0;
  function reading(bar,selectedX){
    if(!layers.length)return;
    const readAt=bar.ts;
    let ready=false;
    for(const layer of layers){
      const v=layer.isVolume?bar.volume:at(layer,readAt);
      const text=Number.isFinite(v)?formatter.format(v):"—";
      if(layer.value.textContent!==text)layer.value.textContent=text;
      ready ||= !layer.isVolume&&Number.isFinite(v);
      if(!layer.shown||!layer.canvas)continue;
      updateReading(layer.reading,text,readAt);
      if(layer.inDock&&dockFields)updateReading(dockFields,text,readAt);
      layer.panel.classList.toggle("is-inspected",selectedX!==null&&!layer.inDock);
      if(selectedX!==null&&!layer.inDock)layer.panel.style.setProperty("--tc-guide-x",(selectedX+layer.offset)+"px");
    }
    if(dockDeck&&selectedX!==null&&!dockReading.hidden)updateDockCursor(priceLeft+selectedX);
    else updateDockCursor();
    if(!error&&timestamps.size)status.textContent=interestNote||(ready?"":"该根 K 线尚无有效因子值");
  }
  function draw(ctx,rows,x,y,frame,plot,ratio,grid){
    if(!layers.length)return;
    priceLeft=pricePanel.getBoundingClientRect().left;
    for(const layer of layers){
      if(!layer.shown)continue;
      if(!layer.canvas){if(!layer.offScale)trace(ctx,layer,rows,x,y,frame);continue;}
      const canvas=layer.canvas,box=canvas.getBoundingClientRect(),sub=canvas.getContext("2d");
      const {width,height}=box;
      if(!width||!height)continue;
      const offset=priceLeft-box.left,left=plot.left+offset,right=plot.right+offset;
      layer.offset=offset;
      const paneX=ts=>x(ts)+offset;
      const w=Math.round(width*ratio),h=Math.round(height*ratio);
      if(canvas.width!==w)canvas.width=w;if(canvas.height!==h)canvas.height=h;
      sub.setTransform(ratio,0,0,ratio,0,0);sub.clearRect(0,0,width,height);
      if(grid&&!layer.inDock){
        sub.beginPath();sub.strokeStyle="#1d241e";
        for(const guide of plot.guides){
          sub.moveTo(guide+offset,0);sub.lineTo(guide+offset,height);
        }
        sub.stroke();
      }
      if(layer.isVolume)volumeBars(sub,rows,paneX,{left,right,step:plot.step},height,grid&&!layer.inDock,layer.inDock);
      else if(layer.style==="signal")chartPulses(sub,rows,ts=>at(layer,ts),paneX,{left,right,step:plot.step},height);
      else{
        const data=rows.map(b=>at(layer,b.ts)).filter(Number.isFinite);
        if(data.length){
          const low=Math.min(...data),high=Math.max(...data),pad=Math.max((high-low)*.08, Math.abs(high)*1e-7,1e-9);
          const vertical=n=>10+(high+pad-n)/(high-low+2*pad)*(height-20);
          if(!layer.inDock){
            sub.font="11px Consolas, monospace";sub.fillStyle="#a0a69f";sub.textAlign="left";
            for(const n of (high===low?[low]:[high,low])){
              const py=vertical(n);sub.fillText(formatter.format(n),right+6,py);
              sub.beginPath();sub.strokeStyle="#293229";sub.moveTo(left,py);sub.lineTo(right,py);sub.stroke();
            }
          }
          trace(sub,layer,rows,paneX,vertical,frame);
        }
      }
    }
  }
  return {configure,request,extendPrices,draw,reading,resetData,inspectAt,
    setLegendVisible(visible){legendVisible=visible;syncLegend();},
    valueAt:(id,ts)=>values[id]?.[timestamps.get(ts)],get warmup(){return warmup;}};
}

// Keep one editor chart, with its own timeframe, inspection cursor and cancellable requests.
let editorChart, editorHost, validation, editorEpoch=0;
window.resetIndicatorChartPreview=()=>{
  editorEpoch++;validation?.abort();validation=null;
  editorChart?.update({active:false});
  if(editorHost)editorHost.hidden=true;
};
window.previewIndicatorChart=async({host,symbol,indicator_library,interval,profile})=>{
  validation?.abort();
  const epoch=++editorEpoch, pending=new AbortController();validation=pending;
  try{
    // Validate even when Gate is unavailable and there are no candles yet.
    await api("/api/indicator-series",{indicator_library,interval:"5m",bars:[],offset:0},pending);
  }catch(err){
    if(epoch===editorEpoch){
      validation=null;editorChart?.update({active:false});
      if(editorHost?.firstElementChild)editorHost.firstElementChild.hidden=true;
      throw err;
    }
    return;
  }
  if(epoch!==editorEpoch)return;
  validation=null;host.hidden=false;
  if(!editorChart){
    editorHost=host;
    const market=document.createElement("section"),root=document.createElement("div"),head=document.createElement("header");
    const quote=document.createElement("div"),tools=document.createElement("div"),volume=document.createElement("canvas");
    market.className="terminal-market tc-preview-market";root.className="tc-preview-chart";head.className="tc-preview-toolbar";
    quote.className="tc-preview-quote";tools.className="tc-preview-tools";
    head.append(quote,tools);root.append(head);market.append(root);
    host.replaceChildren(market);editorChart=createGateCandleChart({root,head,quote,tools,volume});
  }
  editorHost.firstElementChild.hidden=false;
  const exchange=QuantDesk.venue();
  editorChart.update({active:true,symbol,exchange,symbols:[symbol],indicator_library,interval,workspaceId:state.user?.id,
    readDirections:chartDirectionReader(exchange,symbol),profile,profileId:profile?.id});
};
