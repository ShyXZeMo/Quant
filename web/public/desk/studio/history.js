"use strict";

// Per-strategy history never writes a catalog revision. A copy starts as a new
// draft, and an export serializes the saved version, not the form behind it.
(()=>{
  const dialog=$("profile-history-dialog"),list=$("profile-versions");
  const note=message=>txt("profile-versions-note",message);
  let generation=0;
  dialog.querySelector("[data-close]").onclick=()=>dialog.close();
  dialog.addEventListener("close",()=>{generation++;list.replaceChildren();});
  $("profile-history").onclick=async()=>{
    const id=state.draft?.id;
    if(!id||state.isNew)return;
    const request=++generation,workspace=QuantDesk.workspace();
    const active=()=>request===generation&&dialog.open&&!leavingWorkspace&&
      workspace===QuantDesk.workspace()&&state.draft?.id===id;
    txt("history-profile-name",getStored(id)?.name||id);
    list.replaceChildren();
    note("正在读取版本…");
    dialog.showModal();
    const lock=busy=>{
      list.setAttribute("aria-busy",String(busy));
      for(const button of list.querySelectorAll("button"))button.disabled=busy;
    };
    async function useVersion(revision,copy){
      if(!active()||copy&&(state.readOnly||state.profileBusy||!confirmSwitch()))return;
      lock(true);note("正在读取 v"+revision+"…");
      try{
        const catalog=await QuantDesk.read("profiles?revision="+revision);
        if(!active())return;
        const profile=libraryProfiles(catalog).find(p=>p.id===id);
        if(!profile)throw Error("这个版本中找不到所选策略。");
        if(copy){
          if(state.readOnly||state.profileBusy)throw Error("当前无法复制，请重新打开版本历史。");
          const editable=await editableProfile(profile);
          if(!active()||state.readOnly||state.profileBusy)return;
          dialog.close();
          copyStrategyDraft(editable);
        }else{
          downloadStrategy(id+"-v"+revision,strategyFile(profile));
          note("");
        }
      }catch(error){if(active())note(error.message);}
      finally{if(active())lock(false);}
    }
    try{
      const rows=await QuantDesk.read("profiles/versions?strategy_id="+encodeURIComponent(id));
      if(!active())return;
      lock(false);
      note(rows.length?"":"暂无保存的版本");
      for(const [index,row] of rows.entries()){
        const item=el("li"),meta=el("div"),actions=el("div",undefined,"version-actions");
        const tag=el("strong","v"+row.revision);
        if(!index)tag.classList.add("latest");
        const date=row.created?timeFmt(row.created,{year:"numeric",month:"2-digit",day:"2-digit",hour:"2-digit",minute:"2-digit"}):"内置版本";
        meta.append(el("b",row.name),el("small",date+(row.boundary?" · 最近 100 次记录的起点":"")+(!index?" · 最新保存":"")));
        if(row.strategy_fingerprint){
          const digest=el("small","#"+row.strategy_fingerprint.slice(0,10));
          digest.title=row.strategy_fingerprint;meta.append(digest);
          const link=el("a","查看回测","text-link");
          link.href="/research/?"+new URLSearchParams({history_profile:id,history_version:row.strategy_fingerprint})+"#records";
          link.target="_blank";link.rel="noopener";
          link.setAttribute("aria-label","查看回测 v"+row.revision);
          actions.append(link);
        }
        for(const copy of [false,true]){
          if(copy&&state.readOnly)continue;
          const label=copy?"复制为新策略":"导出";
          const button=el("button",label,copy?"button secondary":"text-link");
          button.type="button";
          button.setAttribute("aria-label",label+" v"+row.revision);
          button.onclick=()=>useVersion(row.revision,copy);
          actions.append(button);
        }
        item.append(tag,meta,actions);
        list.append(item);
      }
    }catch(error){if(active())note(error.message);}
  };
})();
