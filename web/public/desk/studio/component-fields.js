"use strict";

// Small form controls shared by all strategy stages. Edits stay in a local
// draft. Only the normal save/copy/export actions can publish that draft.
const ComponentFields=(()=>{
  const node=(tag,cls,text)=>el(tag,text,cls);
  const actions={
    side:"方向",allow:"放行",depth:"回踩 ATR 倍数",wait:"有效秒数",replace:"新信号替换",
    fraction:"保留仓位比例",net_bps:"净额目标 bp",close:"平仓",reduce:"减仓比例",
    advance:"推进保护档",target:"目标价",alarm:"预警",guard:"启动保护",scale:"调整仓位",
    plan_share:"预算占比",pilot_lots:"首仓手数",pullback:"回踩比例",add_lots:"追加手数",
    deep_lots:"二次追加手数",add_scale:"追加比例",add_multiple:"追加倍数",
    pilot_bps:"首仓 bp",add_bps:"追加 bp",deep_bps:"二次追加 bp"
  };
  function create(update) {
    const expanded=new Set();
    const refresh=(id,focus=false)=>{
      if(id)expanded.add(id);
      update();
      if(focus)requestAnimationFrame(()=>$("cmp-"+id)?.querySelector("input,select,textarea")?.focus());
    };
    function grid(...fields){
      const box=node("div","cmp-grid");box.append(...fields.filter(Boolean));return box;
    }
    function label(caption,control){
      const box=node("label","cmp-field",caption);
      control.setAttribute("aria-label",caption);box.append(control);return box;
    }
    function input(data,key,title,opts={}){
      const {text=false,number=!text,min,max,integer,optional,scale=1,help,convert,after}=opts;
      const field=node("input");
      field.type=number?"number":"text";
      const value=data[key];
      field.value=value==null?"":Array.isArray(value)?value.join(", "):number?String(Number((value*scale).toPrecision(14))):String(value);
      if(number)field.step=integer?"1":"any";
      if(min!=null)field.min=String(min);
      if(max!=null)field.max=String(max);
      if(help)field.placeholder=help;
      field.required=!optional;
      field.dataset.componentKey=String(key);
      field.oninput=()=>{
        if(convert)data[key]=convert(field.value);
        else if(!field.value.trim()&&optional)delete data[key];
        else data[key]=number?field.valueAsNumber/scale:field.value.trim();
        after?.(field);
      };
      return label(title,field);
    }
    function choice(data,key,title,items,change){
      const field=ruleSelect(title,items,data[key],v=>{
        data[key]=v;change?.(v);
      });
      field.dataset.componentKey=key;
      return label(title,field);
    }
    function toggle(data,key,caption,after){
      const b=node("input");b.type="checkbox";b.checked=!!data[key];
      b.dataset.componentKey=key;b.oninput=()=>{data[key]=b.checked;after?.(b.checked);};
      const field=label(caption,b);field.classList.add("cmp-check");return field;
    }
    function fields(data,spec){
      return grid(...spec.map(([key,title,opts])=>input(data,key,title,opts)));
    }
    function note(text,warning=false){return node("p",warning?"cmp-note cmp-warn":"cmp-note",text);}
    function button(label,action,cls="cmp-action"){
      const b=node("button",cls,label);b.type="button";b.onclick=action;return b;
    }
    function panel(id,title,hint,children,enabled=true,setEnabled,options={}){
      const host=node("section","cmp-card");
      host.id="cmp-"+id;host.dataset.enabled=String(enabled);
      const top=node("div","cmp-top"),caption=node("div","cmp-caption");
      caption.append(node("strong",null,title),node("small",null,hint));top.append(caption);
      host.append(top);
      if(setEnabled){
        const switcher=button(enabled?"已启用":"＋ 添加",()=>{
          setEnabled(!enabled);
          if(!enabled)expanded.add(id);else expanded.delete(id);
          update();
        },"cmp-switch");
        switcher.setAttribute("aria-pressed",String(enabled));
        switcher.setAttribute("aria-label",(enabled?"移除":"添加")+title);top.append(switcher);
      }
      if(!enabled)return host;
      const body=node("div","cmp-body"),control=button("",null,"cmp-open");
      const show=on=>{
        if(on&&options.lazy&&!body.hasChildNodes())body.append(...children().filter(Boolean));
        body.hidden=!on;
        control.setAttribute("aria-expanded",String(on));
        control.setAttribute("aria-label",(on?"收起":"配置")+title);
        control.textContent=on?"收起 ▴":(options.open||"配置")+" ▾";
        if(on)expanded.add(id);else expanded.delete(id);
      };
      control.onclick=()=>show(body.hidden);
      body.id=host.id+"-body";control.setAttribute("aria-controls",body.id);
      top.append(control);host.append(body);
      if(!options.lazy)body.append(...children().filter(Boolean));
      show(expanded.has(id));
      return host;
    }

    function ruleBlock(id,heading,rules,inputs,outputs,numeric=false) {
      const group=node("div","cmp-rules"),head=node("div","cmp-rule-head");
      const add=button("＋ 添加规则",()=>{
        let tag=rules.length+1;
        while(rules.some(r=>r.tag==="rule"+tag))tag++;
        rules.push(numeric?{tag:"rule"+tag,when:"1",set:{}}:{name:"规则 "+tag,when:"1",set:{[outputs[0]]:outputs[0]==="fraction"?"1":"0"}});
        expanded.add(id+"-rule-"+(rules.length-1));refresh();
      });
      head.append(node("strong",null,heading+" · "+rules.length),add);
      group.append(head,note("按顺序判断，同一行的赋值同时生效。可用 "+inputs.join("、")+"。"));
      if(numeric)group.append(note("分仓动作可填数值或公式。公式里的回踩用小数表示，例如 0.01 为 1%。张数须为整数，按本金等比时填基准手数。order.* 是制定首仓计划时的数据。"));
      for(const [index,row] of rules.entries()){
        const values=()=>({...row.set,...(numeric?row.compute:null)});
        const key=id+"-rule-"+index,box=node("details","cmp-rule");
        box.open=expanded.has(key);
        box.ontoggle=()=>{if(box.isConnected){if(box.open)expanded.add(key);else expanded.delete(key);}};
        const summary=node("summary"),title=node("strong"),brief=node("small");
        const caption=()=>{
          title.textContent=String(index+1).padStart(2,"0")+"　"+(numeric?row.tag:row.name);
          brief.textContent=Object.entries(values()).map(([k,val])=>{
            if(!numeric)return actions[k]||k;
            if(k==="pullback"&&typeof val==="number")return "回踩 "+Number((val*100).toPrecision(9))+"%";
            return (actions[k]||k)+" "+val;
          }).join(" · ")||"记录条件";
        };
        caption();summary.append(title,brief);
        const controls=node("div","cmp-rule-tools");
        const move=offset=>{const i=index+offset;rules.splice(i,0,rules.splice(index,1)[0]);expanded.delete(key);expanded.add(id+"-rule-"+i);refresh();};
        if(index>0)controls.append(button("↑ 上移",()=>move(-1)));
        if(index+1<rules.length)controls.append(button("↓ 下移",()=>move(1)));
        controls.append(button("移除规则",()=>{rules.splice(index,1);refresh();},"cmp-delete"));
        const top=node("div","cmp-rule-top");
        top.append(input(row,numeric?"tag":"name",numeric?"标识符":"名称",{text:true,after:caption}),controls);
        const expr=node("textarea");expr.value=row.when;expr.rows=2;expr.required=true;expr.spellcheck=false;
        expr.oninput=()=>{row.when=expr.value;};
        box.append(summary,top,label("满足条件",expr));
        const fields=values();
        const extra=outputs.filter(k=>!Object.hasOwn(fields,k));
        for(const k of Object.keys(fields)){
          const formula=numeric&&Object.hasOwn(row.compute||{},k);
          const dest=formula?row.compute:row.set;
          const remove=()=>{delete dest[k];if(formula&&!Object.keys(dest).length)delete row.compute;};
          const action=node("div","cmp-write");
          const select=ruleSelect("输出字段",[k,...extra].map(v=>[v,actions[v]?actions[v]+" · "+v:v]),k,value=>{
            if(k===value)return;
            dest[value]=dest[k];remove();refresh();
          });
          const percent=numeric&&!formula&&k==="pullback";
          const field=input(dest,k,percent?"回踩 · %":!numeric||formula?"赋值公式":"数值",{text:!numeric||formula,scale:percent?100:1,after:caption});
          const rowTools=node("div","cmp-write-tools");
          if(numeric)rowTools.append(button(formula?"改用数值":"改用公式",()=>{
            if(formula){
              const n=Number(dest[k]);
              if(!Number.isFinite(n)&&!confirm("切换到数值后需要重新填写此项，继续吗？"))return;
              (row.set??={})[k]=Number.isFinite(n)?n:null;
            }else (row.compute??={})[k]=String(dest[k]??"");
            remove();refresh();
          }));
          rowTools.append(button("移除",()=>{remove();refresh();},"cmp-delete"));
          action.append(select,field,rowTools);
          box.append(action);
        }
        if(extra.length)box.append(button("＋ 添加输出",()=>{(row.set??={})[extra[0]]=numeric?1:"0";refresh();}));
        group.append(box);
      }
      return group;
    }
    function memory(data){
      const label=input(data,"memory","持仓状态变量",{text:true,optional:true,help:"英文标识符，用逗号分隔",convert:v=>v.split(/[,，\s]+/).filter(Boolean)});
      label.querySelector("input").onchange=()=>refresh();
      return label;
    }
    return {node,grid,input,choice,toggle,fields,note,button,panel,ruleBlock,memory,refresh,expanded};
  }
  return {create};
})();
