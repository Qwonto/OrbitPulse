// Test-only transport. This script is injected by Playwright, never by the app.
(() => {
  const calls = [];
  const targets = [
    ["warsaw","Варшава","Польша",52.23,21.01,18,0],
    ["amsterdam","Амстердам","Нидерланды",52.37,4.90,31,0],
    ["london","Лондон","Великобритания",51.51,-0.13,null,100],
    ["stockholm","Стокгольм","Швеция",59.33,18.07,27,0],
    ["singapore","Сингапур","Сингапур",1.35,103.82,211,0]
  ];
  const batches = [];
  let latest;
  function ping(phase, mode="normal") {
    // A native timer, never a JS request, starts the next batch. During
    // "running" the host retains the previous five readings until completion.
    if (phase === "running" && latest) {
      window.pulseReceive({type:"ping", phase, locations:latest});
      return;
    }
    const locations = targets.map(([id,city,country,lat,lon,ms,loss],i) => {
      let state = ms === null ? "timeout" : "ok";
      let probe_method = "icmp";
      if (mode === "complete") {
        ms = [18,31,42,36,213][i]; loss = 0; state = "ok";
      }
      if (mode === "next") {
        ms = [26,16,30,34,237][i]; loss = 0; state = "ok";
      }
      if (mode === "latest") {
        ms = [20,32,28,40,241][i]; loss = 0; state = "ok";
      }
      if (mode === "pending" || phase === "running") {
        ms = null; loss = null; state = "pending"; probe_method = undefined;
      }
      if (mode === "invalid") {
        ms = [0,null,null,.34,211][i];
        loss = [0,100,null,0,0][i];
        state = ["ok","timeout","unavailable","ok","ok"][i];
      }
      if (mode === "errors") {
        ms = null;
        loss = i === 3 ? 100 : null;
        state = ["dns","unavailable","invalid","timeout","dns"][i];
        if (state === "dns") probe_method = undefined;
      }
      if (mode === "zero-batch") {ms = 0; loss = 0; state = "ok";}
      if (mode === "timeout-batch") {ms = null; loss = 100; state = "timeout";}
      if (mode === "mixed") {
        ms = [21,8,null,44,214][i]; probe_method = ["icmp","tcp",undefined,"icmp","tcp"][i];
        state = i === 2 ? "unavailable" : "ok"; loss = probe_method === "icmp" ? 0 : null;
      }
      if (mode === "tcp-equal") {
        ms = 6; probe_method = "tcp"; loss = null; state = "ok";
      }
      if (mode === "tcp-only") {
        ms = [22,34,41,38,243][i]; probe_method = "tcp"; loss = null; state = "ok";
      }
      return {id,city,country,lat,lon,host:id+".example.invalid",
              median_ms:ms, loss_pct:loss, state, ...(probe_method ? {probe_method} : {})};
    });
    if (phase==="ready") {
      latest=locations;
      if (mode!=="pending") batches.push({second:seq-1,mode,ids:locations.map(x=>x.id)});
    }
    window.pulseReceive({type:"ping", phase, locations});
  }
  const start = Date.now()-84_000;
  let seq = 0;
  const gib = 1024**3, mib = 1024**2;
  function frame(n, traffic={}, hardware={}) {
    window.pulseReceive({type:"frame",frame:{
      ts:start+seq++*1000,
      hardware:{cpu_pct:11+n, gpu_pct:null, gpu_name:null,
                ram_used_bytes:6*gib, ram_total_bytes:16*gib, ...hardware},
      traffic:{interface:"Ethernet QA", rx_bps:2*mib, tx_bps:512*1024,
               day_rx_bytes:8*gib, day_tx_bytes:2*gib,
               month_rx_bytes:42*gib, month_tx_bytes:32*gib, storage_ok:true, ...traffic}
    }});
  }
  function profile() {
    // Test history with two activity spikes and three discrete probe samples.
    // Only local fixtures. There is deliberately no in-app demo route or toggle.
    for (let i=0; i<=84; i++) {
      const peak = Math.exp(-(((i-54)/4)**2)) + .33*Math.exp(-(((i-19)/6)**2));
      const smooth = Math.sin(i/5.5) + .42*Math.cos(i/2.1);
      frame(18+smooth*8+32*peak,{
        interface:"Wi-Fi",rx_bps:mib*(3.25+1.1*smooth+6.6*peak),
        tx_bps:mib*(.6+.26*Math.cos(i/4)+.85*peak),
        day_rx_bytes:(4.82+i*.008)*gib,day_tx_bytes:.58*gib,
        month_rx_bytes:(78.4+i*.011)*gib,month_tx_bytes:8.1*gib
      },{
        gpu_pct:51+13*Math.cos(i/6)+21*peak+4*Math.sin(i/2.5),gpu_name:"NVIDIA GeForce RTX 4070",
        ram_used_bytes:(11.1+.75*Math.sin(i/13)+2*peak)*gib,ram_total_bytes:32*gib
      });
      if ([22,52,82].includes(i)) ping("running");
      if ([24,54,84].includes(i)) ping("ready",["latest","next","complete"][(i-24)/30]);
    }
  }
  // Advance the local fixture clock, not the user's wall clock. 30 frame
  // events at one second spacing and one atomic five-city refresh.
  function cycle(mode) {
    for(let i=0;i<30;i++) {
      frame(30+i);
      if (i===27) ping("running");
    }
    ping("ready",mode);
  }
  window.__qa={calls,ping,frame,profile,cycle,batches};
  window.ipc = {
    postMessage(raw) {
      calls.push(raw);
      if (raw === "ready") {
        window.__qa.cold = ["mode","cpu","ram","gpu","rx","tx","day","month","top"]
          .map(id => document.getElementById(id)?.innerText.trim());
        ping("ready","pending");
      } else {
        throw new Error("Unrecognised native command: "+raw);
      }
    }
  };
})();
