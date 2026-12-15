const $ = id => document.getElementById(id);
const text = (id,value)=>{const node=$(id);if(node&&node.textContent!==value)node.textContent=value;};
const ru = new Intl.NumberFormat("ru");
const when = new Intl.DateTimeFormat("ru",{hour:"2-digit",minute:"2-digit",second:"2-digit"});
const native = !!window.ipc && typeof window.ipc.postMessage === "function";
const send = msg => {if(native)window.ipc.postMessage(msg);};
const finite = n => typeof n==="number"&&Number.isFinite(n);
const fmt = n => finite(n)?ru.format(Math.round(n)):"—";
const pct = n => finite(n)?fmt(n)+" %":"—";
const units = ['Б','КиБ','МиБ','ГиБ','ТиБ'];
function bytes(n, speed=false){
  if(!finite(n)||n<0)return "—";
  let i=0;while(n>=1024&&i<units.length-1){n/=1024;i++;}
  return new Intl.NumberFormat("ru",{maximumFractionDigits:i?1:0}).format(n)+" "+units[i]+(speed?"/с":"");
}
const CITIES=[
  ["warsaw","Варшава","Польша","waw-pl-ping.vultr.com",52.23,21.01],
  ["amsterdam","Амстердам","Нидерланды","ams-nl-ping.vultr.com",52.37,4.90],
  ["london","Лондон","Великобритания","speedtest.london.linode.com",51.51,-0.13],
  ["stockholm","Стокгольм","Швеция","speedtest.stockholm.linode.com",59.33,18.07],
  ["singapore","Сингапур","Сингапур","speedtest.singapore.linode.com",1.35,103.82]
];
function points(){
 return CITIES.map(([id,city,country,host,lat,lon])=>({id,city,country,host,lat,lon,median_ms:null,loss_pct:null,state:"pending"}));
}
let liveFrames=[], liveLocations=points(), phase="idle", marks=[];
let cursor=-1, scene=null, focusId=null, lastLivePing=0, windowVisible=true, lastVisualVisibility=null, pendingPingByLocation=null;
const prefers=window.matchMedia("(prefers-reduced-motion: reduce)");
const frames=()=>liveFrames;
const selected=()=>liveFrames[cursor>=0?Math.min(cursor,liveFrames.length-1):liveFrames.length-1];
const locs=()=>liveLocations;
const activeMarks=()=>marks;
const rtt = n => finite(n)&&n>0;
const fmtRtt = n => !rtt(n)?"—":n<1?"<1 мс":fmt(n)+" мс";
function syncSceneVisibility(){
 const visible=windowVisible&&!document.hidden;
 if(lastVisualVisibility!==visible){lastVisualVisibility=visible;window.dispatchEvent(new CustomEvent("pulse-visibility",{detail:visible}));}
 scene?.setVisibility?.(visible);
 scene?.setMotion?.(visible&&!prefers.matches);
}
function recoverVisibility(){syncSceneVisibility();if(windowVisible&&!document.hidden)render();}
window.pulseWindowVisible = visible => {const prior=windowVisible;windowVisible=visible===true;if(prior!==windowVisible)recoverVisibility();};
document.addEventListener("visibilitychange",recoverVisibility);
prefers.addEventListener?.("change",syncSceneVisibility);
const missingRtt={timeout:"Нет ответа", invalid:"Нет данных", dns:"Нет адреса", unavailable:"Недоступен", pending:"—"};
const validPing=row=>!!row&&row.probe_method!=="tcp"&&rtt(row.median_ms)&&["ok","partial"].includes(row.state);
const isBusy=()=>phase==="running";
function selectLocation(id, rotate=true){
  focusId=id;
  if(rotate)scene?.setFocus?.(focusId);
  document.querySelectorAll("#locations button").forEach(button=>button.setAttribute("aria-pressed",String(button.dataset.id===focusId)));
  render();
}
function marker(id){selectLocation(focusId===id?null:id);}
function element(tag,value,cls){
 const node=document.createElement(tag);if(cls)node.className=cls;if(value!==undefined)node.textContent=value;return node;
}
function card(row,tag,rank){
 const li=element(tag,undefined,tag==="button"?"location":"rank-row");
 if(tag==="button"){li.type="button";li.dataset.id=row.id;li.addEventListener("click",()=>marker(row.id));li.setAttribute("aria-pressed",String(focusId===row.id));}
 if(rank!==undefined)li.dataset.rank=String(rank);
 li.dataset.state=row.state;
 const ok=validPing(row);
 const summary=missingRtt[row.state]||"—";
 const main = rank===undefined?row.city:row.country;
 const secondary = rank===undefined?row.country:row.city;
 li.append(element("strong",main),element("small",secondary),element("b",ok?fmtRtt(row.median_ms):summary,ok?undefined:"rtt-blank"));
 return li;
}
function updateLocations(){
 const focused=document.activeElement?.closest?.("#locations button")?.dataset.id;
 const nodes=locs(), valid=nodes.filter(validPing).sort((a,b)=>a.median_ms-b.median_ms);
 const countries=new Set(),top=[];
 for(const a of valid){if(countries.has(a.country))continue;countries.add(a.country);top.push(a);if(top.length===3)break;}
 const emptyTop = !native?"Запусти Orbit Pulse в Windows":isBusy()?"Идёт замер…":lastLivePing?"Нет ответов от тестовых узлов":"Ожидание первого замера";
 if($("top"))$("top").replaceChildren(...(top.length?top.map((x,i)=>card(x,"li",i+1)):[element("li",emptyTop,"empty")] ));
 if($("locations")){
   $("locations").replaceChildren(...nodes.map(x=>card(x,"button")));
   if(focused)Array.from($("locations").children).find(el=>el.dataset.id===focused)?.focus({preventScroll:true});
 }
 const indicator=$("ping-live");
 if(indicator)indicator.dataset.state=!native?"offline":isBusy()?"running":"active";
 if(!native)text("ping-status","Для замеров открой Orbit Pulse в Windows");
 else if(isBusy())text("ping-status","Обновляю все локации…");
 else if(lastLivePing)text("ping-status","Обновлено: "+when.format(lastLivePing));
 else text("ping-status","Ожидание первого автозамера");
 scene?.setLocations?.(nodes);
 scene?.setFocus?.(focusId);
}
const colors=["#ffc197","#ebe8db","#c0b9ff","#ff8758","#80e4d7","#9ac6fb"];
function values(f,k){
 if(k===0)return f.hardware?.cpu_pct;
 if(k===1)return f.hardware?.gpu_pct;
 if(k===2)return f.hardware?.ram_total_bytes?100*f.hardware.ram_used_bytes/f.hardware.ram_total_bytes:null;
 if(k===3)return f.pingByLocation?.[focusId||"warsaw"];
 if(k===4)return f.traffic?.interface?f.traffic.rx_bps:null;
 if(k===5)return f.traffic?.interface?f.traffic.tx_bps:null;
}
function context(canvas){
 if(!canvas)return null;
 const w=Math.round(canvas.clientWidth),h=Math.round(canvas.clientHeight);
 if(!w||!h)return null;
 const d=Math.min(window.devicePixelRatio||1,2);
 if(canvas.width!==Math.round(w*d)||canvas.height!==Math.round(h*d)){canvas.width=Math.round(w*d);canvas.height=Math.round(h*d);}
 const ctx=canvas.getContext("2d");if(!ctx)return null;
 ctx.setTransform(d,0,0,d,0,0);ctx.clearRect(0,0,w,h);
 return {ctx,w,h};
}
function path(ctx,items,k,x,y){
 ctx.beginPath();
 let active=false, last=null;
 items.forEach((f,i)=>{
   const v=values(f,k);
   if(finite(v)){
     if(last===null||f.ts-last>3500)active=false;
     if(active)ctx.lineTo(x(i),y(v));else ctx.moveTo(x(i),y(v));
     active=true;last=f.ts;
   } else {active=false;last=null;}
 });
 ctx.stroke();
}
function visibleFrames(){
 const full=frames(), count=Math.min(120,full.length);
 const start=cursor<0?full.length-count:Math.min(Math.max(0,cursor-Math.floor(count/2)),full.length-count);
 return {start,list:full.slice(start,start+count)};
}
function charts(){
 const {list}=visibleFrames();
 const spark=frames().slice(-36);
 ["cpu","gpu","ram"].forEach((key,k)=>{
   const p=context($(key+"-spark"));if(!p)return;
   p.ctx.strokeStyle=colors[k];p.ctx.lineWidth=1.6;
   path(p.ctx,spark,k,i=>i*p.w/Math.max(1,spark.length-1),v=>p.h-3-Math.min(100,v)*(p.h-6)/100);
 });
 const p=context($("timeline")); if(!p)return;
 const {ctx,w,h}=p,padX=18,padY=13;
 const x=i=>padX+(w-2*padX)*i/Math.max(1,list.length-1);
 const y=(v,max=100)=>h-padY-(h-2*padY)*Math.min(max,Math.max(0,v))/max;
 ctx.lineWidth=1;ctx.strokeStyle="rgba(176,189,233,.16)";
 [0,25,50,75,100].forEach(v=>{ctx.beginPath();ctx.moveTo(padX,y(v));ctx.lineTo(w-padX,y(v));ctx.stroke();});
 let maxMs=200;for(const f of list){const v=values(f,3);if(finite(v))maxMs=Math.max(maxMs,Math.ceil(v/50)*50);}
 let maxRate=1;for(const f of list)for(const k of [4,5]){const v=values(f,k);if(finite(v))maxRate=Math.max(maxRate,v);}
 for(let k=0;k<6;k++){
   ctx.strokeStyle=colors[k];ctx.lineWidth=k===3?2.5:1.55;
   path(ctx,list,k,x,v=>y(v,k===3?maxMs:k>=4?maxRate:100));
   if(k===3)list.forEach((f,i)=>{const v=values(f,k);if(finite(v)){ctx.fillStyle=colors[k];ctx.beginPath();ctx.arc(x(i),y(v,maxMs),3,0,2*Math.PI);ctx.fill();}});
 }
 const m=new Set(activeMarks());
 list.forEach((f,i)=>{if(m.has(f.ts)){ctx.fillStyle="#f1bc86";ctx.fillRect(x(i)-1,4,2,h-8);}});
 const selectedFrame=selected(), point=list.indexOf(selectedFrame);
 if(point>=0){ctx.strokeStyle="rgba(236,245,255,.55)";ctx.lineWidth=1;ctx.beginPath();ctx.moveTo(x(point),3);ctx.lineTo(x(point),h-3);ctx.stroke();}
}
function render(){
 if(!windowVisible||document.hidden)return;
 const f=selected(), hw=f?.hardware, t=f?.traffic, replay=cursor>=0;
 text("mode",replay?"ИСТОРИЯ":"В РЕАЛЬНОМ ВРЕМЕНИ");
 text("status",!native?"Для измерений открой приложение в Windows":!f?"Ожидание данных с ПК…":replay?"Просмотр истории":"Локальные измерения");
 text("cpu",pct(hw?.cpu_pct));text("gpu",pct(hw?.gpu_pct));text("gpu-name",hw?.gpu_name||"Датчик недоступен");
 const ramPct=hw?.ram_total_bytes?100*hw.ram_used_bytes/hw.ram_total_bytes:null;
 text("ram",pct(ramPct));
 for(const [id,value] of [["cpu",hw?.cpu_pct],["gpu",hw?.gpu_pct],["ram",ramPct]]){
    const sensor=$(id)?.closest(".sensor");
    if(sensor){const reading=finite(value)?String(Math.round(Math.max(0,Math.min(100,value)))):"0";const state=finite(value)?"live":"unknown";if(sensor.style.getPropertyValue("--reading")!==reading)sensor.style.setProperty("--reading",reading);if(sensor.dataset.state!==state)sensor.dataset.state=state;}
 }
 text("ram-detail",hw?.ram_total_bytes?bytes(hw.ram_used_bytes)+" / "+bytes(hw.ram_total_bytes):"Ожидание данных");
 const hasNic=!!t?.interface;
 text("rx",bytes(hasNic?t.rx_bps:null,true));text("tx",bytes(hasNic?t.tx_bps:null,true));
 text("nic",t?.storage_ok===false?"Не удалось сохранить статистику":t?.interface||"Сетевой адаптер не выбран");
 for(const field of ["nic","gpu-name"]){const el=$(field);if(el)el.title=el.textContent;}
 for(const scale of ["day","month"]){
   const rx=t?.[scale+"_rx_bytes"],tx=t?.[scale+"_tx_bytes"];
   text(scale,bytes(finite(rx)&&finite(tx)?rx+tx:null));
   text(scale+"-detail",finite(rx)&&finite(tx)?"↓ "+bytes(rx)+" · ↑ "+bytes(tx):"↓ — · ↑ —");
 }
 const historyCity=locs().find(p=>p.id===(focusId||"warsaw"))?.city;
 const measured=!!f&&rtt(values(f,3));
 text("timeline-caption",!f?"По мере замеров здесь появится история.":when.format(f.ts)+(activeMarks().includes(f.ts)?" · Момент отмечен":"")+(replay?" · История":" · Сейчас")+(historyCity?" · "+historyCity+(measured?" "+fmtRtt(values(f,3)):" · без замера"):""));
 const input=$("range"),list=frames();
 if(input){
   input.disabled=list.length<2;input.min=0;input.max=Math.max(0,list.length-1);
   input.value=replay?Math.min(cursor,Math.max(0,list.length-1)):Math.max(0,list.length-1);
   input.setAttribute("aria-valuetext",f?when.format(f.ts):"Нет истории");
 }
 if($("mark")){ $("mark").disabled=!f; $("mark").setAttribute("aria-pressed",String(!!f&&activeMarks().includes(f.ts))); }
 charts();
}
window.pulseReceive = data => {
 if(!data||typeof data!=="object")return;
 if(data.type==="frame"&&data.frame&&finite(data.frame.ts)){
    const f=data.frame;
    if(liveFrames.at(-1)?.ts===f.ts)return;
    if(pendingPingByLocation){f.pingByLocation=pendingPingByLocation;pendingPingByLocation=null;}
    liveFrames.push(f);
    if(liveFrames.length>900){liveFrames.shift();if(cursor>0)cursor--;}
    render();
 } else if(data.type==="ping"&&Array.isArray(data.locations)){
    const previous=phase;
    phase=data.phase;liveLocations=data.locations.filter(row => row&&typeof row.id==="string").map(row => {
      if(row.probe_method==="tcp" || (finite(row.median_ms)&&!rtt(row.median_ms)))return {...row,median_ms:null,loss_pct:null,state:"invalid"};
      return row;
    });
    if(phase==="ready"&&previous==="running"){
      lastLivePing=Date.now();
      const last=liveFrames.at(-1);const all=liveLocations.filter(validPing);
      const byLocation=Object.fromEntries(all.map(p=>[p.id,p.median_ms]));
      if(last)last.pingByLocation=byLocation;else pendingPingByLocation=byLocation;
    }
    updateLocations();render();
 }
};
$("range")?.addEventListener("input",e=>{const val=Number(e.currentTarget.value);cursor=val===frames().length-1?-1:val;render();});
$("mark")?.addEventListener("click",()=>{const f=selected();if(f){const bag=activeMarks();if(!bag.includes(f.ts))bag.push(f.ts);else bag.splice(bag.indexOf(f.ts),1);}render();});
document.querySelector('a[href="#history"]')?.addEventListener("click",ev=>{
 ev.preventDefault();$("history")?.scrollIntoView();$("range")?.focus({preventScroll:true});
});
function pointer(e){
 const p=$("timeline"),items=frames(),{start,list}=visibleFrames(),count=list.length;
 if(!count||!p)return;
 const box=p.getBoundingClientRect();const proportion=Math.min(1,Math.max(0,(e.clientX-box.left-18)/Math.max(1,box.width-36)));
 const index=start+Math.round(proportion*(count-1));cursor=index===items.length-1?-1:index;render();
}
$("timeline")?.addEventListener("click",pointer);
let raf=0;window.addEventListener("resize",()=>{cancelAnimationFrame(raf);if(windowVisible&&!document.hidden)raf=requestAnimationFrame(charts);});
$("scene")?.addEventListener("orbit-focus",event=>selectLocation(event.detail?.id??null,false));
updateLocations();render();send("ready");
if($("scene"))import("./scene.js").then(({initScene})=>{
 scene=initScene($("scene"));syncSceneVisibility();updateLocations();
}).catch(()=>{$("scene")?.classList.add("scene-fallback");});
