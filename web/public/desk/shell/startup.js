"use strict";

async function boot() {
  initStrategyExchange();
  initSidebar();initStrategyFieldHints();setStrategyStep(1);formControls();
  const entry=resolveWorkspaceEntry();
  try{setSession(await api("/api/session"));}catch(e){notice("工作台会话初始化失败 · "+e.message);return;}
  if(!state.user){
    document.body.classList.add("auth-required");
    $("workspace-user-close").hidden=true;
    $("workspace-user-dialog").addEventListener("cancel",e=>e.preventDefault());
    state.returnToResearch=entry==="research-login";
    openWorkspaceUser();
    if(entry==="register"||state.access.can_claim_legacy)chooseAuthTab("register");
    return;
  }
  const archive=QuantDesk.archive();
  if(archive){
    state.symbol=archive.instrument.symbol;
    $("market-symbol").value=state.symbol;
  }
  initRuntime();view();
  openWorkspaceEntry(entry);
  const results=await Promise.allSettled([fetchProfiles(),refreshOverview(),loadSymbols()]);
  const failure=results.find(r=>r.status==="rejected");
  if(failure)notice("控制台初始化未完成 · "+failure.reason.message);
  if(!state.profiles){$("profile-list").replaceChildren(el("p","策略库未就绪。请点击右上角刷新重试。","empty"));txt("active-name","策略暂不可用");}
  refreshRuns();
}
// Keep just the selected view across this tab's restart, never a draft or a launch.
function takeDeskView(){
  try{
    const raw=sessionStorage.getItem("gatequant.desk.view");
    if(!raw)return;
    sessionStorage.removeItem("gatequant.desk.view");
    const view=JSON.parse(raw);
    if(location.hash==="#strategies"&&state.user?.id===view.user&&Date.now()<view.expires&&
       Number.isInteger(view.step)&&view.step>=0&&view.step<=5)return view;
  }catch{}
}
function pollVisible(){
  if(!state.user)return;
  if(document.visibilityState!=="visible"||leavingWorkspace)return;
  if(!state.csrf){api("/api/session").then(()=>QuantSession.refresh()).catch(()=>{});return;}
  if(Date.now()>=nextCatalogRefresh)loadSymbols().catch(()=>{});
  refreshOverview();refreshRuns();
  if(isRunView()||location.hash==="#strategies")refreshLibrary();
}
setInterval(pollVisible,15000);
document.addEventListener("visibilitychange",pollVisible);
