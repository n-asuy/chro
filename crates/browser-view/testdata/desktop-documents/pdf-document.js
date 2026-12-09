if (window.top === window) {
  const page = "<!doctype html><html><head><meta charset=\"utf-8\"><style>\nhtml,body{margin:0;height:100%;background:#27272a;color:#aaa;font:12px system-ui}\n#viewport{height:100%;box-sizing:border-box;overflow:auto;text-align:center;padding:20px}\ncanvas{display:block;margin:16px auto;background:white;box-shadow:0 1px 5px #0008;max-width:none}\n#status{position:sticky;top:0;background:#27272a;padding:8px}\n</style></head><body><main id=\"viewport\"><div id=\"status\">PDFを読み込み中…</div></main>\n<script id=\"chro-media-config\" type=\"application/json\">{\"url\":\"http://x/a.pdf?_locale=ja\",\"labels\":{\"error\":\"PDFを読み込めません\",\"pages\":\"{count} ページ\"}}</script><script id=\"chro-media-worker\" type=\"application/json\">@@bundle:json-element-in-json:pdf-worker.js@@</script><script>@@bundle:raw-in-json:pdf.js@@</script></body></html>";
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