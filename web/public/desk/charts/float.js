

"use strict";

// Positions are local to each chart. Retain a moved card across repaints,
// including a change of size, without storing any market or account data.
function chartFloat(panel,label,{start=()=>{},leave=()=>{},escape=()=>{}}={}){
  const grip=document.createElement("button");
  grip.type="button";grip.className="chart-float-grip";
  grip.setAttribute("aria-label","拖动"+label);
  grip.title="拖动移位，方向键微调，双击或 Home 恢复";
  panel.prepend(grip);
  let frame=null,drag=null,placed=null,x=0,y=0;
  const clamp=(n,a,b)=>Math.max(a,Math.min(n,b));
  function paint(){
    if(!frame||panel.hidden)return;
    const {left,top,dx,dy,autoX,autoY,transform}=frame;
    // Anchor the top-left corner. A candle with signal rows can double the
    // panel width without any change to the chart or pointer position.
    x=clamp(placed?.x??autoX,left,left+dx);
    y=clamp(placed?.y??autoY,top,top+dy);
    if(transform)panel.style.transform="translate3d("+Math.round(x)+"px,"+Math.round(y)+"px,0)";
    else{panel.style.left=Math.round(x)+"px";panel.style.top=Math.round(y)+"px";}
    if(placed)panel.dataset.moved="true";else delete panel.dataset.moved;
  }
  function place(autoX,autoY,left,top,right,bottom,transform=false){
    frame={autoX,autoY,left,top,dx:Math.max(0,right-left),dy:Math.max(0,bottom-top),transform};
    paint();
  }
  function move(px,py){
    const {left,top,dx,dy}=frame;
    placed={x:clamp(px,left,left+dx),y:clamp(py,top,top+dy)};
    paint();
  }
  function reset(){placed=null;paint();}
  function end(undo=false){
    if(!drag)return;
    const {id,prior}=drag;
    drag=null;delete grip.dataset.dragging;
    if(grip.hasPointerCapture(id))grip.releasePointerCapture(id);
    if(undo){placed=prior;paint();}
  }
  grip.onpointerdown=e=>{
    if(drag||!frame||e.button!==0||!e.isPrimary)return;
    e.preventDefault();e.stopPropagation();start();
    drag={id:e.pointerId,x,y,atX:e.clientX,atY:e.clientY,prior:placed};
    grip.setPointerCapture(e.pointerId);
    grip.dataset.dragging="true";
  };
  grip.onpointermove=e=>{
    if(drag?.id!==e.pointerId)return;
    e.stopPropagation();
    move(drag.x+e.clientX-drag.atX,drag.y+e.clientY-drag.atY);
  };
  grip.onpointerup=e=>{
    if(drag?.id!==e.pointerId)return;
    if(e.clientX!==drag.atX||e.clientY!==drag.atY)grip.onpointermove(e);
    e.stopPropagation();end();
  };
  grip.onlostpointercapture=grip.onpointercancel=e=>{if(drag?.id===e.pointerId)end(true);};
  grip.onpointerleave=e=>{if(!drag&&e.pointerType!=="touch")leave(e);};
  grip.onclick=e=>{e.stopPropagation();if(e.detail===0)reset();};
  grip.ondblclick=e=>{e.stopPropagation();e.preventDefault();reset();};
  grip.onkeydown=e=>{
    if(e.key==="Escape"){
      if(drag)end(true);else escape();
      return;
    }
    if(!frame||drag)return;
    const delta={ArrowDown:[0,1],ArrowUp:[0,-1],ArrowLeft:[-1,0],ArrowRight:[1,0]};
    if(e.key!=="Home"&&!Object.hasOwn(delta,e.key))return;
    e.stopPropagation();e.preventDefault();start();
    if(e.key==="Home"){reset();return;}
    const [a,b]=delta[e.key],step=e.shiftKey?20:4;
    move(x+step*a,y+step*b);
  };
  return {grip,place,reset,cancel:()=>end(true),get dragging(){return !!drag;},
    contains:node=>node instanceof Node&&panel.contains(node)};
}
