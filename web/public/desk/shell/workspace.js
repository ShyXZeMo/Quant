"use strict";

const checkedTime=t=>timeFmt(t,{year:"numeric",month:"2-digit",day:"2-digit",hour:"2-digit",minute:"2-digit",second:"2-digit"});
function renderWorkspaceUser(){
  const user=state.user,registration=state.authTab==="register";
  $("workspace-user-open").hidden=!state.userAuth;
  txt("workspace-user-label",user?user.username:"登录工作台");
  $("workspace-user-open").title=user?"管理工作台账号「"+user.username+"」":"登录或注册工作台账号";
  $("workspace-user-form").hidden=!!user;
  for(const [id,active] of [["user-signin-tab",!registration],["user-register-tab",registration]]){
    $(id).classList.toggle("selected",active);$(id).setAttribute("aria-pressed",String(active));
  }
  $("workspace-password").autocomplete=registration?"new-password":"current-password";
  $("workspace-password").minLength=registration?8:1;
  $("user-password-note").hidden=!registration;
  $("user-invite-row").hidden=!registration;
  $("user-invite-optional").hidden=!!state.access.invite_required;
  $("workspace-invitation").disabled=!registration;
  $("workspace-invitation").required=registration&&!!state.access.invite_required;
  $("user-claim-row").hidden=!registration||!state.access.can_claim_legacy;
  $("workspace-user-submit").disabled=!!state.userBusy||!state.csrf;
  $("workspace-user-logout").disabled=!!state.userBusy;
  txt("workspace-user-submit",registration?"注册并登录":"登录工作台");
}
function chooseAuthTab(tab){
  state.authTab=tab;
  $("workspace-password").value="";
  $("user-claim-legacy").checked=false;
  $("workspace-invitation").value="";
  txt("workspace-user-feedback","");renderWorkspaceUser();
}
function openWorkspaceUser(){
  if(!state.userAuth)return;
  if(state.user){QuantUserMenu.show(true);return;}
  if($("nav-drawer").open)$("nav-drawer").close();
  chooseAuthTab("login");
  if(!$("workspace-user-dialog").open)$("workspace-user-dialog").showModal();
  if(!state.user)$("workspace-username").focus();
}
QuantUserMenu.connect(openWorkspaceUser,()=>changeWorkspace("logout",{}));
$("workspace-user-close").onclick=()=>$("workspace-user-dialog").close();
$("workspace-user-dialog").addEventListener("close",()=>{state.returnToResearch=false;$("workspace-password").value="";$("workspace-username").value="";$("workspace-invitation").value="";});
$("user-signin-tab").onclick=()=>chooseAuthTab("login");
$("user-register-tab").onclick=()=>chooseAuthTab("register");
async function changeWorkspace(action,body){
  if(state.userBusy||state.profileBusy||!state.csrf)return;
  if(state.user&&!document.dispatchEvent(new Event("qx:unsaved",{cancelable:true}))&&
    !window.confirm("退出登录会放弃未保存的修改，确定退出吗？"))return;
  state.userBusy=true;renderWorkspaceUser();txt("workspace-user-feedback","正在处理…");
  try{
    await api("/api/user/"+action,body);
    if(state.returnToResearch&&["login","register"].includes(action))history.replaceState(null,"","#backtest");
    QuantSession.refresh();
  }catch(error){
    if(state.user)notice(error.message);else txt("workspace-user-feedback",error.message);
  }finally{state.userBusy=false;renderWorkspaceUser();}
}
$("workspace-user-form").onsubmit=e=>{
  e.preventDefault();
  if(state.user)return;
  const body={username:$("workspace-username").value.trim(),password:$("workspace-password").value};
  if(state.authTab==="register"&&$("workspace-invitation").value.trim())body.invite_code=$("workspace-invitation").value.trim();
  if(state.authTab==="register"&&state.access.can_claim_legacy&&$("user-claim-legacy").checked)body.claim_legacy=true;
  $("workspace-password").value="";
  changeWorkspace(state.authTab,body);
};
function setSession(result){
  if(!result.csrf)throw new Error("登录已过期，请重新登录。");
  state.exchange=QuantDesk.venue();state.csrf=result.csrf;state.user=result.user;state.userAuth=true;
  state.access=result.access||{};state.readOnly=!!state.access.read_only;
  $("access-notice").hidden=!state.user||!state.readOnly;
  txt("access-notice",state.readOnly&&state.user?"正在只读查看「"+state.user.owner+"」的工作区。可在账号设置中切换。":"");
  state.kellySizingPreview=true;state.researchReportLookup=true;state.kdjObserverSupported=true;
  renderWorkspaceUser();formControls();renderAccount();
}
function renderAccount(){
  renderDraftOpeningBudget();
  renderTradingOverview();
  renderLibraryAccount();
}
function openAccount(){QuantAccounts.open();}
$("account-open").onclick=$("gate-manage").onclick=openAccount;
$("refresh-strategy-gate").onclick=()=>scheduleRuleFeed(0);
setInterval(()=>{
  if(!state.draft||document.hidden||location.hash!=="#strategies")return;
  if(ruleScope!==ruleFeedKey()||!ruleRequest&&!ruleTimer)scheduleRuleFeed(0);
  else renderRuleFacts();
},30000);
