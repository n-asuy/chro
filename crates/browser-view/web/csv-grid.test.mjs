import test from 'node:test';
import assert from 'node:assert/strict';
import { parseCsv, serializeCsv, nextCell, columnWidth } from './csv-grid.mjs';
test('quoted delimiters, escaped quotes and multiline cells round-trip', () => {
  const text = 'Name,Notes\nAda,"one, two"\nBob,"two\nlines"\n';
  assert.equal(serializeCsv(parseCsv(text, ','), ','), text);
  assert.equal(parseCsv('a,"b""c"\n', ',')[0][1], 'b"c');
});
test('editing advances down or right without wrapping and widths have a floor', () => {
  assert.deepEqual(nextCell([1, 1], 'Enter', false, 4, 3), [2, 1]);
  assert.deepEqual(nextCell([1, 1], 'Tab', false, 4, 3), [1, 2]);
  assert.deepEqual(nextCell([1, 1], 'Tab', true, 4, 3), [1, 0]);
  assert.deepEqual(nextCell([3, 2], 'Enter', false, 4, 3), [3, 2]);
  assert.equal(columnWidth(100, -80), 64);
});
