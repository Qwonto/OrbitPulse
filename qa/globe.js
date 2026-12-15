// Playwright probe only. Capture the actual Earth layer immediately after drawing;
// no persistent WebGL backbuffer, production shader or renderer settings changed.
(() => {
  const qa = window.__qaGlobe = {paint:0, request:"home", poses:[]};
  function capture(layer, gl) {
    const canvas=layer.canvas;
    if (canvas.parentElement?.id !== "scene") return;
    qa.paint++;
    const w=canvas.width, h=canvas.height;
    if (!qa.request || Math.min(w,h)<100) return;
    const {width:cssWidth,height:cssHeight}=canvas.getBoundingClientRect();
    if (Math.min(cssWidth,cssHeight)<100) return;
    const frame = gl ? new Uint8Array(w*h*4) : layer.getImageData(0,0,w,h).data;
    if (gl) layer.readPixels(0,0,w,h,layer.RGBA,layer.UNSIGNED_BYTE,frame);
    // The fallback dial, gradient and ticks are below half alpha. Pins and
    // their callouts use a different canvas in both renderers.
    let count=0,x0=w,y0=h,x1=-1,y1=-1,inside2=0,outside2=Infinity,hash=2166136261;
    const sx=cssWidth/w, sy=cssHeight/h;
    for(let y=0;y<h;y++) {
      const dy2=((y+.5-h/2)*sy)**2;
      for (let x=0;x<w;x++) {
        const i=(y*w+x)*4, d2=((x+.5-w/2)*sx)**2+dy2;
        if (frame[i+3]>=128) {
          ++count;
          x0=Math.min(x0,x); x1=Math.max(x1,x);
          y0=Math.min(y0,y); y1=Math.max(y1,y);
          inside2=Math.max(inside2,d2);
          hash=Math.imul(hash^frame[i],16777619)>>>0;
        } else outside2=Math.min(outside2,d2);
      }
    }
    const radius=Math.sqrt(count*sx*sy/Math.PI);
    qa.poses.push({pose:qa.request,renderer:gl?"webgl2":"canvas2d",paint:qa.paint,
      width:(x1-x0+1)*sx,height:(y1-y0+1)*sy,screen:[cssWidth,cssHeight],radius,hash,
      error:Math.max(Math.sqrt(inside2)-radius,radius-Math.sqrt(outside2))});
    qa.request=null;
  }
  const intercept=(proto,method,gl) => {
    const draw=proto[method];
    proto[method]=function(...args) {
      const result=draw.apply(this,args);
      capture(this,gl);
      return result;
    };
  };
  for (const name of ["drawArrays","drawElements","drawArraysInstanced","drawElementsInstanced"])
    intercept(WebGL2RenderingContext.prototype,name,true);
  intercept(CanvasRenderingContext2D.prototype,"drawImage",false);
})();
