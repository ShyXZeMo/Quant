"use strict";
// Both original workspaces now run on the same origin. The service authenticates
// the HttpOnly cookie. The public workspace id only detects a stale browser tab.
const QuantDesk = (() => {
  let current = "",archive=null,tape="";
  const venues={gate:"Gate",bitget:"Bitget",okx:"OKX",binance:"币安"};
  const preferred=()=>{
    const saved=localStorage.getItem("qx.venue."+current);
    return Object.hasOwn(venues,saved)?saved:"gate";
  };
  const venue=()=>archive?.instrument.exchange||preferred();
  const group=()=>{
    if(network()!=="mainnet")return {};
    const stored=localStorage.getItem("qx.sources."+current);
    if(stored)try{
      const row=JSON.parse(stored);
      if(row&&typeof row==="object"&&!Array.isArray(row))return row;
    }catch{}
    const old=(localStorage.getItem("qx.aggregate."+current)||"").split(",").filter(v=>Object.hasOwn(venues,v)&&v!==preferred());
    return old.length?{aggregate_exchanges:old}:{};
  };
  const groupParams=(selected=group())=>selected;
  const platform=key=>venues[key||venue()]||key||venue();
  function refreshTape(){
    // Reopen only the selected saved strategy after a market change.
    // The workspace consumes this link without changing the active strategy.
    if(location.hash==="#strategies"){
      const id=document.querySelector("#profile-list .selected[data-profile-id]")?.dataset.profileId;
      if(id)history.replaceState(null,"",location.pathname+location.search+"#strategies/"+encodeURIComponent(id));
    }
    QuantSession.refresh();
  }
  window.addEventListener("storage",event=>{
    if(current&&["qx.tape."+current,"qx.venue."+current,"qx.sources."+current].includes(event.key))refreshTape();
  });
  const json = (body,status=200)=>new Response(JSON.stringify(body),{status,headers:{"Content-Type":"application/json"}});
  const context=()=>document.body.classList.contains("research-page")?"research":"terminal";
  const selected=()=>tape||localStorage.getItem("qx.tape."+current)||"public";
  const network=()=>selected()==="public"?"mainnet":selected()==="sample"?"sample":"archive";
  const label=()=>({mainnet:"公开行情",sample:"示例行情",archive:"本地归档"})[network()];
  const onTape=(id,platform=preferred(),extra=group())=>{
    const combined=JSON.stringify(extra);
    if(id===selected()&&platform===preferred()&&(id!=="public"||combined===JSON.stringify(group())))return;
    if(id==="public")localStorage.setItem("qx.sources."+current,combined);
    if(["public","sample"].includes(id)&&Object.hasOwn(venues,platform))
      localStorage.setItem("qx.venue."+current,platform);
    localStorage.setItem("qx.tape."+current,id);
    refreshTape();
  };
  async function session(signal){
    const options={credentials:"same-origin",cache:"no-store",signal};
    const response=await fetch("/api/me",options);
    if(response.status!==401&&!response.ok)return response;
    const me=response.ok?await response.json():null;
    const writable=me?.role==="editor";
    const registration=me?{}:await fetch("/api/auth/options",options).then(r=>r.ok?r.json():{invite_required:true});
    if(current&&current!==me?.workspace){QuantSession.refresh();return json({error:"工作区已更换"},401);}
    current=me?.workspace||"";
    if(current&&network()==="archive"&&!archive){
      tape=selected();
      const index=await fetch("/api/market",{...options,headers:{"X-Quant-Workspace":current}});
      if(index.ok){
        const rows=await index.json();
        archive=[...rows.private,...rows.shared].find(r=>r.id===tape)||null;
      }
    }
    if(current)document.dispatchEvent(new CustomEvent("qx:session",{detail:me}));
    return json({
      authenticated:!!me,user_auth_enabled:true,can_write:writable,
      user:me?{id:current,username:me.username,owner:me.owner,is_owner:false}:null,
      csrf:current||"guest",access:{read_only:!writable,can_claim_legacy:!!registration.import_local,invite_required:!!registration.invite_required,lan_password_login:true},
      exchange:venue(),accounts:[],account_source:"none",gate_modes:[],
      kelly_sizing_preview:true,research_report_lookup:true,score_preview_observer_kdj:true
    });
  }
  async function request(url,options={}){
    const route=new URL(url,location.origin);
    if(route.origin!==location.origin||!route.pathname.startsWith("/api/"))throw new Error("请求地址无效");
    const key=route.pathname.slice(5);
    if(key==="session"||key==="account/refresh")return session(options.signal);
    const headers=new Headers(options.headers);
    headers.delete("X-CSRF-Token");
    headers.set("X-QuantXZeMo","1");
    if(current)headers.set("X-Quant-Workspace",current);
    const opts={...options,headers,cache:"no-store",credentials:"same-origin"};
    if(/^user\/(login|logout|register)$/.test(key)){
      const action=key.slice(5);
      const body=JSON.parse(options.body||"{}");
      if(body.claim_legacy){body.import_local=true;delete body.claim_legacy;}
      opts.body=JSON.stringify(body);
      const res=await fetch("/api/auth/"+action,opts);
      if(res.ok){
        if(action==="login"){
          const user=await res.clone().json();
          if(user.workspace)sessionStorage.setItem("qx.verifyOnLogin",user.workspace);
        }else sessionStorage.removeItem("qx.verifyOnLogin");
        QuantSession.announce();
      }
      return res.status===204?json({}):res;
    }
    if(!current) {
      const result=await session(options.signal);
      if(!current||!result.ok)return json({error:"请先登录工作台"},401);
      headers.set("X-Quant-Workspace",current);
    }
    headers.set("X-Quant-Page",context());
    // A report chart may request its own immutable archive without changing
    // this tab's source for new research or the live view.
    headers.set("X-Quant-Tape",options.archive||selected());
    delete opts.archive;
    // Ledger summaries are on the shared workspace API. Only expose its
    // read operation here, never the laboratory replay endpoint.
    const prefix=key==="execution"&&(!opts.method||opts.method==="GET")?"/api/":"/api/desk/";
    const response=await fetch(prefix+key+route.search,opts);
    if(response.status===401)QuantSession.refresh();
    return response;
  }
  async function read(url,body){
    const response=await request("/api/"+url,body===undefined?{}:{method:"POST",headers:{"Content-Type":"application/json"},body:JSON.stringify(body)});
    const data=await response.json();
    if(!response.ok)throw Object.assign(new Error(data.error||"请求失败"),{status:response.status});
    return data;
  }
  const matches=(data,archive)=>data.source===(archive||selected())||
    ((archive||selected())==="public"&&data.source==="binance-daily"&&data.exchange==="binance");
  function uniqueProfiles(list,aliases={},preferred){
    const choices=new Map();
    for(const p of list){
      const key=Object.hasOwn(aliases,p.id)?aliases[p.id]:p.id;
      const prev=choices.get(key);
      if(!prev||p.id===preferred||p.id===key&&prev.id!==preferred)choices.set(key,p);
    }
    return [...choices.values()];
  }
  return {uniqueProfiles,request,read,selected,label,network,onTape,matches,venue,venues,preferred,platform,group,groupParams,archive:()=>archive,workspace:()=>current};
})();
