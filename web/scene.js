/*
 * Orbit Pulse · local cartography and visual layer.
 * No location inference, network requests or simulated measurements here.
 * Geography: Natural Earth via world-atlas; see vendor/THIRD_PARTY.txt.
 */
import * as THREE from './vendor/three.module.min.js';
import rings from './vendor/land.js';

const rad = Math.PI / 180;
const tau = Math.PI * 2;
const home = { lon: 46, lat: 31 };
const codes = { warsaw: 'WAW', stockholm: 'STO', london: 'LON', amsterdam: 'AMS', singapore: 'SIN' };
const clamp = (x, a, b) => Math.max(a, Math.min(b, x));
const wrap = a => ((a + 540) % 360 + 360) % 360 - 180;
const gsap = globalThis.gsap;

function landMask() {
  const c = document.createElement('canvas');
  c.width = 2048;
  c.height = 1024;
  const ctx = c.getContext('2d');
  ctx.fillStyle = '#000';
  ctx.fillRect(0, 0, c.width, c.height);
  ctx.fillStyle = '#fff';
  // Centidegrees to equirectangular texture, with holes cut by winding parity.
  const contour = new Path2D();
  for (const ring of rings) {
    // Natural Earth joins land across ±180°. Unwrap polygons before rasterizing,
    // then repeat at the seam instead of drawing a stripe across the Arctic.
    const path = new Path2D();
    let previous = ring[0], left = 0, right = c.width, first, last;
    for (let i = 0; i < ring.length; i += 2) {
      let lon = ring[i];
      while (lon - previous > 18000) lon -= 36000;
      while (previous - lon > 18000) lon += 36000;
      previous = lon;
      const x = (lon + 18000) * c.width / 36000;
      const y = (9000 - ring[i + 1]) * c.height / 18000;
      if (i === 0) { first = x; path.moveTo(x, y); } else path.lineTo(x, y);
      last = x; left = Math.min(left,x); right = Math.max(right,x);
    }
    // A once-around winding here encloses the South Pole.
    if (Math.abs(last-first) > c.width/2) {
      path.lineTo(last,c.height); path.lineTo(first,c.height);
    }
    path.closePath();
    contour.addPath(path);
    if (left < 0) contour.addPath(path, new DOMMatrix().translate(c.width,0));
    if (right > c.width) contour.addPath(path, new DOMMatrix().translate(-c.width,0));
  }
  ctx.fill(contour, 'evenodd');
  return c;
}

// Keep the sphere, the atlas and every pin in precisely the same projection.
// The only motion in the material is in reflected light, never in the mesh.
const vertex = `
  varying vec3 vSurface, vView;
  void main() {
    vSurface = position;
    vView = normalMatrix * normal;
    gl_Position = projectionMatrix * modelViewMatrix * vec4(position,1.);
  }`;

const fragment = `
  varying vec3 vSurface, vView;
  uniform sampler2D bathymetry;
  uniform float t;

  // A virtual photo studio, sampled along the reflected view direction.
  // The key above and two narrow strip lights roll around the globe.
  float strip(float x, float width) {
    float q = x / (width + min(.03,.5*fwidth(x)));
    return 1. / (1. + q*q);
  }
  vec3 studio(vec3 d, float blur) {
    float h = d.y - .26*d.x + .14*d.z;
    float x = d.x + .21*d.z;
    vec3 steel = vec3(.80,.89,1.);
    vec3 ivory = vec3(1.,.959,.887);
    vec3 light = steel * (.018 + .18*smoothstep(.15,.82,-h));
    light += ivory * (1.17*strip(h-.74,.12+blur) + .7*strip(h-.36,.012+blur));
    light *= 1.-.82*strip(h-.48,.033+blur);
    light *= 1.-.84*strip(h+.28,.063+blur);
    light += steel * (.63*strip(h+.52,.034+blur));
    light += ivory * (1.2*strip(x-.86,.022+blur));
    light += steel * (1.62*strip(x+.84,.058+blur));
    light += steel * (.44*strip(x+.67,.016+blur));
    // Warm bounce from the indicator strip at the bottom of the instrument.
    light += vec3(1.,.26,.092) * (1.-smoothstep(-.44,.04,d.z)) * strip(h+.28,.10+blur);
    return light;
  }

  void main() {
    vec3 pos = normalize(vSurface);
    vec3 n = normalize(vView);
    float nz = clamp(n.z,0.,1.);
    vec2 uv = vec2(atan(pos.x,pos.z)*.15915494309+.5,
                   asin(clamp(pos.y,-1.,1.))*.31830988618+.5);
    vec2 du = dFdx(uv), dv = dFdy(uv);
    du.x -= round(du.x);
    dv.x -= round(dv.x);
    float land = textureGrad(bathymetry, uv, du, dv).r;
    // The antialiased edge doubles as the engraving mask in one lookup.
    float seam = 4.*land*(1.-land);

    // Shallow variations in polish move the softboxes, fading away towards
    // the limb. They never alter coastline UVs, the outline or marker depth.
    vec3 wave = vec3(sin(4.5*pos.z-2.8*pos.y+.28*t),
                     sin(5.1*pos.x+2.2*pos.z-.23*t),
                     cos(3.9*pos.y+2.7*pos.x+.17*t));
    vec3 polished = normalize(n + .045*nz*wave);
    vec3 reflected = reflect(vec3(0.,0.,-1.),polished);
    float rim = pow(1.-nz,4.);
    vec3 silver = vec3(.945,.944,.926);
    vec3 graphite = vec3(.066,.081,.104);
    vec3 fresnel = mix(mix(graphite,silver,land),vec3(1.),rim);
    vec3 radiance = studio(reflected, .01+.024*land) * fresnel;
    radiance += (.005+.044*land) * (.66+.34*n.y);
    radiance += vec3(1.,.93,.84) * pow(1.-nz,10.) * .84;

    // Filmic shoulder and display conversion before the atlas engraving.
    vec3 linear = radiance * (2.51*radiance + .03) /
                  (radiance * (2.43*radiance + .59) + .14);
    vec3 color = pow(clamp(linear,0.,1.), vec3(.454545));
    vec2 cell = uv * vec2(24.,12.);
    vec2 dist = abs(fract(cell-.5)-.5) / max(fwidth(cell),vec2(.0001));
    float graticule = (1.-smoothstep(.2,.8,min(dist.x,dist.y))) * smoothstep(.18,.62,nz);
    color = mix(color, mix(vec3(.79,.83,.88),vec3(.11,.12,.15),land), .18*graticule);
    vec3 edge = mix(vec3(.048,.056,.07), vec3(.99,.97,.94), smoothstep(.20,.80,land));
    color = mix(color, edge, .45*seam*smoothstep(.08,.42,nz));
    gl_FragColor = vec4(color,1.);
  }`;

function createGlobe(canvas, mask) {
  const opts = { alpha: true, antialias: true, premultipliedAlpha: true, powerPreference: 'low-power' };
  const context = canvas.getContext('webgl2', opts);
  if (!context) return null;
  const renderer = new THREE.WebGLRenderer({ canvas, context, ...opts });
  renderer.setClearColor(0, 0);
  const scene = new THREE.Scene();
  const camera = new THREE.OrthographicCamera(-1, 1, 1, -1, .1, 10);
  camera.position.z = 3;
  const texture = new THREE.CanvasTexture(mask);
  texture.wrapS = THREE.RepeatWrapping;
  texture.magFilter = THREE.LinearFilter;
  texture.minFilter = THREE.LinearMipmapLinearFilter;
  const material = new THREE.ShaderMaterial({
    uniforms: { t: { value: 0 }, bathymetry: { value: texture } },
    vertexShader: vertex, fragmentShader: fragment,
  });
  const sphere = new THREE.Mesh(new THREE.SphereGeometry(1, 128, 88), material);
  scene.add(sphere);
  return {
    resize(w, h, r, dpr) {
      renderer.setPixelRatio(dpr);
      renderer.setSize(w, h, false);
      camera.left = -w / (2 * r); camera.right = -camera.left;
      camera.top = h / (2 * r); camera.bottom = -camera.top;
      camera.updateProjectionMatrix();
    },
    draw(lon, lat, time) {
      sphere.rotation.set(lat, -lon, 0, 'XYZ');
      material.uniforms.t.value = time;
      renderer.render(scene, camera);
    },
    dispose() {
      texture.dispose(); sphere.geometry.dispose(); material.dispose();
      renderer.dispose();
    },
  };
}

// A static, true orthographic version for WebView2 hosts without WebGL2.
// Rendered only on resize or deliberate rotation, never in a background loop.
function cpuGlobe(mask) {
  const tex = mask.getContext('2d').getImageData(0, 0, mask.width, mask.height).data;
  const earth = document.createElement('canvas');
  const g = earth.getContext('2d');
  let previous;
  return (ctx, r, lon, lat) => {
    const size = clamp(Math.ceil(r * 2), 128, 440);
    const key = [size, lon.toFixed(3), lat.toFixed(3)].join('/');
    if (previous !== key) {
      previous = key;
      earth.width = earth.height = size;
      const pixels = g.createImageData(size, size), d = pixels.data;
      const c = Math.cos(lat), s = Math.sin(lat);
      for (let yi = 0; yi < size; yi++) {
        const y = 1 - 2 * (yi + .5) / size;
        for (let xi = 0; xi < size; xi++) {
          const x = 2 * (xi + .5) / size - 1;
          const sq = 1 - x*x - y*y;
          if (sq < 0) continue;
          const z = Math.sqrt(sq);
          const u = (1.5 + (Math.atan2(x, z*c - y*s) + lon) / tau) % 1;
          const v = .5 - Math.asin(clamp(y*c + z*s,-1,1)) / Math.PI;
          const p = ((v*(mask.height-1)|0) * mask.width + (u * mask.width | 0)) * 4;
          const land = tex[p] / 255;
          // A static softbox reflection for non-accelerated WebView hosts.
          const h = (2*y-.52*x)*z + .14*(2*sq-1);
          const uLight = 2*x*z + .21*(2*sq-1);
          const key = 1/(1+((h-.74)*6)**2);
          const strip = 1/(1+((h-.36)*19)**2) + 1/(1+((h+.52)*13)**2);
          const side = 1/(1+((uLight-.86)*16)**2) + 1/(1+((uLight+.84)*10)**2);
          const rim = (1-z)**5 * 200;
          const shade = (89*key + 61*strip + 85*side + 27*Math.max(0,-h)) * (1+.42*land);
          const copper = 115*Math.max(0,1-z*2)/(1+((h+.28)*7)**2);
          const i = (yi*size + xi)*4;
          const value = 17 + 106*land + shade + rim;
          d[i] = value + copper;
          d[i+1] = value + 3 + copper*.45;
          d[i+2] = value + 10*(1-land) + copper*.14;
          // The outer 1.25 pixels fade analytically instead of stair-stepping.
          d[i+3] = 255 * Math.min(1,sq*size*.2);
        }
      }
      g.putImageData(pixels, 0, 0);
    }
    ctx.drawImage(earth, -r,-r,r*2,r*2);
  };
}

// The dial is a fixed instrument scale, not a network route. The atmosphere
// and engraved tick marks sit behind the foreground metal in a separate layer.
function drawDial(ctx, r) {
  const size = r * 1.17;
  const glow = ctx.createRadialGradient(-r*.08,-r*.12,r*.66,0,0,r*1.22);
  glow.addColorStop(0,'#e1e3e322');
  glow.addColorStop(.64,'#ddd7c810');
  glow.addColorStop(1,'#d7e4f000');
  ctx.fillStyle = glow;
  ctx.fillRect(-r*1.4,-r*1.4,r*2.8,r*2.8);
  ctx.strokeStyle = '#d7e1e837';
  ctx.lineWidth = .85;
  ctx.beginPath(); ctx.arc(0,0,size,0,tau); ctx.stroke();
  ctx.beginPath();
  for (let i=0; i<120; i++) {
    const x = Math.cos(i*tau/120), y = Math.sin(i*tau/120);
    const outer = size + (i % 10 ? 3 : 7);
    ctx.moveTo(x*(size+1),y*(size+1)); ctx.lineTo(x*outer,y*outer);
  }
  ctx.stroke();
}

// Orthographic projection shared by WebGL and the static CPU fallback.
// A unit sphere needs only a hemisphere test; light cannot move the pins.
function markerPoints(locations, r, lon, lat) {
  const c = Math.cos(lat), s = Math.sin(lat);
  const visible = [];
  for (const node of locations) {
    const a = node.lat * rad, b = node.lon * rad - lon;
    const cos = Math.cos(a), sin = Math.sin(a);
    const z = Math.cos(b)*cos;
    if (c*z + s*sin <= .02) continue;
    visible.push({
      node,
      x: r * Math.sin(b)*cos,
      y: r * (s*z - c*sin)
    });
  }
  return visible;
}

function drawMarkers(ctx, visible, focus, w, h, r) {
  const labels = w >= 390, short = w < 550;
  const margin = short ? 8 : 10;
  for (const p of visible) {
    const {node, x, y} = p;
    const measured = Number.isFinite(node.median_ms) && node.median_ms > 0;
    const active = focus === node.id;
    const side = (node.id === 'london' || node.id === 'amsterdam') ? -1 :
      (codes[node.id] ? 1 : Math.sign(x) || 1);
    if (labels || active) {
      const anchor = w/2 - margin;
      // Ordered lanes avoid crossed labels in the default European view.
      const offset = { stockholm: -.75, warsaw: -.26, amsterdam: -.05, london: -.57, singapore: .69 }[node.id];
      const ey = clamp((offset ?? y/r) * r, -h*.41, h*.41);
      const n = active ? node.city : (codes[node.id] || node.city?.slice(0, 3) || '');
      const reading = measured ? (node.median_ms<1 ? '<1' : Math.round(node.median_ms)) + ' мс' : '—';
      const suffix = !short || active || !measured ? '  ' + reading : '';
      const caption = n + suffix;
      ctx.font = (active?'600 ':'500 ') + (short?'11px':'12px') + ' "Segoe UI", Arial, sans-serif';
      const box = ctx.measureText(caption).width + 16;
      const endX = (anchor - box) * side;
      const lead = Math.min(42, Math.max(12, Math.abs(endX-x)*.24));
      ctx.beginPath(); ctx.moveTo(x, y);
      ctx.lineTo(x+lead*side,ey); ctx.lineTo(endX,ey);
      ctx.lineWidth = active ? 2.6 : 2;
      ctx.strokeStyle = '#0b0d0f9f'; ctx.stroke();
      ctx.lineWidth = active ? 1.4 : 1;
      ctx.strokeStyle = active ? '#ffa376' : '#faf7eded'; ctx.stroke();
      const left = side > 0 ? anchor-box : -anchor;
      ctx.fillStyle = active ? '#ffe4d5' : '#141619ef';
      ctx.beginPath();
      ctx.roundRect(left,ey-12,box,24,7); ctx.fill();
      ctx.strokeStyle = active ? '#fff7ed' : '#f5f2e65c';
      ctx.lineWidth = .8; ctx.stroke();
      ctx.textAlign = 'left'; ctx.textBaseline = 'middle';
      ctx.fillStyle = active ? '#1b1715' : '#faf7ed';
      ctx.fillText(caption,left+8,ey+.4);
      p.label = { x: left, y: ey, width: box };
    }
  }
  // Pinheads are above every leader line, including their neighbours'.
  for (const {node,x,y} of visible) {
    const active = focus === node.id;
    const measured = Number.isFinite(node.median_ms) && node.median_ms > 0;
    const unavailable = node.state === 'timeout' || node.state === 'unavailable';
    const color = unavailable ? '#bebbb5' : measured ? '#ff8659' : '#faf7ed';
    const size = active ? 3.8 : 2.8;
    ctx.save(); ctx.translate(x, y);
    ctx.lineWidth = 1;
    ctx.strokeStyle = '#faf7ed';
    ctx.fillStyle = '#121416';
    ctx.beginPath(); ctx.arc(0, 0, size+1.9, 0, tau); ctx.fill(); ctx.stroke();
    ctx.fillStyle = color;
    ctx.beginPath(); ctx.arc(0,0,size,0,tau); ctx.fill();
    ctx.restore();
  }
}

function layer(container) {
  const canvas = document.createElement('canvas');
  canvas.setAttribute('aria-hidden', 'true');
  Object.assign(canvas.style, {
    display: 'block', position: 'absolute', inset: '0',
    width: '100%', height: '100%', pointerEvents: 'none',
  });
  container.append(canvas);
  return canvas;
}

/**
 * Draw an offline Three.js globe inside a positioned container.
 * Locations come from the Rust sampler, never from an inferred origin.
 * setVisibility(false) suspends paints even when WebView2 stays "visible".
 * setMotion(false) only suppresses animation, not interactive redraws.
 * No operation on this synchronous controller can start a network probe.
 */
export function initScene(container) {
  if (!container) return {setVisibility(){}, setMotion(){}, setLocations(){}, setFocus(){}, dispose(){}};
  const mask = landMask();
  const media = matchMedia('(prefers-reduced-motion: reduce)');
  const originalPosition = container.style.position;
  if (getComputedStyle(container).position === 'static') container.style.position = 'relative';
  const base = layer(container), meshCanvas = layer(container), overlay = layer(container);
  const baseCtx = base.getContext('2d'), ctx = overlay.getContext('2d');
  let globe;
  try { globe = createGlobe(meshCanvas, mask); } catch { globe = null; }
  let fallback = globe ? null : cpuGlobe(mask);
  let w=1, h=1, r=1, dpr=1, time=0, last=0, dialDirty=true;
  let locations=[], points=[], focus=null, hover=null;
  let live=true, visible=true, hostVisible=true, allowMotion=true;
  let motion=!media.matches, raf=0, timer=0, dirty=true, drag=null, tween=null;
  let lastLon, lastLat;
  function canPaint() {
    return live && visible && hostVisible && !document.hidden;
  }
  const pose = { ...home };
  const cleanup = [];
  const listen = (target, key, handler) => {
    target.addEventListener(key,handler);
    cleanup.push(() => target.removeEventListener(key,handler));
  };
  Object.assign(overlay.style,{ pointerEvents:'auto', touchAction:'pan-y', cursor:'grab' });
  container.dataset.renderer = globe ? 'webgl2' : 'canvas2d';

  function paint() {
    const a = pose.lon * rad, b = pose.lat * rad;
    // The map stays registered under the cursor. Only reflected light moves
    // while idle; pin text, lines and positions can all remain cached.
    if (dirty || lastLon!==a || lastLat!==b) {
      ctx.setTransform(dpr,0,0,dpr,0,0);
      ctx.clearRect(0,0,w,h);
      ctx.translate(w/2,h/2);
      points = markerPoints(locations,r,a,b);
      drawMarkers(ctx,points,hover || focus,w,h,r);
      lastLon=a; lastLat=b;
    }
    // Keep the decorative scale cached while the WebGL mesh rotates.
    if (dialDirty || !globe) {
      baseCtx.setTransform(dpr,0,0,dpr,0,0);
      baseCtx.clearRect(0,0,w,h);
      baseCtx.translate(w/2,h/2);
      drawDial(baseCtx,r);
      dialDirty=false;
    }
    if (globe) globe.draw(a,b,time); else fallback(baseCtx,r,a,b);
    dirty=false;
  }

  function tick(now) {
    raf=0;
    if (!canPaint()) { last=0; return; }
    // Only animate the specular reflection at rest (up to 12 fps). GSAP
    // requests its own frames while rotating to a city, capped at 30 fps.
    const animate = motion && !!globe;
    const interval = 1000/(tween ? 30 : 12);
    if (dirty || !last || (animate && now-last >= interval-1)) {
      if (animate && last) time += Math.min(.18, (now-last)/1000);
      last=now; paint();
    }
    if (animate && !tween && !drag) {
      timer=setTimeout(request, Math.max(0, interval-(performance.now()-last)-4));
    }
  }
  function request() {
    clearTimeout(timer); timer=0;
    if (canPaint() && !raf) raf = requestAnimationFrame(tick);
  }
  function invalidate() { dirty = true; request(); }
  function size() {
    w=container.clientWidth; h=container.clientHeight;
    if (w < 2 || h < 2) { w=1; h=1; return; }
    // Give text a separate budget from the continuously shaded surface.
    dpr = Math.min(1.7,devicePixelRatio || 1,Math.sqrt(900000/(w*h)));
    const meshDpr = Math.min(dpr,1.4,Math.sqrt(480000/(w*h)));
    r = Math.min(w*.392,h*.397);
    for(const canvas of [base,overlay]) {
      canvas.width=Math.round(w*dpr); canvas.height=Math.round(h*dpr);
    }
    dialDirty=true;
    globe?.resize(w,h,r,meshDpr);
    invalidate();
  }
  function visibility() {
    if (!canPaint()) {
      tween?.pause();
      clearTimeout(timer); timer=0; cancelAnimationFrame(raf); raf=0; last=0; return;
    }
    if (motion) tween?.resume();
    invalidate();
  }
  function setVisibility(value) {
    hostVisible=!!value;
    visibility();
  }
  function setMotion(value) {
    allowMotion=!!value;
    motion=allowMotion && !media.matches;
    if (!motion && tween) {
      tween.progress(1).kill();
      tween=null;
    }
    invalidate();
  }
  function setFocus(id) {
    const node=locations.find(n=>n.id===id);
    focus=node?.id || null;
    if (drag?.moved) return;
    const target = node ? {lon:node.lon,lat:clamp(node.lat-7,-65,65)} : home;
    const lon = pose.lon + wrap(target.lon-pose.lon);
    tween?.kill(); tween=null;
    if (motion && globe && gsap && canPaint() && (pose.lon!==lon || pose.lat!==target.lat)) {
      tween=gsap.to(pose,{
        lon, lat:target.lat, duration:.85, ease:'power3.out',
        onUpdate:request, onComplete:()=>{tween=null; invalidate();}
      });
    } else { pose.lon=lon; pose.lat=target.lat; invalidate(); }
  }
  // Only direct map interactions notify the host; a programmatic setFocus()
  // never emits a second event. The list and the canvas share one selection.
  function choose(id) {
    const next = id || null;
    setFocus(next);
    container.dispatchEvent(new CustomEvent('orbit-focus', {
      bubbles: true, detail: { id: next }
    }));
  }
  function setLocations(nodes) {
    locations = Array.isArray(nodes) ? nodes.filter(n=> n && Number.isFinite(n.lat) &&
      Number.isFinite(n.lon) && Math.abs(n.lat)<=90 && Math.abs(n.lon)<=180) : [];
    if (!locations.some(n=>n.id===focus)) focus=null;
    invalidate();
  }
  function pointer(e) {
    const rect=overlay.getBoundingClientRect();
    const x=(e.clientX-rect.left)*w/rect.width-w/2;
    const y=(e.clientY-rect.top)*h/rect.height-h/2;
    const label=points.find(p=>p.label && x>=p.label.x && x<=p.label.x+p.label.width && Math.abs(y-p.label.y)<12);
    if (label) return label.node;
    // The London/Amsterdam pins can be closer than a touch target.
    // Choose the closest matched pin, not the first one in the list.
    let nearest, best=10;
    for (const p of points) {
      const distance = Math.hypot(p.x-x,p.y-y);
      if (distance<best) { best=distance; nearest=p.node; }
    }
    return nearest;
  }
  listen(overlay,'pointerdown',e=>{
    if (e.button!==0) return;
    tween?.kill(); tween=null;
    drag={id:e.pointerId,x:e.clientX,y:e.clientY,lon:pose.lon,lat:pose.lat,moved:false};
    overlay.setPointerCapture(e.pointerId);
    overlay.style.cursor='grabbing';
  });
  listen(overlay,'pointermove',e=>{
    if (drag && drag.id===e.pointerId) {
      const dx=e.clientX-drag.x,dy=e.clientY-drag.y;
      if (Math.hypot(dx,dy)>3) drag.moved=true;
      if (!drag.moved) return;
      if (focus !== null) choose(null);
      hover=null;
      pose.lon=wrap(drag.lon-dx/Math.max(1,r)*57);
      pose.lat=clamp(drag.lat+dy/Math.max(1,r)*57,-68,68);
      invalidate(); return;
    }
    const node=pointer(e);
    if (hover!==(node?.id || null)) {
      hover=node?.id || null;
      overlay.style.cursor=node?'pointer':'grab';
      overlay.title=node?.city || '';
      invalidate();
    }
  });
  function release(e) {
    if(!drag || drag.id!==e.pointerId) return;
    if(e.type==='pointerup' && !drag.moved) {
      const node=pointer(e);
      choose(node?.id===focus?null:node?.id);
    }
    drag=null; overlay.style.cursor='grab';
    invalidate();
  }
  listen(overlay,'pointerup',release);
  listen(overlay,'pointercancel',release);
  listen(overlay,'lostpointercapture',release);
  listen(overlay,'pointerleave',()=>{hover=null; invalidate();});
  listen(overlay,'dblclick',()=>choose(null));
  listen(media,'change',()=>setMotion(allowMotion));
  listen(document,'visibilitychange',visibility);
  listen(meshCanvas,'webglcontextlost',event=>{
    event.preventDefault();
    tween?.progress(1);
    globe?.dispose(); globe=null;
    fallback=cpuGlobe(mask);
    container.dataset.renderer='canvas2d';
    invalidate();
  });
  const resizeObserver=new ResizeObserver(size);
  const observer=new IntersectionObserver(entries=>{
    visible=entries[0]?.isIntersecting ?? true; visibility();
  });
  resizeObserver.observe(container);
  observer.observe(container);
  size();
  return {
    setVisibility, setMotion, setLocations, setFocus,
    dispose() {
      if (!live) return;
      live=false;
      clearTimeout(timer); cancelAnimationFrame(raf);
      tween?.kill(); tween=null;
      resizeObserver.disconnect(); observer.disconnect();
      cleanup.forEach(fn=>fn());
      globe?.dispose(); globe=null; fallback=null;
      base.remove(); meshCanvas.remove(); overlay.remove();
      container.style.position=originalPosition;
      delete container.dataset.renderer;
    },
  };
}
