/*
 * The field displaces the real backdrop at each curved rim, not the text.
 * Keep the last field scaled during live resize. Rebuild only at rest.
 */
const defs = document.getElementById("lens-defs");
const panes = Array.from(document.querySelectorAll(".pane"));
const NS = "http://www.w3.org/2000/svg";
const noMotion = matchMedia("(prefers-reduced-motion: reduce)");
const noGlass = matchMedia("(prefers-reduced-transparency: reduce), (forced-colors: active)");
const fine = matchMedia("(pointer:fine)");
const limited = navigator.hardwareConcurrency <= 4 || navigator.deviceMemory <= 4 ||
                matchMedia("(update: slow)").matches;
const maps = new Map(), filters = new WeakMap(), glints = new WeakMap();
const dirty = new Set(panes);
let frame = 0, timer = 0, pointerFrame = 0, pointerPane, clientX, clientY;
let active = !document.hidden;
const enabled = () => active && !document.hidden && !noGlass.matches;
const bounded = (n,l,h) => Math.min(h,Math.max(l,n));
function node(name,attrs){
 const x=document.createElementNS(NS,name);
 for (const [k,v] of Object.entries(attrs)) x.setAttribute(k,String(v));
 return x;
}

// One scratch surface. A typed fill covers the neutral area; only the outer
// strips need normals, and only the four corners need a square root.
const scratch=document.createElement("canvas");
const neutral=new Uint32Array(Uint8Array.of(128,128,128,255).buffer)[0];
const curve=Float32Array.from({length:257},(_,i) => {
 const t=i/256;
 return -255*.39*Math.sin(Math.PI*t)*Math.pow(1-t,.56);
});
function makeField(w,h,radius,ring){
 const limit=limited?256:320;
 const sw=Math.max(2,Math.min(limit,Math.ceil(w*.52)));
 const sh=Math.max(2,Math.min(limit,Math.ceil(h*.52)));
 if(scratch.width!==sw)scratch.width=sw;
 if(scratch.height!==sh)scratch.height=sh;
 const ctx=scratch.getContext("2d",{willReadFrequently:true});if(!ctx)return null;
 const data=ctx.createImageData(sw,sh), buf=data.data;
 new Uint32Array(buf.buffer).fill(neutral);
 const cx=w/2,cy=h/2,rr=Math.min(radius,cx,cy), innerW=cx-rr, innerH=cy-rr;
 const side=Math.ceil(Math.max(rr,ring)*sw/w);
 for(let y=0;y<sh;y++){
  const py=(y+.5)*h/sh-cy, sy=Math.sign(py), qy=Math.abs(py)-innerH;
  const skipMiddle=qy<=rr-ring && sw>side*2;
  for(let x=0;x<sw;x++){
   if(skipMiddle && x===side)x=sw-side;
   const ix=(y*sw+x)*4, px=(x+.5)*w/sw-cx,sx=Math.sign(px), qx=Math.abs(px)-innerW;
   const corner=qx>0&&qy>0;
   const distance=corner?Math.sqrt(qx*qx+qy*qy):Math.max(qx,qy);
   const inner=rr-distance;
   if(inner<0 || inner>=ring)continue;
   const amount=curve[Math.round(inner*256/ring)];
   const nx=corner?sx*qx/distance:(qx>qy?sx:0);
   const ny=corner?sy*qy/distance:(qx>qy?0:sy);
   buf[ix]=Math.round(128+amount*nx);
   buf[ix+1]=Math.round(128+amount*ny);
  }
 }
 ctx.putImageData(data,0,0);
 return scratch.toDataURL("image/png");
}

function stretch(lens,w,h){
 // Chromium resolves percentage feImage dimensions against the SVG viewport,
 // not the pane. Keep explicit pixel sizes on the same image during a drag.
 if(lens.w!==w){lens.w=w;lens.field.setAttribute("width",String(w));}
 if(lens.h!==h){lens.h=h;lens.field.setAttribute("height",String(h));}
}
function setLens({pane,w,h,rr}){
 if(w<18||h<18)return;
 const edge=bounded(Math.round(Math.min(w,h)*.19),14,31);
 const key=[w,h,rr,edge].join(",");
 let lens=filters.get(pane);
 if(lens)stretch(lens,w,h);
 if(lens?.key===key)return;
 let bitmap=maps.get(key);
 if(!bitmap){
   bitmap=makeField(w,h,rr,edge); if(!bitmap)return;
   if(maps.size>=12)maps.delete(maps.keys().next().value);
   maps.set(key,bitmap);
 }
 if(!lens){
   const id="orbit-liquid-lens-"+panes.indexOf(pane);
   const filter=node("filter",{id,filterUnits:"objectBoundingBox",primitiveUnits:"userSpaceOnUse",
     x:0,y:0,width:1,height:1,"color-interpolation-filters":"sRGB"});
   // The CSS blur is the sole softening pass; no second full-panel blur.
   const field=node("feImage",{x:0,y:0,preserveAspectRatio:"none",result:"normalField"});
   const warp=node("feDisplacementMap",{in:"SourceGraphic",in2:"normalField",xChannelSelector:"R",yChannelSelector:"G"});
   filter.append(field,warp);
   lens={field,warp};filters.set(pane,lens);
   stretch(lens,w,h);
   defs.append(filter);
   pane.style.setProperty("--lens","url(#"+id+")");
   pane.dataset.lens="ready";
 }
 lens.key=key;
 lens.field.setAttribute("href",bitmap);
 lens.warp.setAttribute("scale",String(Math.min(37,edge*1.35)));
}

function settle(){
 frame=0;if(!enabled())return;
 // Read all boxes before changing any style or filter nodes.
 const sizes=Array.from(dirty,pane=>{
   const box=pane.getBoundingClientRect();
   return {pane,w:Math.round(box.width),h:Math.round(box.height),
           rr:parseFloat(getComputedStyle(pane).borderTopLeftRadius)||22};
 });
 dirty.clear();
 sizes.forEach(setLens);
}
function request(){
 timer=0;
 if(enabled()&&dirty.size&&!frame)frame=requestAnimationFrame(settle);
}

function shine(){
 pointerFrame=0;
 if(!enabled()||noMotion.matches||!fine.matches)return;
 const pane=pointerPane, b=pane.getBoundingClientRect();
 const x=bounded(Math.round(clientX-b.left),0,b.width);
 const y=bounded(Math.round(clientY-b.top),0,b.height);
 // Only a clipped, fixed-size highlight moves. No inherited variables are
 // changed on the panel or its telemetry, even on high-rate pointer devices.
 let light=glints.get(pane);
 if(!light){
   const clip=document.createElement("span");
   clip.className="lens-light";clip.setAttribute("aria-hidden","true");
   light=document.createElement("span");
   clip.append(light);pane.prepend(clip);glints.set(pane,light);
 }
 light.style.transform="translate3d("+x+"px,"+y+"px,0)";
}
function sync(){
 const paused=!active||document.hidden;
 document.documentElement.classList.toggle("pulse-suspended",paused);
 if(!enabled()){
   clearTimeout(timer);cancelAnimationFrame(frame);cancelAnimationFrame(pointerFrame);
   timer=frame=pointerFrame=0;
 }else request();
}
if(defs&&panes.length){
 document.documentElement.classList.toggle("pulse-compact",limited);
 const ro=new ResizeObserver(entries=>{
   const visible=enabled();
   for(const {target,borderBoxSize} of entries){
     const lens=filters.get(target), box=borderBoxSize?.[0];
     if(visible && lens && box){
       const w=Math.round(box.inlineSize),h=Math.round(box.blockSize);
       if(lens.w===w && lens.h===h)continue;
       if(w>=18 && h>=18)stretch(lens,w,h);
     }
     dirty.add(target);
   }
   if(!visible||!dirty.size)return;
   clearTimeout(timer);
   timer=setTimeout(request,120);
 });
 for(const pane of panes){
   ro.observe(pane,{box:"border-box"});
   pane.addEventListener("pointermove",e=>{
     if(!enabled()||noMotion.matches||!fine.matches)return;
     pointerPane=pane;clientX=e.clientX;clientY=e.clientY;
     if(!pointerFrame)pointerFrame=requestAnimationFrame(shine);
   },{passive:true});
 }
 window.addEventListener("pulse-visibility",e=>{active=e.detail===true;sync();});
 document.addEventListener("visibilitychange",sync);
 noGlass.addEventListener("change",sync);
 sync();
}
