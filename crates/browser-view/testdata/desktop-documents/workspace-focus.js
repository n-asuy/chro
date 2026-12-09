document.addEventListener('pointerdown', () => {
  window.ipc.postMessage(JSON.stringify({type: 'workspace_surface_focus'}));
}, true);
document.addEventListener('keydown', event => {
  if(event.key === 'Escape') window.ipc.postMessage(JSON.stringify({type:'workspace_surface_escape'}));
}, true);