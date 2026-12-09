import { getDocument, GlobalWorkerOptions } from 'pdfjs-dist';

const config = JSON.parse(document.getElementById('chro-media-config')!.textContent!);
const worker = document.getElementById('chro-media-worker')!.textContent!;
GlobalWorkerOptions.workerSrc = URL.createObjectURL(new Blob([JSON.parse(worker)], { type: 'application/javascript' }));
const viewport = document.getElementById('viewport')!;
const status = document.getElementById('status')!;
const pages: Array<{ page: any; canvas: HTMLCanvasElement; task?: any }> = [];
let scale = 1, rotation = 0, generation = 0;
const send = (message: Record<string, unknown>) => window.ipc?.postMessage(JSON.stringify(message));
const render = async () => {
  const current = ++generation;
  for (const item of pages) item.task?.cancel();
  for (const item of pages) {
    const bounds = item.page.getViewport({ scale, rotation });
    const ratio = window.devicePixelRatio || 1;
    item.canvas.width = Math.ceil(bounds.width * ratio);
    item.canvas.height = Math.ceil(bounds.height * ratio);
    item.canvas.style.width = `${bounds.width}px`;
    item.canvas.style.height = `${bounds.height}px`;
    item.task = item.page.render({ canvasContext: item.canvas.getContext('2d'), viewport: bounds, transform: ratio === 1 ? null : [ratio, 0, 0, ratio, 0, 0] });
    try { await item.task.promise; } catch (error) { if (error.name !== 'RenderingCancelledException') throw error; }
    if (current !== generation) return;
  }
};
window.chroSetTransform = (nextScale: number, nextRotation: number) => {
  if (scale === nextScale && rotation === nextRotation) return;
  scale = nextScale; rotation = nextRotation; void render().catch(fail);
};
function fail(error: unknown) {
  status.textContent = `${config.labels.error}: ${error instanceof Error ? error.message : String(error)}`;
  status.hidden = false;
}
void (async () => {
  const document = await getDocument({ url: config.url, isEvalSupported: false }).promise;
  status.textContent = config.labels.pages.replace('{count}', String(document.numPages));
  for (let index = 1; index <= document.numPages; index++) {
    const page = await document.getPage(index);
    const canvas = window.document.createElement('canvas'); canvas.setAttribute('aria-label', `${index} / ${document.numPages}`);
    viewport.append(canvas); pages.push({ page, canvas });
  }
  send({ type: 'chro:media-metadata', pages: document.numPages });
  await render();
})().catch(fail);
