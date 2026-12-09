export function parseCsv(text, delimiter) {
  const rows = []; let row = []; let cell = ''; let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === '"') { if (quoted && text[i + 1] === '"') { cell += '"'; i++; } else quoted = !quoted; }
    else if (!quoted && ch === delimiter) { row.push(cell); cell = ''; }
    else if (!quoted && (ch === '\n' || ch === '\r')) {
      if (ch === '\r' && text[i + 1] === '\n') i++;
      row.push(cell); rows.push(row); row = []; cell = '';
    } else cell += ch;
  }
  if (cell || row.length || !rows.length) { row.push(cell); rows.push(row); }
  const width = Math.max(1, ...rows.map(row => row.length));
  return rows.map(row => [...row, ...Array(width - row.length).fill('')]);
}
export function serializeCsv(rows, delimiter) {
  const escape = value => value.includes(delimiter) || /["\r\n]/.test(value) ? `"${value.replace(/"/g, '""')}"` : value;
  return rows.map(row => row.map(escape).join(delimiter)).join('\n') + '\n';
}
export function nextCell([row, column], key, shift, rows, columns) {
  const delta = shift ? -1 : 1;
  return [Math.max(0, Math.min(rows - 1, row + (key === 'Enter' ? delta : 0))), Math.max(0, Math.min(columns - 1, column + (key === 'Tab' ? delta : 0)))];
}
export function columnWidth(start, delta) { return Math.max(64, start + delta); }

export function installCsv(config, send) {
  let rows = parseCsv(config.content, config.csv.delimiter);
  let active = [0, 0]; let anchor = [0, 0]; let dragging = false; let editing = null;
  let widths = Array(rows[0].length).fill(168);
  const root = document.getElementById('editor'); root.className = 'chro-csv'; root.tabIndex = 0;
  const labels = config.csv.labels;
  const change = () => send({ type: 'editor-change', content: serializeCsv(rows, config.csv.delimiter), anchor: 0, head: 0 });
  const button = (label, action) => { const node = document.createElement('button'); node.type = 'button'; node.textContent = label; node.onclick = action; return node; };
  const selected = (r, c) => r >= Math.min(active[0], anchor[0]) && r <= Math.max(active[0], anchor[0]) && c >= Math.min(active[1], anchor[1]) && c <= Math.max(active[1], anchor[1]);
  const paintSelection = () => {
    root.querySelectorAll('td[data-row],th[data-row]').forEach(cell => {
      const r = Number(cell.dataset.row), c = Number(cell.dataset.column);
      cell.dataset.selected = String(selected(r, c)); cell.dataset.active = String(active[0] === r && active[1] === c);
    });
    const footer = root.querySelector('footer'); if (footer) footer.textContent = `${Math.max(0, rows.length - 1)} ${labels.rowCountLabel} · ${rows[0].length} ${labels.columnCountLabel} · R${active[0] + 1}, C${active[1] + 1}`;
  };
  const focusActive = () => { root.focus(); root.querySelector(`[data-row="${active[0]}"][data-column="${active[1]}"]`)?.scrollIntoView({ block: 'nearest', inline: 'nearest' }); };
  const commit = (cancel = false) => {
    if (!editing) return;
    const { row, column, input } = editing; editing = null;
    if (!cancel && rows[row][column] !== input.value) { rows[row][column] = input.value; change(); }
    render();
  };
  const startEdit = (text) => {
    if (config.readOnly) return;
    commit();
    const [row, column] = active;
    const cell = root.querySelector(`[data-row="${row}"][data-column="${column}"]`);
    const input = document.createElement('input'); input.value = text ?? rows[row][column];
    cell.replaceChildren(input); editing = { row, column, input };
    input.addEventListener('blur', () => commit());
    input.addEventListener('keydown', event => {
      if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); commit(true); focusActive(); }
      else if (event.key === 'Enter' || event.key === 'Tab') {
        event.preventDefault(); event.stopPropagation(); commit(); active = nextCell(active, event.key, event.shiftKey, rows.length, rows[0].length); anchor = [...active]; paintSelection(); focusActive();
      }
    });
    input.focus(); if (text == null) input.select();
  };
  const mutate = operation => { if (config.readOnly) return; commit(); operation(); widths = rows[0].map((_, index) => widths[index] ?? 168); change(); render(); focusActive(); };
  const render = () => {
    const oldScroll = root.querySelector('.chro-csv-scroll'); const scrollTop = oldScroll?.scrollTop ?? 0, scrollLeft = oldScroll?.scrollLeft ?? 0;
    root.replaceChildren();
    const toolbar = document.createElement('nav');
    if (!config.readOnly) {
      toolbar.append(button(labels.addRow, () => mutate(() => rows.splice(active[0] + 1, 0, Array(rows[0].length).fill('')))));
      toolbar.append(button(labels.addColumn, () => mutate(() => rows.forEach(row => row.splice(active[1] + 1, 0, '')))));
      toolbar.append(button(labels.deleteRow, () => mutate(() => { if (rows.length > 1) rows.splice(active[0], 1); active[0] = Math.min(active[0], rows.length - 1); anchor = [...active]; })));
      toolbar.append(button(labels.deleteColumn, () => mutate(() => { if (rows[0].length > 1) rows.forEach(row => row.splice(active[1], 1)); active[1] = Math.min(active[1], rows[0].length - 1); anchor = [...active]; })));
    }
    root.append(toolbar);
    const scroll = document.createElement('div'); scroll.className = 'chro-csv-scroll';
    const table = document.createElement('table');
    const cols = document.createElement('colgroup'); cols.append(document.createElement('col')); cols.firstChild.style.width = '48px';
    widths.forEach(width => { const col = document.createElement('col'); col.style.width = `${width}px`; cols.append(col); }); table.append(cols);
    table.style.width = `${48 + widths.reduce((a, b) => a + b, 0)}px`;
    const head = document.createElement('thead'), body = document.createElement('tbody');
    rows.forEach((row, r) => {
      const tr = document.createElement('tr'); const number = document.createElement(r === 0 ? 'th' : 'td'); number.className = 'chro-csv-number'; number.textContent = String(r + 1); tr.append(number);
      row.forEach((value, c) => {
        const cell = document.createElement(r === 0 ? 'th' : 'td'); cell.dataset.row = String(r); cell.dataset.column = String(c); cell.textContent = value;
        cell.addEventListener('pointerdown', event => { if (event.target instanceof HTMLInputElement) return; commit(); active = [r, c]; if (!event.shiftKey) anchor = [...active]; dragging = true; paintSelection(); root.focus(); event.preventDefault(); });
        cell.addEventListener('pointerenter', () => { if (dragging) { active = [r, c]; paintSelection(); } });
        cell.addEventListener('dblclick', () => startEdit());
        if (r === 0) {
          const handle = document.createElement('span'); handle.className = 'chro-csv-resize';
          handle.addEventListener('pointerdown', event => {
            event.preventDefault(); event.stopPropagation(); const start = event.clientX, width = widths[c]; handle.setPointerCapture(event.pointerId);
            const move = next => { widths[c] = columnWidth(width, next.clientX - start); cols.children[c + 1].style.width = `${widths[c]}px`; table.style.width = `${48 + widths.reduce((a, b) => a + b, 0)}px`; };
            const end = () => { handle.removeEventListener('pointermove', move); handle.removeEventListener('pointerup', end); };
            handle.addEventListener('pointermove', move); handle.addEventListener('pointerup', end);
          }); cell.append(handle);
        }
        tr.append(cell);
      });
      (r === 0 ? head : body).append(tr);
    });
    table.append(head, body); scroll.append(table); root.append(scroll, document.createElement('footer'));
    scroll.scrollTop = scrollTop; scroll.scrollLeft = scrollLeft; paintSelection();
  };
  document.addEventListener('pointerup', () => { dragging = false; });
  root.addEventListener('keydown', event => {
    const mod = event.metaKey || event.ctrlKey;
    if (mod && event.key.toLowerCase() === 's') { event.preventDefault(); commit(); send({ type: 'save-request' }); return; }
    if (editing) return;
    if (mod && event.key.toLowerCase() === 'a') { event.preventDefault(); anchor = [0, 0]; active = [rows.length - 1, rows[0].length - 1]; paintSelection(); return; }
    if (event.key === 'Escape') { event.preventDefault(); anchor = [...active]; paintSelection(); return; }
    const delta = { ArrowUp: [-1,0], ArrowDown: [1,0], ArrowLeft: [0,-1], ArrowRight: [0,1] }[event.key];
    if (delta) { event.preventDefault(); active = [Math.max(0, Math.min(rows.length - 1, active[0] + delta[0])), Math.max(0, Math.min(rows[0].length - 1, active[1] + delta[1]))]; if (!event.shiftKey) anchor = [...active]; paintSelection(); focusActive(); }
    else if (event.key === 'Enter' || event.key === 'F2') { event.preventDefault(); startEdit(); }
    else if (event.key === 'Tab') { event.preventDefault(); active = nextCell(active, 'Tab', event.shiftKey, rows.length, rows[0].length); anchor = [...active]; paintSelection(); focusActive(); }
    else if (event.key === 'Delete' || event.key === 'Backspace') { event.preventDefault(); mutate(() => rows.forEach((row, r) => row.forEach((_, c) => { if (selected(r, c)) row[c] = ''; }))); }
    else if (!mod && !event.altKey && event.key.length === 1) { event.preventDefault(); startEdit(event.key); }
  });
  root.addEventListener('copy', event => {
    if (editing) return; event.preventDefault();
    const selectedRows = rows.slice(Math.min(anchor[0], active[0]), Math.max(anchor[0], active[0]) + 1).map(row => row.slice(Math.min(anchor[1], active[1]), Math.max(anchor[1], active[1]) + 1));
    event.clipboardData.setData('text/plain', selectedRows.map(row => row.join('\t')).join('\n'));
  });
  root.addEventListener('cut', event => { if (editing || config.readOnly) return; root.dispatchEvent(new ClipboardEvent('copy', { clipboardData: event.clipboardData, bubbles: false, cancelable: true })); event.preventDefault(); mutate(() => rows.forEach((row, r) => row.forEach((_, c) => { if (selected(r, c)) row[c] = ''; }))); });
  root.addEventListener('paste', event => {
    if (editing || config.readOnly) return; event.preventDefault(); const text = event.clipboardData.getData('text/plain'); const block = parseCsv(text, text.includes('\t') ? '\t' : ',');
    mutate(() => { const columns = Math.max(rows[0].length, active[1] + block[0].length); rows.forEach(row => { while (row.length < columns) row.push(''); }); while (rows.length < active[0] + block.length) rows.push(Array(columns).fill('')); block.forEach((row, r) => row.forEach((value, c) => { rows[active[0] + r][active[1] + c] = value; })); });
  });
  window.chroEditorCommand = command => { if (command.name === 'set-content') { rows = parseCsv(String(command.value), config.csv.delimiter); widths = rows[0].map((_, index) => widths[index] ?? 168); if (!editing) render(); } if (command.name === 'focus') root.focus(); return true; };
  render(); send({ type: 'editor-ready' });
}
