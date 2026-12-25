// Execute the shipped script against event/IPC seams; no native view is opened.
const assert = require('node:assert/strict');
const vm = require('node:vm');
const source = require('node:fs').readFileSync(0, 'utf8');
const scenario = process.argv[1];
const messages = [], handlers = {};
const listen = (type, listener) => (handlers[type] ||= []).push(listener);
const window = {ipc: {postMessage: value => messages.push(JSON.parse(value))}, addEventListener: listen, location: {origin: 'https://local.test'}};
Object.defineProperty(window, 'parent', {get() { throw Error('native IPC must not access a parent frame'); }});
const document = {addEventListener: listen, baseURI: 'https://local.test/preview/'};
const context = {window, document, URL};
if (scenario === 'audio') {
  const media = {duration: 0, addEventListener: listen};
  const status = {textContent: '', dataset: {}};
  document.getElementById = id => id === 'media' ? media : status;
  vm.runInNewContext(source.match(/<script>([\s\S]*?)<\/script>/)[1], context);
  for (const [name, duration, expected] of [['seconds', 65, '1:05'], ['hours', 3661, '1:01:01'], ['rounding', 59.6, '1:00'], ['stream', Infinity, ''], ['invalid', NaN, '']]) {
    media.duration = duration; status.textContent = '';
    handlers.loadedmetadata[0]();
    assert.equal(status.textContent, expected, name);
  }
  handlers.error[0]();
  assert.equal(status.dataset.error, 'true');
  assert.equal(status.textContent, 'Failed to load audio');
} else if (scenario === 'worker-module') {
  // A blob-URL worker's location is the blob URL; its origin is the page's.
  // The module's only statement is the dynamic import, observed here.
  assert.match(source, /^import\([^;]*\);$/);
  const self = {location: {href: 'blob:https://local.test/0d9c', origin: 'https://local.test'}};
  vm.runInNewContext(source.replace(/^import\(/, 'load('), {self, load: specifier => messages.push(specifier)});
} else {
  vm.runInNewContext(source, context);
  if (scenario === 'links') {
    for (const [name, href, button, prevented, expected] of [
      ['same origin', '/note', 0, false, true], ['external', 'https://else.test/n', 0, false, false], ['mail', 'mailto:hi@else.test', 0, false, false],
      ['svg external', 'https://else.test/map', 0, false, false], ['svg relative', 'map.svg', 0, false, true],
      ['svg fragment', '#section', 0, false, null],
      ['fragment', '#part', 0, false, null], ['blank', '', 0, false, null], ['unsafe scheme', 'javascript:alert(1)', 0, false, null],
      ['malformed', 'http://[', 0, false, null], ['right click', '/note', 2, false, null], ['already handled', '/note', 0, true, null], ['no anchor', null, 0, false, null],
    ]) {
      messages.length = 0; let intercepted = false;
      // SVGAElement.href is an SVGAnimatedString, not a resolved URL.
      const anchor = {getAttribute: () => href, href: name.startsWith('svg ') ? {baseVal: href} : href};
      const event = {button, defaultPrevented: prevented, target: {closest: () => href === null ? null : anchor}, preventDefault() {intercepted = true;}};
      handlers.click[0](event);
      assert.equal(intercepted, expected !== null, name);
      assert.equal(messages.length, expected === null ? 0 : 1, name);
      if (expected !== null) assert.deepEqual(messages[0], {type: 'chro:preview-link', href, url: new URL(href, document.baseURI).href, local: expected}, name);
    }
    for (const [name, key, fullscreen, expected] of [['ordinary escape', 'Escape', false, false], ['other key', 'Enter', true, false], ['fullscreen escape', 'Escape', true, true]]) {
      messages.length = 0; window.chroPreviewFullscreen = fullscreen; let stopped = false, prevented = false;
      handlers.keydown[0]({key, preventDefault() {prevented = true;}, stopPropagation() {stopped = true;}});
      assert.equal(prevented, expected, name); assert.equal(stopped, expected, name);
      assert.deepEqual(messages, expected ? [{type: 'chro:preview-exit-fullscreen'}] : [], name);
    }
  } else if (scenario === 'overlay') {
    assert.deepEqual(messages, [{type: 'chro:annotate-ready'}]);
    // Foreign frames cannot drive the native overlay.
    handlers.message[0]({source: {}, data: {type: 'chro:annotate-sync', active: true}});
  } else if (scenario === 'focus') {
    handlers.pointerdown[0]();
    assert.deepEqual(messages, [{type: 'workspace_surface_focus'}]);
  } else if (scenario === 'escape') {
    handlers.keydown[0]({key: 'Enter'});
    assert.deepEqual(messages, []);
    handlers.keydown[0]({key: 'Escape'});
    assert.deepEqual(messages, [{type: 'workspace_surface_escape'}]);
  } else throw Error('unknown scenario: ' + scenario);
}
process.stdout.write(JSON.stringify(messages));
