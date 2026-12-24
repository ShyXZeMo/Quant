"use strict";

// One read per account revision, shared by login, account management and launch.
// The 15-second UI poll only reads the local database.
const QuantVerification=(()=>{
  const pending=new Map(), errors=new Map();
  let initialized=false;
  const key=a=>[QuantDesk.workspace(),a.id,a.revision].join("/");
  const checking=a=>pending.has(key(a));
  const error=a=>errors.get(key(a));
  const fresh=a=>{
    const age=Date.now()/1000-a?.snapshot?.checked_at;
    return age>=-1&&age<180;
  };
  const available=a=>!!a&&a.environment!=="paper"&&!state.readOnly&&!leavingWorkspace
    &&!QuantRun.view().disabled&&window.isSecureContext;

  function verify(a){
    if(!available(a))return Promise.reject(Error("请在本机或 HTTPS 的个人工作区核验。"));
    const k=key(a);
    if(pending.has(k))return pending.get(k);
    errors.delete(k);
    const read=QuantDesk.read("accounts/verify",{id:a.id,revision:a.revision}).then(next=>{
      if(next.id!==a.id||next.revision!==a.revision||next.exchange!==a.exchange||
         next.environment!==a.environment||!fresh(next))throw Error("账户或版本已变化，请刷新。");
      a.snapshot=next.snapshot;
      return next;
    }).catch(e=>{
      a.snapshot=null;
      errors.set(k,e.message);
      throw e;
    }).finally(()=>{
      pending.delete(k);
      if(!leavingWorkspace&&k===key(a)){
        QuantRun.updateSnapshot(a);
        QuantAccounts.updateSnapshot(a);
        QuantLaunch.updateSnapshot(a);
      }
    });
    pending.set(k,read);
    QuantRun.overview();
    return read;
  }
  async function refresh(rows){
    const queue=rows.filter(available);
    const worker=async()=>{
      while(queue.length&&!leavingWorkspace){
        const a=queue.shift();
        // Each account shows its own error. Other accounts must still refresh.
        try{await verify(a);}catch{}
      }
    };
    await Promise.all(Array.from({length:Math.min(queue.length,3)},worker));
    if(!leavingWorkspace)await QuantRun.refresh();
  }
  function onEntry(rows){
    if(initialized||state.readOnly||document.hidden||leavingWorkspace)return;
    initialized=true;
    const login=sessionStorage.getItem("qx.verifyOnLogin")===QuantDesk.workspace();
    sessionStorage.removeItem("qx.verifyOnLogin");
    const api=rows.filter(a=>available(a)&&(login||!fresh(a)));
    if(api.length)void refresh(api);
  }
  return {verify,refresh,onEntry,checking,error,fresh,available};
})();
