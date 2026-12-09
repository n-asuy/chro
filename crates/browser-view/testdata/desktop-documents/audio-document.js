if (window.top === window) {
  const page = "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"color-scheme\" content=\"dark light\"><style>\nhtml,body{margin:0;width:100%;height:100%;overflow:hidden;background:#121317;color:#9ca3af;font:12px -apple-system,sans-serif}\n#player{box-sizing:border-box;height:100%;padding:32px;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:24px}\n#icon{width:48px;height:48px}\n#media{width:100%;max-width:576px}\n#status[data-error=\"true\"]{color:#ef4444}\n</style></head><body><div id=\"player\"><svg id=\"icon\" viewBox=\"0 0 24 24\" aria-hidden=\"true\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M2 10v3M6 6v11M10 3v18M14 8v7M18 5v13M22 10v3\"/></svg><div id=\"status\"></div><audio id=\"media\" src=\"http://x/a.mp3\" controls preload=\"metadata\"></audio></div><script>\nconst media=document.getElementById('media');\nconst status=document.getElementById('status');\nconst pad=(value)=>String(value).padStart(2,'0');\nconst format=(seconds)=>{const total=Math.round(seconds);const h=Math.floor(total/3600);const m=Math.floor((total%3600)/60);const s=pad(total%60);return h>0?`${h}:${pad(m)}:${s}`:`${m}:${s}`;};\nmedia.addEventListener('loadedmetadata',()=>{if(Number.isFinite(media.duration))status.textContent=format(media.duration);});\nmedia.addEventListener('error',()=>{status.dataset.error='true';status.textContent='Failed to load audio';});\n</script></body></html>";
  document.addEventListener('DOMContentLoaded', () => {
    for (const media of document.querySelectorAll('video, audio')) {
      media.pause();
      media.remove();
    }
    const next = new DOMParser().parseFromString(page, 'text/html').documentElement;
    document.documentElement.replaceWith(document.adoptNode(next));
    for (const script of document.querySelectorAll('script')) {
      if (script.type === 'application/json') continue;
      const running = document.createElement('script');
      running.textContent = script.textContent;
      script.replaceWith(running);
    }
  }, { once: true });
}