"use strict";

// Both the terminal and the research page use the same anchored menu.
// The existing sign-in form is only used for unauthenticated visitors.
const QuantUserMenu=(()=>{
  const trigger=document.getElementById("workspace-user-open");
  const menu=document.getElementById("workspace-user-menu");
  const drawer=document.getElementById("nav-drawer");
  const settings=document.getElementById("workspace-user-gate");
  const logout=document.getElementById("workspace-user-logout");
  let signedIn=false;
  const open=()=>!menu.hidden;
  function close(restore=false){
    if(!open())return;
    menu.hidden=true;
    trigger.setAttribute("aria-expanded","false");
    if(restore)trigger.focus({preventScroll:true});
  }
  function show(focus=false){
    if(!signedIn)return;
    menu.hidden=false;
    trigger.setAttribute("aria-expanded","true");
    if(focus)settings.focus({preventScroll:true});
  }
  function connect(login,end){
    trigger.onclick=()=>{
      if(!signedIn)return login();
      if(open())close();else show();
    };
    logout.onclick=()=>{close();end();};
  }
  settings.onclick=()=>{
    close();
    if(drawer.open)drawer.close();
    if(location.pathname==="/"||location.pathname==="/index.html")location.hash="settings";
    else location.assign("/#settings");
  };
  document.addEventListener("qx:session",event=>{
    signedIn=!!event.detail?.workspace;
    if(!signedIn)close();
  });
  trigger.onkeydown=e=>{
    if(signedIn&&e.key==="ArrowDown"){e.preventDefault();show(true);}
  };
  document.addEventListener("keydown",e=>{
    if(!open())return;
    if(e.key==="Escape"){e.preventDefault();close(true);}
    else if(menu.contains(e.target)&&["ArrowUp","ArrowDown"].includes(e.key)){
      e.preventDefault();
      (document.activeElement===settings?logout:settings).focus();
    }
  });
  const outside=event=>{
    if(open()&&!menu.contains(event.target)&&!trigger.contains(event.target))close();
  };
  document.addEventListener("pointerdown",outside);
  document.addEventListener("focusin",outside);
  drawer.addEventListener("close",()=>close());
  window.addEventListener("hashchange",()=>close());
  window.addEventListener("qx:leaving-session",()=>close());
  return {connect,show,close};
})();
