"use strict";

// The three-dot grip stays on the shared edge, including after folding.
window.ResearchLayout=(()=>{
  const key="gatequant.research.layout.v1";
  const chartMin=490,testerMin=320,snap=48,defaults={ratio:null,desktop:"",mobile:""};
  const clamp=(v,min,max)=>Math.max(min,Math.min(max,v));
  let instance;

  function preferences(){
    const prefs={...defaults};
    try{
      const saved=JSON.parse(window.localStorage.getItem(key));
      if(Number.isFinite(saved?.ratio)&&saved.ratio>0&&saved.ratio<1)prefs.ratio=saved.ratio;
      for(const mode of ["desktop","mobile"]){
        if(["chart","tester"].includes(saved?.[mode]))prefs[mode]=saved[mode];
      }
    }catch{} // A blocked or corrupt preference store must not break replay.
    return prefs;
  }

  function create(root,chart,tester){
    const prefs=preferences(),narrow=window.matchMedia("(max-width:900px)");
    const mode=()=>narrow.matches?"mobile":"desktop";
    const save=()=>{try{window.localStorage.setItem(key,JSON.stringify(prefs));}catch{}};
    const rail=document.createElement("div"),grip=document.createElement("div");
    rail.id="research-divider";rail.hidden=true;
    grip.className="divider-grip";grip.tabIndex=0;
    grip.setAttribute("role","separator");
    grip.setAttribute("aria-orientation","vertical");
    grip.setAttribute("aria-label","调整图表与回测宽度");
    grip.setAttribute("aria-controls",chart.id+" "+tester.id);
    grip.setAttribute("aria-description","左右拖动调宽，拖到边缘收起，反向拖回展开。双击或空格还原，方向键微调，回车收起图表，Shift 加回车收起回测。");
    rail.append(grip);
    function button(id,d,fn){
      const control=document.createElement("button"),label=document.createElement("span");
      const svg=name=>document.createElementNS("http://www.w3.org/2000/svg",name);
      const icon=svg("svg"),path=svg("path");
      icon.setAttribute("viewBox","0 0 20 20");icon.setAttribute("aria-hidden","true");
      path.setAttribute("d",d);icon.append(path);
      control.type="button";control.id=id;control.onclick=fn;
      control.append(icon,label);rail.append(control);
      return {control,label};
    }
    const left=button("fold-chart","M13 4 7 10l6 6",()=>toggle("chart"));
    const resetButton=button("reset-layout","M3 9a7 7 0 1 1 1.7 5M3 3v6h6",reset);
    const right=button("fold-tester","M7 4l6 6-6 6",()=>toggle("tester"));
    resetButton.label.textContent="还原";
    resetButton.control.title="还原默认布局";
    resetButton.control.setAttribute("aria-label","还原默认布局");
    root.insertBefore(rail,tester);

    let drag=null;
    const enabled=()=>root.classList.contains("with-tester")&&!root.hidden&&!chart.hidden&&!tester.hidden&&
      !chart.classList.contains("ir-expanded");
    function dimensions(){
      const width=root.clientWidth;
      const min=Math.min(testerMin,width*.4),max=Math.max(min,width-chartMin);
      const preferred=prefs.ratio==null?Math.min(420,width*.25):width*prefs.ratio;
      return {width,min,max,right:clamp(Math.round(preferred),min,max)};
    }
    function size(){
      if(grip.hidden||!root.clientWidth)return;
      const {width,min,max,right}=dimensions();
      const closed=drag?.fold??prefs.desktop;
      const split=drag?.next??right;
      const percent=w=>Math.round(100*(width-w)/width);
      const value=closed==="chart"?0:closed==="tester"?100:percent(split);
      root.style.setProperty("--tester-width",clamp(split,min,max)+"px");
      if(drag)root.style.setProperty("--drag-width",split+"px");
      grip.setAttribute("aria-valuemin",String(closed||drag?0:percent(max)));
      grip.setAttribute("aria-valuemax",String(closed||drag?100:percent(min)));
      grip.setAttribute("aria-valuenow",String(value));
      grip.setAttribute("aria-valuetext",closed?(closed==="chart"?"图表":"回测")+"已收起，反向拖动或回车展开":
        "图表 "+value+"%，回测 "+(100-value)+"%");
    }
    function foldLabel(item,side,panel,name,closed){
      const collapsed=closed===side;
      item.control.hidden=!narrow.matches||!!closed&&!collapsed;
      item.label.textContent=(collapsed?"展开":"收起")+name;
      item.control.title=item.label.textContent;
      item.control.setAttribute("aria-label",item.label.textContent);
      item.control.setAttribute("aria-controls",panel.id);
      item.control.setAttribute("aria-expanded",String(!collapsed));
    }
    function refresh(){
      const active=enabled();
      if(drag&&(!active||narrow.matches||Math.abs(drag.width-root.clientWidth)>24))finish(false);
      const closed=drag?.fold??prefs[mode()];
      rail.hidden=!active;
      if(!active){
        delete root.dataset.fold;
        return;
      }
      root.dataset.fold=closed||"none";
      grip.hidden=narrow.matches;
      resetButton.control.hidden=!narrow.matches;
      root.style.setProperty("--study-height",root.clientHeight+"px");
      foldLabel(left,"chart",chart,"图表",closed);
      foldLabel(right,"tester",tester,"回测",closed);
      size();
    }
    function toggle(side){
      prefs[mode()]=prefs[mode()]===side?"":side;
      if(prefs[mode()]==="chart")window.GateIntraday?.pause();
      refresh();save();
      if(narrow.matches)root.scrollTop=0;
    }
    function reset(){
      finish(false);
      Object.assign(prefs,defaults);refresh();save();
      root.scrollTop=0;
    }
    function reveal(side){
      if(prefs[mode()]!==side)return;
      finish(false);
      prefs[mode()]="";refresh();save();
    }
    function resize(right,bounds){
      prefs.ratio=clamp(right,bounds.min,bounds.max)/bounds.width;
      size();
    }
    function preview(e){
      if(drag?.pointerId!==e.pointerId)return;
      const dx=e.clientX-drag.start;
      if(!drag.moved&&Math.abs(dx)<3)return;
      drag.moved=true;
      // Use the actual workspace edge, independent of the page's left
      // offset and of which pixel within the grip was pressed.
      const x=e.clientX-drag.left;
      drag.fold=x<=snap?"chart":x>=drag.width-snap?"tester":"";
      drag.next=clamp(Math.round(drag.initial-dx),0,drag.width);
      root.dataset.fold=drag.fold||"none";
      root.dataset.dragging="true";
      size();
    }
    function finish(commit){
      if(!drag)return;
      const {pointerId,moved,fold,next,width,min,max}=drag;
      drag=null;
      delete root.dataset.dragging;
      root.style.removeProperty("--drag-width");
      if(grip.hasPointerCapture(pointerId))grip.releasePointerCapture(pointerId);
      // Pointer users should be able to resume playback with Space immediately.
      grip.blur();
      if(commit&&moved){
        if(!fold)prefs.ratio=clamp(next,min,max)/width;
        if(fold==="chart"&&prefs.desktop!==fold)window.GateIntraday?.pause();
        prefs.desktop=fold;
        save();
      }
      refresh();
    }
    grip.onpointerdown=e=>{
      if(drag||grip.hidden||!enabled()||e.button!==0||!e.isPrimary)return;
      e.preventDefault();grip.focus({preventScroll:true});
      const bounds=dimensions(),fold=prefs.desktop;
      const initial=fold==="tester"?0:fold==="chart"?bounds.width:bounds.right;
      drag={...bounds,initial,fold,left:root.getBoundingClientRect().left,
        pointerId:e.pointerId,start:e.clientX};
      grip.setPointerCapture(e.pointerId);
    };
    grip.onpointermove=preview;
    grip.onpointerup=e=>{if(drag?.pointerId===e.pointerId){preview(e);finish(true);}};
    grip.onpointercancel=grip.onlostpointercapture=e=>{if(drag?.pointerId===e.pointerId)finish(false);};
    grip.ondblclick=reset;
    rail.onkeydown=e=>{
      // Keep replay's document-level arrow and space shortcuts out of the rail.
      e.stopPropagation();
      if(e.target!==grip||e.ctrlKey||e.metaKey||e.altKey)return;
      const bounds=dimensions(),step=bounds.width*(e.shiftKey ? .1 : .02);
      const keys={ArrowLeft:bounds.right+step,ArrowRight:bounds.right-step,Home:bounds.max,End:bounds.min};
      if(e.key==="Escape")finish(false);
      else if(drag)return;
      else if(e.key==="Enter")toggle(prefs.desktop||(e.shiftKey?"tester":"chart"));
      else if(e.key===" ")reset();
      else if(Object.hasOwn(keys,e.key)){
        if(prefs.desktop)reveal(prefs.desktop);
        else{resize(keys[e.key],bounds);save();}
      }
      else return;
      e.preventDefault();
    };
    const mutations=new MutationObserver(refresh);
    for(const panel of [root,chart,tester])mutations.observe(panel,{attributes:true,attributeFilter:["hidden","class"]});
    if(window.ResizeObserver)new ResizeObserver(refresh).observe(root);
    else window.addEventListener("resize",refresh);
    narrow.addEventListener("change",refresh);
    refresh();
    return {reveal,reset};
  }
  return {
    init(){
      if(instance)return;
      const root=document.getElementById("workstation"),chart=document.getElementById("view-replay"),
        tester=document.getElementById("view-backtest");
      if(root&&chart&&tester)instance=create(root,chart,tester);
    },
    reveal(side){instance?.reveal(side);},
    reset(){instance?.reset();}
  };
})();
