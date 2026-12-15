#!/usr/bin/env python3
"""Offline rendering probes. Outputs are diagnostic; these are not a WCAG certification."""
import argparse
import io
import json
import os
from pathlib import Path

import numpy as np
from PIL import Image
from playwright.sync_api import sync_playwright

from smoke import attach, inspect, require, OUT, ROOT, ORIGIN


def pixels(page, touch_session=None, **options):
    data=page.screenshot(**options)
    if touch_session is not None:
        # Chromium 151 resets the coarse pointer flag on full-page screenshots.
        touch_session.send("Emulation.setTouchEmulationEnabled",{"enabled":True})
        page.wait_for_function("() => matchMedia('(pointer:coarse)').matches")
        page.wait_for_timeout(100)
    return np.asarray(Image.open(io.BytesIO(data)).convert("RGB"),dtype=float)


def luminance(rgb):
    x = rgb / 255.
    return np.where(x < .04045, x/12.92, ((x+.055)/1.055)**2.4) @ [.2126,.7152,.0722]


def contrast(page, source, touch_session=None):
    """Sample actual painted backgrounds underneath visible text, not declared pane fills."""
    nodes=page.evaluate("""() => {
      const t=document.createTreeWalker(document.body,NodeFilter.SHOW_TEXT),runs=[];
      const cv=document.createElement('canvas').getContext('2d',{willReadFrequently:true});
      while (t.nextNode()) {
        const node=t.currentNode,el=node.parentElement;
        if(!node.data.trim()||el.closest('script,style,svg,.sr-only,.skip,[aria-hidden=true],button:disabled'))continue;
        const cs=getComputedStyle(el),f=parseFloat(cs.fontSize);
        if(cs.visibility!=='visible'||f===0||el.offsetWidth<=1)continue;
        const r=new Range();r.selectNodeContents(node);
        cv.clearRect(0,0,1,1);cv.fillStyle=cs.color;cv.fillRect(0,0,1,1);
        const color=[...cv.getImageData(0,0,1,1).data];
        for(let p=el;p;p=p.parentElement)color[3]*=+getComputedStyle(p).opacity;
        for(const rect of r.getClientRects())if(rect.width>2&&rect.height>2) {
           runs.push({text:node.data.trim().slice(0,40),el:el.id||el.className||el.tagName,
            box:[Math.floor(rect.left+scrollX),Math.floor(rect.top+scrollY),
                 Math.ceil(rect.right+scrollX),Math.ceil(rect.bottom+scrollY)],
            rgb:color,large:f>=24||(f>=18.67&&+cs.fontWeight>=700)});
        }
      } return runs;
    }""")
    style=page.add_style_tag(content="body,body *{-webkit-text-fill-color:transparent!important;text-shadow:none!important}")
    background=pixels(page,touch_session,full_page=True)
    style.evaluate("e=>e.remove()")
    require(source.shape==background.shape,"Text removal shifted layout")
    rows=[]
    for node in nodes:
        x0,y0,x1,y1=[max(0,v) for v in node["box"]]
        bg=background[y0:y1,x0:x1,:]
        fg=source[y0:y1,x0:x1,:]
        if not bg.size: continue
        printed=(np.abs(fg-bg).max(axis=-1)>16)
        if not printed.any(): continue
        base=bg[printed]
        color=np.array(node["rgb"][:3]);alpha=node["rgb"][-1]/255.
        a,b=luminance(color*alpha+base*(1-alpha)),luminance(base)
        ratio=(np.maximum(a,b)+.05)/(np.minimum(a,b)+.05)
        # 5th percentile guards against a few antialiased edge pixels.
        rows.append(dict(text=node["text"],el=node["el"],ratio=round(float(np.percentile(ratio,5)),2),
                         required=3 if node["large"] else 4.5))
    rows.sort(key=lambda i:i["ratio"])
    return dict(sampled=len(rows),lowest=rows[:5],warn=[i for i in rows if i["ratio"]<i["required"]])


def metal(page, source):
    """Broad highlights, dark reflection detail and near-neutral silver, not just a blue bloom."""
    box=page.locator("#scene").bounding_box()
    cx=box["x"]+box["width"]/2;cy=box["y"]+box["height"]/2
    radius=min(box["width"],box["height"])*.31
    yy,xx=np.ogrid[:source.shape[0],:source.shape[1]]
    area=source[(xx-cx)**2+(yy-cy)**2<radius**2]
    lum=area @ [.2126,.7152,.0722]
    bright=area[lum>=185]
    low,high=map(float,np.percentile(lum,[5,95]))
    return dict(p05=round(low,1),p95=round(high,1),
                tonal_span=round(high-low,1),bright_pct=round(float(100*len(bright)/len(area)),1),
                neutral_highlights_pct=round(float(100*(np.ptp(bright,axis=1)<42).mean()),1) if len(bright) else 0)


def optics(page):
    """Compare rendered lens to the SAME blur/tint/gradients with displacement strength zero."""
    stats=page.evaluate("""() => Array.from(document.querySelectorAll('.pane')).map(el=>({
       pane:el.className,lens:el.dataset.lens,
       backdrop:getComputedStyle(el).backdropFilter,
       before:getComputedStyle(el,'::before').backdropFilter,
       after:getComputedStyle(el,'::after').backdropFilter
    }))""")
    require(len(stats)>=4 and all(s.get("lens")=="ready" for s in stats),"Missing live lens field")
    bounds=page.locator(".hardware").bounding_box()
    # Test fixture is a sibling immediately behind the real pane. Keep all panel styling intact.
    page.evaluate("""() => {
        const pane=document.querySelector('.hardware'), el=document.createElement('div');
        const b=pane.getBoundingClientRect(); el.id='qa-grid';
        el.style.cssText='position:fixed;pointer-events:none;background:repeating-linear-gradient(45deg,black 0 16px,white 16px 32px);';
        el.style.left=b.x+'px';el.style.top=b.y+'px';el.style.width=b.width+'px';el.style.height=b.height+'px';
        pane.before(el);
    }""")
    def capture(name):
        page.wait_for_timeout(120)
        return pixels(page,clip=bounds,path=OUT/("probe-"+name+".png"))
    on=capture("warp")
    page.evaluate("""() => {
       for(const el of document.querySelectorAll('feDisplacementMap')) {
         el.dataset.oldScale=el.getAttribute('scale');el.setAttribute('scale','0');
       }
    }""")
    off=capture("flat")
    page.evaluate("""() => {
        for(const el of document.querySelectorAll('feDisplacementMap'))el.setAttribute('scale',el.dataset.oldScale);
        document.getElementById('qa-grid').remove();
    }""")
    delta=np.abs(on-off).max(axis=2)
    yy,xx=np.indices(delta.shape)
    edge=np.minimum.reduce([xx,yy,delta.shape[1]-1-xx,delta.shape[0]-1-yy])
    inner=delta[edge>42]; border=delta[(edge>=4)&(edge<24)]
    return dict(panes=stats,edge_change_pct=round(100*float((border>6).mean()),1),
                edge_mean=round(float(border.mean()),2),inner_mean=round(float(inner.mean()),2))


def keyboard(page):
    details=page.evaluate("""() => {
        const focusable=[...document.querySelectorAll('button:not(:disabled),input:not(:disabled),a[href]')]
            .filter(el=>el.offsetWidth && el.offsetHeight && el.tabIndex>=0);
        return focusable.map(el=>({key:el.id||el.dataset.id||el.className,width:el.offsetWidth,height:el.offsetHeight}));
    }""")
    seen=[]
    for _ in details:
        page.keyboard.press("Tab")
        focus=page.evaluate("""() => {
           const el=document.activeElement,cs=getComputedStyle(el),b=el.getBoundingClientRect();
           return {key:el.id||el.dataset.id||el.className,visible:b.bottom>0&&b.top<innerHeight
                    && b.right>0&&b.left<innerWidth&&el.matches(':focus-visible'),
                    outline:parseFloat(cs.outlineWidth),style:cs.outlineStyle,shadow:cs.boxShadow};
        }""")
        seen.append(focus)
    return dict(targets=details,focus=seen)


def run(browser,width,height,touch=False):
    key=f"mock-polish-{width}x{height}"
    ctx=browser.new_context(viewport={"width":width,"height":height},device_scale_factor=1,
         color_scheme="dark",locale="ru-RU",reduced_motion="reduce",has_touch=touch,
         service_workers="block",timezone_id="Europe/Warsaw")
    page=ctx.new_page()
    log=dict(name=key,version=browser.version,assets={},unexpected_requests=[],pageerrors=[],error=[],warning=[])
    attach(page,log);page.add_init_script(path=ROOT/"qa"/"mock.js")
    try:
        page.goto(ORIGIN,wait_until="load")
        page.evaluate("window.__qa.profile()")
        page.evaluate("document.fonts.ready")
        page.wait_for_function("() => !!document.getElementById('scene')?.dataset.renderer")
        page.wait_for_timeout(450)
        touch_session=ctx.new_cdp_session(page) if touch else None
        if touch:
            require(page.evaluate("matchMedia('(pointer:coarse)').matches"),"Missing touch emulation")
        info=log["layout"]=inspect(page)
        img=pixels(page,touch_session,path=OUT/(key+".png"),full_page=True,animations="disabled")
        log["contrast"]=contrast(page,img,touch_session)
        if width==1360:
            log["metal"]=metal(page,img)
            log["glass"]=optics(page)
        k=log["keyboard"]=keyboard(page)
        target_names=[item["key"] for item in k["targets"]]
        focus_names=[item["key"] for item in k["focus"]]
        log["small_targets"]=[item for item in k["targets"] if item["key"]!="skip" and
                               min(item["width"],item["height"])<(44 if touch else 24)]
        require(not info["noLabel"] and not info["overflow"] and not info["outOfBounds"]
                and info["width"]<=width+2, "Unlabelled, clipped or off-screen content")
        require(set(target_names)==set(focus_names),"Tab not reaching all controls")
        require(all(item["visible"] and (item["outline"]>0 or item["shadow"]!="none") for item in k["focus"]),
                "Missing keyboard focus styling or control off screen")
        require(not log["small_targets"],"Small targets: "+str(log["small_targets"]))
        require(log["contrast"]["sampled"]>=20,"Insufficient readable text samples")
        require(not log["contrast"]["warn"], "Low contrast: "+str(log["contrast"]["warn"][:3]))
        if width==1360:
            glass=log["glass"]; metal_info=log["metal"]
            require(glass["edge_change_pct"]>5 and glass["edge_mean"]>glass["inner_mean"]+1,
                    "No visible perimeter refraction in the fixed-grid test")
            require(metal_info["tonal_span"]>=140 and metal_info["neutral_highlights_pct"]>=60,
                    "Weak reflection range or coloured highlights")
        require(not log["unexpected_requests"] and not log["pageerrors"] and not log["error"],
                "Unexpected external activity or browser errors")
        log["status"]="PASS"
    except Exception as exc:
        log["status"]="FAIL";log["reason"]=str(exc)
    finally:
        (OUT/(key+".json")).write_text(json.dumps(log,ensure_ascii=False,indent=2),encoding="utf-8")
        ctx.close()
    print(key,log["status"],log.get("reason","")[:350],flush=True)
    return log["status"]=="PASS"


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chromium",default=os.environ.get("CHROMIUM"))
    parser.add_argument("--desktop",action="store_true",help="Render only the 1360×870 optics probe")
    args=parser.parse_args()
    OUT.mkdir(exist_ok=True,parents=True)
    with sync_playwright() as pw:
        browser=pw.chromium.launch(executable_path=args.chromium,headless=True,
                 args=["--disable-dev-shm-usage","--disable-background-networking","--enable-unsafe-swiftshader"])
        sizes=[(1360,870,False),(1920,1080,False),(390,844,True),(320,640,True)]
        results=[run(browser,*size) for size in (sizes[:1] if args.desktop else sizes)]
        browser.close()
    return 0 if all(results) else 1


if __name__=="__main__":
    raise SystemExit(main())
