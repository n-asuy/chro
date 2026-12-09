if (window.top === window) {
  const page = "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"color-scheme\" content=\"dark light\"><style>\nhtml,body{margin:0;width:100%;height:100%;overflow:hidden;background:#121317;color:#9ca3af;font-family:-apple-system,sans-serif}\n#viewport{position:absolute;inset:0;display:flex;align-items:center;justify-content:center;overflow:auto;padding:24px;box-sizing:border-box}\n#status{position:absolute;inset:0;display:flex;align-items:center;justify-content:center;pointer-events:none;z-index:1}\n#status[hidden]{display:none}\n#media{display:block;min-width:0;min-height:0;width:auto;height:auto;max-width:100%;max-height:100%;border:0;object-fit:contain;transform-origin:center center;transition:transform 200ms cubic-bezier(.4,0,.2,1)}\n</style></head><body><div id=\"status\">Loading video…</div><div id=\"viewport\"><video id=\"media\" src=\"http://x/a.mp4\" controls playsinline preload=\"metadata\"></video></div><script>\nwindow.chroSetTransform=function(scale,rotation){const media=document.getElementById('media');if(!media)return;media.style.maxWidth=(scale*100)+'%';media.style.maxHeight=(scale*100)+'%';media.style.transform='rotate('+rotation+'deg)';};\nconst media=document.getElementById('media'),status=document.getElementById('status');\nmedia.style.visibility='hidden';\nmedia.addEventListener('loadedmetadata',function(){media.style.width=media.videoWidth+'px';media.style.height=media.videoHeight+'px';media.style.visibility='visible';status.hidden=true;window.ipc?.postMessage(JSON.stringify({type:'chro:media-metadata',width:media.videoWidth,height:media.videoHeight}));});\nmedia.addEventListener('error',function(){media.style.display='none';status.hidden=false;status.textContent=\"Failed to load video\";});\n\n</script></body></html>";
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