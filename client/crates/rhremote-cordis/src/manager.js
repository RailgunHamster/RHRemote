"use strict";
const token=location.hash.slice(1);
history.replaceState(null,"",location.pathname);
const byId=id=>document.getElementById(id);
const perms={"video.geometry":"分辨率和帧率","network.route-class":"连接类型（局域网、直连或中继）"};
function node(parent,tag,text){const el=document.createElement(tag);el.textContent=text;parent.append(el);return el;}
function message(text){byId("status").textContent=text;}
async function call(kind,args={}){
    const reply=await fetch("/action",{method:"POST",headers:{Authorization:"Bearer "+token,"Content-Type":"application/json"},body:JSON.stringify({id:"modules."+kind,args})});
    if(reply.status===403)throw Error("请从 RHRemote 重新打开模块管理");
    const data=await reply.json();if(!data.ok)throw Error(data.error);return data.result;
}
function button(parent,text,fn){
    const el=node(parent,"button",text);el.onclick=async()=>{el.disabled=true;try{await fn();}catch(e){message(e.message);}finally{el.disabled=false;}};
}
function describe(parent,item){
    node(parent,"h3",item.id+" · r"+item.revision);
    node(parent,"small",item.official?"RHRemote 官方签名":"第三方签名 · "+item.publisher);
    node(parent,"div","服务 · "+(item.service==="stream.packet-size.v1"?"串流数据包大小":"连接起始码率"));
}
async function refresh(){
    const state=await call("list"),list=byId("installed");list.replaceChildren();
    if(!state.modules.length)node(list,"p","正在使用内置的起始码率和数据包策略。");
    for(const item of state.modules){
        const row=node(list,"article","");describe(row,item);
        const inputs=item.permissions.map(p=>{
            const label=node(row,"label",""),input=node(label,"input","");input.type="checkbox";input.checked=item.grants.includes(p);
            label.append(document.createTextNode(" "+perms[p]));return [p,input];
        });
        const active=state.active[item.service]===item.id;if(active)node(row,"strong","已启用");
        button(row,active?"保存权限":"启用",async()=>{await call("activate",{id:item.id,digest:item.digest,grants:inputs.filter(([,i])=>i.checked).map(([p])=>p)});await refresh();message("已保存，下次连接生效。");});
        if(active)button(row,"停用",async()=>{await call("disable",{service:item.service});await refresh();});
        button(row,"移除",async()=>{if(confirm("移除 "+item.id+"？")){await call("remove",{id:item.id});await refresh();}});
    }
}
byId("file").onchange=async e=>{
    const preview=byId("preview");preview.replaceChildren();const f=e.target.files[0];if(!f)return;
    try{if(f.size>131072)throw Error("模块包不能超过 128 KiB");
        const data=await f.text(),item=await call("inspect",{package:data});
        if(e.target.files[0]!==f)return;
        describe(preview,item);node(preview,"p","可申请权限 · "+(item.permissions.map(p=>perms[p]).join("、")||"无"));
        button(preview,"安装此版本",async()=>{await call("install",{package:data,digest:item.digest});preview.replaceChildren();byId("file").value="";await refresh();message("模块已安装。");});
    }catch(err){message(err.message);}
};
refresh().catch(e=>message(e.message));
