#!/usr/bin/env python3
"""Offline Orbit Pulse UI tests. No real network probes, Windows access or telemetry."""
import argparse
import hashlib
import json
import mimetypes
import os
import re
from pathlib import Path
from urllib.parse import urlparse, unquote

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[1]
WEB = ROOT / "web"
OUT = ROOT / "qa" / "out"
ORIGIN = "https://orbit-pulse.localhost/"
POLICY = ("default-src 'self'; connect-src 'none'; script-src 'self'; "
          "style-src 'self' 'unsafe-inline'; img-src 'self' data:; worker-src 'none'; "
          "object-src 'none'; base-uri 'none'; frame-src 'none'; form-action 'none'")
if (ROOT/"src"/"desktop.rs").exists():
    native_host = (ROOT/"src"/"desktop.rs").read_text(encoding="utf-8")
    native_host = re.sub(r'\\\n\s*','',native_host)
    match = re.search(r'"Content-Security-Policy"\s*,\s*"([^"]+)"', native_host)
    if not match and re.search(r'"Content-Security-Policy"\s*,\s*CSP',native_host):
        match = re.search(r'const CSP:\s*&str\s*=\s*"([^"]+)"',native_host)
    if not match or "connect-src 'none'" not in match.group(1):
        raise RuntimeError("Missing or unexpected native Content-Security-Policy")
    POLICY = match.group(1)
METRICS = ("cpu", "ram", "gpu", "rx", "tx", "day", "month")
REQUIRED = (*METRICS, "scene", "ping-live", "ping-status", "top", "locations", "timeline",
            "timeline-caption", "mark", "mode", "range")
DEMO = re.compile(r"демо|синтет|demo", re.IGNORECASE)
GLOBE_CASES = ("mock-1440x940", "fallback-1280x820")


def require(ok, msg):
    if not ok:
        raise AssertionError(msg)


def attach(page, log):
    """Serve the exact on-disk files without a socket; deny external requests."""
    def intercept(route):
        req = route.request
        path = urlparse(req.url)
        if req.url.startswith(ORIGIN) and req.method == "GET" and not path.query:
            raw = unquote(path.path.lstrip("/")) or "index.html"
            target = (WEB / raw).resolve()
            if target.is_relative_to(WEB) and target.is_file():
                data = target.read_bytes()
                log["assets"][raw] = hashlib.sha256(data).hexdigest()
                kind = "text/javascript" if raw.endswith(".js") else (
                    mimetypes.guess_type(raw)[0] or "application/octet-stream")
                route.fulfill(body=data, content_type=kind, headers={
                    "Content-Security-Policy": POLICY, "X-Content-Type-Options": "nosniff"
                })
                return
            if raw == "favicon.ico":
                route.fulfill(status=204, body="")
                return
        log["unexpected_requests"].append(req.url)
        route.abort()

    def console(msg):
        if msg.type in ("error", "warning"):
            log[msg.type].append(msg.text[:600])
    page.route("**/*", intercept)
    page.on("pageerror", lambda err: log["pageerrors"].append(str(err)[:900]))
    page.on("console", console)
    page.set_default_timeout(9000)


def inspect(page):
    return page.evaluate("""() => {
        const short = el => (el.id ? '#' + el.id : el.tagName + '.' + el.className).slice(0, 100);
        const box = el => el.getBoundingClientRect();
        const visible = el => el.getClientRects().length > 0 && getComputedStyle(el).visibility !== 'hidden';
        const controls = Array.from(document.querySelectorAll('button, a[href], input, select, [role=button]')).filter(el => visible(el) && !el.classList.contains('skip'));
        const viewport = document.documentElement.clientWidth;
        const overflow = Array.from(document.querySelectorAll('body *')).filter(el => {
           if (el.closest('.skip,.sr-only') || !visible(el) || !('innerText' in el) || el.children.length || el.tagName === 'SCRIPT' || !el.innerText.trim()) return false;
           const r = box(el); return r.width > 2 && (r.left < -2 || r.right > viewport + 2);
        }).map(short);
        const label = el => el.ariaLabel || el.title || el.innerText || el.labels?.[0]?.innerText || el.getAttribute('aria-labelledby');
        const noLabel = controls.filter(el => !label(el)?.trim()).map(short);
        const outOfBounds = controls.filter(el => box(el).left < -2 || box(el).right > viewport + 2).map(short);
        const scene = document.getElementById('scene');
        const r = scene?.getBoundingClientRect();
        const timeline = document.getElementById('timeline');
        const ctx = timeline?.getContext('2d');
        const drawn = ctx && timeline.width>0 && timeline.height>0 ?
            ctx.getImageData(0,0,timeline.width,timeline.height).data.some(x => x!==0) : false;
        return {
          viewport, width:document.documentElement.scrollWidth,
          height:document.documentElement.scrollHeight, overflow, noLabel, outOfBounds,
          scene: r ? [r.width, r.height] : null,
          sceneElements:scene?.childElementCount,
          renderer:scene?.dataset.renderer, gsap:window.gsap?.version,
          timelineDrawn:drawn,
          canvases:[...document.querySelectorAll('canvas')].map(c=>[c.id, c.width, c.height]),
          controls:controls.map(el=>[short(el),label(el)?.trim().slice(0,80),el.disabled]),
          reduced:matchMedia('(prefers-reduced-motion: reduce)').matches,
          animations:document.getAnimations().filter(a => a.playState==='running').length
        };
    }""")


def text_at(page, name):
    return page.locator("#" + name).inner_text().strip()


def snapshot(page):
    return {key:text_at(page, key) for key in (*METRICS, "mode", "top", "locations", "timeline-caption")}


def check_common(page, log):
    for name in REQUIRED:
        require(page.locator("#" + name).count()==1, "Missing or duplicate #" + name)
    info = inspect(page)
    log["layout"] = info
    log["initial"] = snapshot(page)
    require(info["reduced"], "Reduced motion override missing")
    require(info["animations"] == 0, "Reduced motion did not stop active animations")
    require(page.locator("#motion-toggle, #demo-toggle, #tray-hide, #ping-run").count() == 0, "Legacy controls still present")
    require(not any(re.search(r"свернуть|в трей|уведомлений|hide to tray|minimi[sz]e", c[1], re.I)
                    for c in info["controls"]), "A redundant tray control remains")
    require(page.locator('button:not(#mark):not(#locations button)').count()==0, "Unused action button")
    require(not re.search(r"измерить пинг|замеры только по кнопке",page.locator("body").inner_text(),re.I),
            "Stale click-to-probe prompt")
    require(re.search(r"30\s*с",text_at(page,"ping-live")), "No visible 30-second auto cadence")
    require(page.locator("#ping-live").get_attribute("aria-label") and
            "30" in page.locator("#ping-live").get_attribute("aria-label"), "Missing accessible auto cadence")
    require(not DEMO.search(page.locator("body").inner_text()), "Unexpected demo data or mode")
    require(info["width"] <= info["viewport"] + 2, "Horizontal overflow")
    require(not info["outOfBounds"], "Controls outside viewport: " + repr(info["outOfBounds"]))
    require(not info["noLabel"], "Unlabelled controls: " + repr(info["noLabel"]))
    require(info["scene"] and min(info["scene"])>=110, "Scene collapsed")
    require(info["sceneElements"]>0, "Scene empty; check 3D imports or fallback")
    expected = "canvas2d" if log["name"].startswith("fallback") else "webgl2"
    require(info.get("renderer")==expected, "Wrong scene renderer; expected "+expected)
    require(info.get("gsap"), "GSAP not loaded")
    if not log["name"].startswith("offline"): require(info["timelineDrawn"], "Timeline canvas did not draw")
    require(not info["overflow"], "Text outside viewport: " + repr(info["overflow"]))
    return log["initial"]


def request_pose(page, name):
    page.evaluate("name => {window.__qaGlobe.request=name}", name)


def check_pose(page, log, name):
    page.wait_for_function("name => window.__qaGlobe.poses.some(p => p.pose===name)", arg=name)
    poses=log["poses"]=page.evaluate("window.__qaGlobe.poses")
    current=poses[-1]
    require(current["renderer"] == log["layout"]["renderer"], "Unexpected globe sampling layer")
    require(current["radius"] > .30 * min(current["screen"]), "Globe missing or too small")
    require(abs(current["width"]-current["height"]) <= 2, "Elliptical globe: "+repr(current))
    require(current["error"] <= 1.5, "Globe silhouette not circular: "+repr(current))
    require(abs(poses[0]["radius"]-current["radius"]) <= 1, "Globe radius changes with rotation")


def check_locations(page, log):
    rows = page.locator("#locations button")
    require(rows.count()==5, "Expected five target buttons")
    selected = rows.nth(4)
    selected.focus()
    if log["name"] in GLOBE_CASES: request_pose(page, "singapore")
    selected.press("Enter")
    if log["name"] in GLOBE_CASES:
        check_pose(page, log, "singapore")
        require(log["poses"][0]["hash"] != log["poses"][-1]["hash"], "Globe did not rotate")
    require(selected.get_attribute("aria-pressed")=="true", "No visible location selection")
    log["location"] = text_at(page, "timeline-caption")
    require("Сингапур" in log["location"], "Timeline did not follow location selection")
    selected.press("Enter")
    require(selected.get_attribute("aria-pressed")=="false", "Location did not deselect")
    require("Варшава" in text_at(page,"timeline-caption"), "Location did not reset after deselect")
    if log["name"] in GLOBE_CASES:
        selected.press("Enter")
        layer = page.locator("#scene canvas").last
        layer.scroll_into_view_if_needed()
        box = layer.bounding_box()
        x,y = box["x"]+box["width"]/2, box["y"]+box["height"]/2
        page.mouse.move(x, y)
        page.mouse.down()
        page.mouse.move(x+55, y-15, steps=4)
        request_pose(page, "dragged")
        page.mouse.up()
        check_pose(page, log, "dragged")
        require(selected.get_attribute("aria-pressed")=="false", "Globe drag and list out of sync")
        page.mouse.dblclick(x,y)
        log["drag_and_reset"] = True


def check_mock(page, log):
    initial = check_common(page, log)
    page.locator("#scene").scroll_into_view_if_needed()
    check_pose(page, log, "home")
    for key in METRICS:
        require(re.search(r"\d", initial[key]), "Missing fixture metric " + key)
    require(re.search(r"\d", initial["top"]), "No measured top-3 values")
    require("18 мс" in initial["timeline-caption"], "No corresponding current reading on timeline")
    check_locations(page, log)
    timeline = page.locator("#range")
    require(timeline.is_enabled(), "No fixture timeline to inspect")
    before = timeline.input_value()
    page.locator('a[href="#history"]').focus()
    page.keyboard.press("Enter")
    require(page.evaluate("document.activeElement.id")== "range" and page.url==ORIGIN,
            "Skip link failed to focus timeline or changed the IPC origin")
    timeline.press("Home")
    page.wait_for_timeout(120)
    log["replay"] = {"start":before, "after":timeline.input_value(), "caption":text_at(page, "timeline-caption")}
    require(log["replay"]["after"] != before, "Timeline did not move to beginning")
    require(log["replay"]["caption"] != initial["timeline-caption"], "Earlier sample had no visible effect on caption")
    timeline.press("End")
    require(timeline.input_value()==before, "End did not restore the latest sample")
    page.locator("#mark").click()
    page.wait_for_timeout(130)
    log["mark"] = {"caption":text_at(page, "timeline-caption"), "view":page.locator("body").inner_text()[-500:]}
    require("отмечен" in log["mark"]["caption"].lower(), "No marker feedback")
    page.locator("#mark").click()
    require("отмечен" not in text_at(page, "timeline-caption").lower(), "Could not remove marker")

    require(page.evaluate("window.__qa.calls")==["ready"], "Unexpected native commands on review")
    if log["name"] in GLOBE_CASES:
        check_visibility(page, log)


def check_offline(page, log):
    initial = check_common(page,log)
    for key in METRICS:
        require(not re.search(r"\d", initial[key]), "Invented reading without native data: " + key)
    require(not re.search(r"\d+\s*мс", initial["top"] + initial["locations"]), "Invented offline ping")
    for selector in ("#mark","#range"):
        node = page.locator(selector)
        require(not node.is_visible() or node.is_disabled(), "Offline action allowed: " + selector)


def check_visibility(page, log):
    def paints():
        return page.evaluate("window.__qaGlobe.paint")
    def settled():
        page.wait_for_timeout(240)
        before = paints()
        page.wait_for_timeout(300)
        require(paints()==before, "Scene continues to render when it should be paused")
        return before
    def moving():
        before = paints()
        page.wait_for_function("before => window.__qaGlobe.paint > before + 1", arg=before)
        return paints()

    page.locator("#scene").scroll_into_view_if_needed()
    motion = log["motion"]={}
    motion["reduced"] = settled()
    page.emulate_media(reduced_motion="no-preference")
    animated=log["layout"]["renderer"]=="webgl2"
    motion["normal"] = moving() if animated else settled()
    if animated:
        for i in range(3):
            name=f"animated-{i}"
            request_pose(page, name)
            check_pose(page, log, name)
    # The window owner, not a bespoke tray button or outgoing IPC command,
    # is responsible for sending this signal on minimize and close.
    page.evaluate("window.pulseWindowVisible(false)")
    motion["hidden"] = settled()
    page.evaluate("""() => {window.__qa.cycle("next");window.__qa.cycle("latest")}""")
    motion["hidden_with_samples"] = settled()
    require(motion["hidden"]==motion["hidden_with_samples"], "Hidden scene redrawn by sampling")
    request_pose(page, "restored")
    page.evaluate("window.pulseWindowVisible(true)")
    check_pose(page, log, "restored")
    motion["restored"] = moving() if animated else settled()
    require(motion["restored"]>motion["hidden"], "Scene never restored")
    require("70" in text_at(page,"cpu"), "New data missing after window restore")
    require("20 мс" in text_at(page,"timeline-caption"), "Background result lost on restore")
    motion["batches"]=page.evaluate("window.__qa.batches")
    require([b["second"] for b in motion["batches"]]==[24,54,84,114,144], "Fixture cadence inconsistent")
    check_rows(page, [20,32,28,40,241])
    # Inspect the city histories using real timeline and selection controls.
    # This proves that updates for *all* cities, not just Warsaw, were saved
    # at both timestamps while hidden, not only the most recent row values.
    page.emulate_media(reduced_motion="reduce")
    motion["restored_history"]={}
    for step, values in ((84,[18,31,42,36,213]),(114,[26,16,30,34,237]),(144,[20,32,28,40,241])):
        page.locator("#range").evaluate("""(el,num)=>{el.value=num;el.dispatchEvent(new Event('input'))}""",step)
        motion["restored_history"][step]=check_history(page,values)
    check_rows(page, [20,32,28,40,241])
    require(page.evaluate("window.__qa.calls")==["ready"], "Unexpected outgoing tray command")
    page.emulate_media(reduced_motion="reduce")
    motion["reduced_again"] = settled()


CITIES = [
    ("warsaw", "Варшава", "Польша"),
    ("amsterdam", "Амстердам", "Нидерланды"),
    ("london", "Лондон", "Великобритания"),
    ("stockholm", "Стокгольм", "Швеция"),
    ("singapore", "Сингапур", "Сингапур"),
]


def check_rows(page, values):
    rows=page.locator("#locations button").evaluate_all("""rows=>rows.map(row=>[
        row.dataset.id,row.querySelector('strong')?.innerText.trim(),row.querySelector('small')?.innerText.trim(),
        row.querySelector('b')?.innerText.trim(),row.innerText])""")
    require(len(rows)==5, "Not all five cities visible")
    for row, city, ms in zip(rows,CITIES,values):
        ident,label,country,metric,raw=row
        require(tuple(row[:3])==city, "Wrong city or noisy country column: "+repr(row))
        require(" ".join(raw.split())==" ".join([label,country,metric]), "Redundant text in row: "+raw)
        if isinstance(ms,int):
            require(metric==f"{ms} мс", f"Missing or incorrect RTT for {label}: {metric}")
        elif ms:
            require(metric==ms, f"Unexpected state for {label}: {metric}")
        else:
            require(not re.search(r"\d",metric), f"Invalid RTT became a number: {metric}")
    for selector in ("locations", "top", "ping-status"):
        require(not re.search(r"TCP|ICMP|443|потер|порт|\.invalid", text_at(page,selector),re.I),
                "Transport details leaked into "+selector)
    return rows


def check_history(page,values):
    captions={}
    for (ident,city,country),ms in zip(CITIES,values):
        row=page.locator(f'#locations button[data-id="{ident}"]')
        if row.get_attribute("aria-pressed")!="true": row.press("Enter")
        caption=captions[ident]=text_at(page,"timeline-caption")
        require(city in caption, "History focus did not follow "+city)
        if ms is None:
            require(not re.search(r"\d+\s*мс",caption), "Invalid RTT in history: "+caption)
        else:
            require(re.search(rf"(?<!\d){ms}\s*мс",caption),"Missing city history: "+caption)
    row.press("Enter")
    return captions


def check_protocols(page, log):
    """Negative fixtures reproduce the 0.2.1 all-6ms TCP screenshot."""
    bridge=log["bridge"]
    def batch(variant):
        page.evaluate("""variant => {
            window.__qa.labels=[];
            window.__qa.cycle(variant);
        }""", variant)
        page.wait_for_function("() => window.__qa.labels.length>0")
        info=bridge[variant]=snapshot(page)
        info["status"]=text_at(page,"ping-status")
        info["pins"]=page.evaluate("window.__qa.labels")
        require(not any("TCP" in pin for pin in info["pins"]), "Globe shows TCP")
        return info
    for variant in ["timeout-batch","tcp-equal","tcp-only"]:
        failed=batch(variant)
        require(not re.search(r"\d+\s*мс", " ".join([failed["top"], failed["locations"],
                failed["timeline-caption"], *failed["pins"]])), "Invalid RTT shown: "+variant)
        require(not page.locator("#top strong").count(), "Invalid results ranked: "+variant)
        check_rows(page, ["Нет ответа" if variant=="timeout-batch" else None]*5)
        failed["history"]=check_history(page,[None]*5)
        page.screenshot(path=OUT/(log["name"]+"-"+variant+".png"),full_page=True,animations="disabled")
    errors=batch("errors")
    errors["rows"]=check_rows(page,["Нет адреса","Недоступен","Нет данных","Нет ответа","Нет адреса"])
    require(not page.locator("#top strong").count(), "DNS failures or invalid replies ranked")
    require(not re.search(r"\d+\s*мс"," ".join(errors["pins"])), "Unusable reply on map")
    mixed=batch("mixed")
    require(page.locator("#top strong").all_text_contents()==["Польша","Швеция"],
            "TCP and ICMP rankings were mixed")
    mixed["rows"]=check_rows(page,[21,None,"Недоступен",44,None])
    mixed["history"]=check_history(page,[21,None,None,44,None])
    # Keep one city selected on the globe during two simulated automatic
    # refreshes; no city may remain stale or start its own network job.
    slot=page.locator('#locations button[data-id="singapore"]')
    slot.press("Enter")
    for mode,values in (("next",[26,16,30,34,237]),("latest",[20,32,28,40,241])):
        step=batch(mode)
        require(slot.get_attribute("aria-pressed")=="true", "Auto update cleared selection")
        require(slot.evaluate("el=>el===document.activeElement"), "Auto update lost keyboard focus")
        require(f"Сингапур {values[-1]} мс" in step["timeline-caption"],"Selected city history stale")
        step["rows"]=check_rows(page,values)
        ranking=[CITIES[i][2] for i in sorted(range(5),key=values.__getitem__)[:3]]
        require(page.locator("#top strong").all_text_contents()==ranking,"Stale top 3")
    slot.press("Enter")
    bridge["batches"]=page.evaluate("window.__qa.batches.slice(-7)")
    steps=[b["second"] for b in bridge["batches"]]
    require(all(b-a==30 for a,b in zip(steps,steps[1:])), "Bad simulated refresh interval")
    require(page.evaluate("window.__qa.calls")==["ready"], "Unexpected JS command")


def check_ipc(page, log):
    initial = check_common(page, log)
    cold = log["cold"] = page.evaluate("window.__qa.cold")
    require(cold and not DEMO.search(cold[0]), "Live mode initially labelled as demo")
    require(not any(re.search(r"\d", value) for value in cold[1:8]), "Invented measurements before native data")
    require(not re.search(r"\d\s*мс", cold[-1]), "Invented ping on cold startup")
    sent = page.evaluate("window.__qa.calls")
    require(sent==["ready"], "Unexpected messages during cold start: " + repr(sent))
    require(not DEMO.search(initial["mode"]), "Live view has demo mode active")
    require("41" in initial["cpu"], "Native frame missing in the CPU readout")
    require(not re.search(r"\d", initial["gpu"]), "Unavailable GPU was reported as a number")
    for metric, expected in (("ram","38 %"), ("rx","2 МиБ/с"), ("tx","512 КиБ/с"),
                             ("day","10 ГиБ"), ("month","74 ГиБ")):
        require(" ".join(initial[metric].split())==expected, f"Incorrect {metric} value: {initial[metric]}")
    require(not re.search(r"\d(?:[.,]\d+)?\s*(мс|ms)",initial["top"]+" "+initial["locations"],re.I),
            "Invented ratings or latency before the first probe")
    check_locations(page, log)
    require(page.evaluate("window.__qa.calls")==["ready"], "Location selection started a probe")
    check_rows(page,["—"]*5)
    page.evaluate("() => {window.__qa.ping('running');window.__qa.ping('running')}")
    log["bridge"]={"calls":page.evaluate("window.__qa.calls"), "awaiting":text_at(page, "top"),
                   "running":text_at(page,"ping-status")}
    require(log["bridge"]["calls"]==["ready"], "Received unsolicited JS probe command")
    require(page.locator("#ping-live").get_attribute("data-state")=="running", "Running signal ignored")
    check_rows(page,["—"]*5)
    page.evaluate("window.__qa.ping('ready')")
    page.wait_for_timeout(180)
    after = snapshot(page)
    log["bridge"]["ready"]=after
    require(page.locator("#ping-live").get_attribute("data-state")=="active","Ready signal ignored")
    after["rows"]=check_rows(page,[18,31,"Нет ответа",27,211])
    require(all(str(ms) in after["top"] for ms in (18,27,31)), "Fastest three missing")
    require(after["top"].find("18") < after["top"].find("27") < after["top"].find("31"), "Top three in wrong order")
    require("Лондон" not in after["top"] and "Сингапур" not in after["top"], "Timed-out or slower target in top three")
    require("Нет ответа" in page.locator('#locations button[data-id="london"]').inner_text(),
            "London timeout not marked")
    require("211 мс" in page.locator('#locations button[data-id="singapore"]').inner_text(),
            "Valid Singapore reply not visible")
    require("18 мс" in after["timeline-caption"], "Ping not attached to current history sample")
    page.screenshot(path=OUT/(log["name"]+"-results.png"),full_page=True,animations="disabled")
    page.evaluate("window.__qa.frame(71)")
    page.evaluate("window.__qa.ping('running')")
    check_rows(page,[18,31,"Нет ответа",27,211])
    require(text_at(page,"top")==after["top"], "Previous results vanished during refresh")
    require("82" in text_at(page,"cpu"), "Live sample did not update")
    require("мс" not in text_at(page,"timeline-caption"), "Old ping value reused on unsampled frame")
    page.evaluate("window.__qa.frame(72, {interface:null,storage_ok:false}, {gpu_pct:25,gpu_name:'QA GPU'})")
    log["bridge"]["unavailable"] = {k:text_at(page,k) for k in ("rx","tx","nic","gpu","gpu-name")}
    require(not re.search(r"\d", text_at(page,"rx")+text_at(page,"tx")), "Missing adapter shown with fake speed")
    require("сохран" in text_at(page,"nic").lower(), "Statistics write failure not reported")
    require("25" in text_at(page,"gpu") and "QA GPU" in text_at(page,"gpu-name"), "GPU did not recover")
    # Invalid non-positive RTTs are not measurements. A valid <1ms reply is different.
    for variant in ("invalid","zero-batch"):
        page.evaluate("""variant => {
            window.__qa.frame(59);window.__qa.ping("running");window.__qa.ping("ready",variant)
        }""", variant)
        view = log["bridge"][variant] = snapshot(page)
        latency = " ".join(view[k] for k in ("top","locations","timeline-caption"))
        require(not re.search(r"(?<![\d.,])0\s*мс",latency), "Displayed invalid 0 ms result")
        require("Варшава" not in view["top"], "Non-positive ping ranked")
        if variant == "invalid":
            require("Стокгольм" in view["top"] and "Сингапур" in view["top"], "Positive pings missing")
            require(re.search(r"<\s*1\s*мс",view["top"]), "Sub-millisecond RTT incorrectly rounded")
            slot = page.locator('#locations button[data-id="stockholm"]')
            slot.press("Enter")
            require(re.search(r"<\s*1\s*мс",text_at(page,"timeline-caption")), "Sub-ms history incorrect")
            slot.press("Enter")
        else:
            require(not re.search(r"\d+\s*мс",latency), "Invalid zero batch ranked")

    require(page.evaluate("window.__qa.calls")==["ready"], "Additional probe fired")
    check_protocols(page, log)

    # Fill the bounded native ring buffer without wall-clock waits.
    page.evaluate("() => {for (let i=0; i<905; i++) window.__qa.frame(i%80)}")
    timeline=page.locator("#range")
    require(timeline.get_attribute("max")=="899", "Native history did not cap at 900 readings")
    timeline.press("Home")
    require(text_at(page,"cpu").startswith("16 "), "Earliest retained sample is wrong")
    chart=page.locator("#timeline")
    chart.click(position={"x":30,"y":12})
    log["bridge"]["historical_click"]=int(timeline.input_value())
    require(log["bridge"]["historical_click"]<10, "Pointer jumped to the newest chart instead of the selected history window")
    timeline.press("End")
    require(text_at(page,"cpu").startswith("35 "), "Latest sample not restored after long replay")
    require(page.evaluate("window.__qa.calls")==["ready"], "Replay initiated a probe")

    # WebView may come up before CPU/GPU initialization. Complete the first
    # five-city packet even before the first telemetry frame and ensure that
    # its results survive once, not as stale samples on every following tick.
    page.reload(wait_until="load")
    page.wait_for_function("() => !!document.getElementById('scene')?.dataset.renderer")
    page.evaluate("""() => {
        window.__qa.ping("running");
        window.__qa.ping("ready","complete");
    }""")
    check_rows(page,[18,31,42,36,213])
    require(not re.search(r"\d",text_at(page,"cpu")), "Hardware fabricated before startup")
    page.evaluate("window.__qa.frame(24)")
    log["bridge"]["early_reply"]=check_history(page,[18,31,42,36,213])
    page.evaluate("window.__qa.frame(25)")
    log["bridge"]["after_early_reply"]=check_history(page,[None]*5)
    require(page.evaluate("window.__qa.calls")==["ready"], "Unexpected JS command after reload")


def run(browser, w, h, kind):
    name = f"{kind}-{w}x{h}"
    ctx = browser.new_context(viewport={"width":w, "height":h}, device_scale_factor=1,
                              color_scheme="dark", locale="ru-RU", reduced_motion="reduce",
                              service_workers="block", timezone_id="Europe/Warsaw")
    page = ctx.new_page()
    log = dict(name=name, version=browser.version, assets={}, unexpected_requests=[],
               pageerrors=[], error=[], warning=[])
    attach(page, log)
    if kind=="fallback":
        page.add_init_script("""(() => {
           const orig = HTMLCanvasElement.prototype.getContext;
           HTMLCanvasElement.prototype.getContext = function(t,...rest) {
             return /webgl/i.test(t) ? null : orig.call(this,t,...rest)
           }
        })()""")
    if kind!="offline":
        page.add_init_script(path=ROOT/"qa"/"mock.js")
    if kind=="ipc":
        page.add_init_script("""(() => {
          const proto=CanvasRenderingContext2D.prototype, draw=proto.fillText;
          proto.fillText=function(text,...args) {
            if (this.canvas.parentElement?.id==="scene" && window.__qa?.labels)
              window.__qa.labels.push(text);
            return draw.call(this,text,...args);
          };
        })()""")
    if kind in ("mock","fallback"):
        page.add_init_script(path=ROOT/"qa"/"globe.js")
    try:
        page.goto(ORIGIN, wait_until="load")
        page.evaluate("document.fonts.ready")
        if kind=="ipc":
            page.evaluate("() => {for (let n=0; n<=30; n++) window.__qa.frame(n)}")
        elif kind!="offline":
            page.evaluate("window.__qa.profile()")
        page.wait_for_function("() => !!document.getElementById('scene')?.dataset.renderer")
        page.wait_for_timeout(450)
        page.screenshot(path=OUT/(name+".png"), full_page=True, animations="disabled")
        if kind=="ipc": check_ipc(page, log)
        elif kind=="offline": check_offline(page, log)
        else: check_mock(page, log)
        require(not log["pageerrors"], repr(log["pageerrors"]))
        require(not log["error"], repr(log["error"]))
        require(not log["unexpected_requests"], repr(log["unexpected_requests"]))
        log["status"] = "PASS"
    except Exception as exc:
        log["status"] = "FAIL"
        log["reason"] = str(exc)
    finally:
        log["assets"] = dict(sorted(log["assets"].items()))
        (OUT/(name+".json")).write_text(json.dumps(log, ensure_ascii=False, indent=2), encoding="utf-8")
        ctx.close()
    print(name, log["status"], log.get("reason","")[:350], flush=True)
    return log["status"]=="PASS"


def verify_exe(file):
    """Static integrity only. Never start the executable."""
    data = file.read_bytes()
    offset = int.from_bytes(data[60:64], "little")
    require(data[:2]==b"MZ" and data[offset:offset+6]==b"PE\0\0\x64\x86", "Not an x64 PE binary")
    optional=offset+24
    require(data[optional:optional+2]==b"\x0b\x02" and data[optional+68:optional+70]==b"\x02\x00",
            "Expected PE32+ for the Windows GUI subsystem")
    assets = [p for p in WEB.rglob("*") if p.is_file() and p.suffix in
              {".html",".css",".js",".png",".svg",".woff2",".txt",".json"}]
    missing = [str(p.relative_to(WEB)) for p in assets if p.read_bytes() not in data]
    require(not missing, "Absent or outdated in embedded assets: "+repr(missing))
    require(b"window.__qa" not in data and b".example.invalid" not in data,
            "Test-only fixture found in executable")
    require(b"tray-hide" not in data, "Redundant tray control embedded in executable")
    require(b"ping-run" not in data and b"ping-live" in data,"Wrong auto refresh build")
    print(f"PE x64: {len(assets)} embedded assets verified; SHA256 {hashlib.sha256(data).hexdigest()}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chromium", default=os.environ.get("CHROMIUM"),
                        help="Override Playwright's local Chromium executable")
    parser.add_argument("--case", choices=["mock","offline","ipc","fallback","all"], default="all")
    parser.add_argument("--exe", type=Path, help="Also check x64 PE and embedded web files without executing")
    args = parser.parse_args()
    require((WEB/"index.html").is_file(), f"Missing {WEB/'index.html'}")
    if args.exe:
        verify_exe(args.exe)
    OUT.mkdir(exist_ok=True, parents=True)
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.chromium, headless=True,
            args=["--disable-dev-shm-usage","--disable-background-networking","--enable-unsafe-swiftshader"])
        cases = [(1440,940,"mock"),(980,750,"mock"),(680,560,"mock"),(680,480,"mock"),
                 (1360,870,"ipc"),(1280,820,"fallback"),(1360,870,"offline")]
        results = [run(browser,*case) for case in cases if case[-1]==args.case or args.case=="all"]
        browser.close()
    return 0 if all(results) else 1


if __name__=="__main__":
    raise SystemExit(main())
