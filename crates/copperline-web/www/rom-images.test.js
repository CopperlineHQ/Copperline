// SPDX-License-Identifier: GPL-3.0-or-later

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import { sortRomImages } from './rom-images.js';

const aros = (part) =>
  new Uint8Array(
    readFileSync(new URL(`../../../assets/aros/aros-amiga-m68k-${part}.bin`, import.meta.url)),
  );
const MAIN = { bytes: aros('rom'), name: 'main.rom' };
const EXT = { bytes: aros('ext'), name: 'ext.rom' };

function swapWords(bytes) {
  const out = bytes.slice();
  for (let i = 0; i < out.length; i += 2) [out[i], out[i + 1]] = [out[i + 1], out[i]];
  return out;
}

test('the two ROMs are told apart in any order, and alone', () => {
  assert.deepEqual(sortRomImages([MAIN, EXT]), { main: MAIN, ext: EXT });
  assert.deepEqual(sortRomImages([EXT, MAIN]), { main: MAIN, ext: EXT });
  assert.deepEqual(sortRomImages([EXT]), { main: null, ext: EXT });
  assert.deepEqual(sortRomImages([MAIN]), { main: MAIN, ext: null });
});

test('a dump of both is taken apart, whichever half comes first', () => {
  for (const halves of [[MAIN, EXT], [EXT, MAIN]]) {
    const bytes = new Uint8Array(1024 * 1024);
    bytes.set(halves[0].bytes, 0);
    bytes.set(halves[1].bytes, 512 * 1024);
    const { main, ext } = sortRomImages([{ bytes, name: 'both.rom' }]);
    assert.deepEqual(main.bytes, MAIN.bytes);
    assert.deepEqual(ext.bytes, EXT.bytes);
  }
});

test('word-swapped dumps are recognised and left for the core to swap', () => {
  const ext = { bytes: swapWords(EXT.bytes), name: 'ext.bin' };
  const main = { bytes: swapWords(MAIN.bytes), name: 'main.bin' };
  assert.deepEqual(sortRomImages([ext, main]), { main, ext });
});

test('any other image is a Kickstart, for the core to judge', () => {
  const doubled = { bytes: new Uint8Array(1024 * 1024), name: 'doubled.rom' };
  assert.deepEqual(sortRomImages([doubled]), { main: doubled, ext: null });
  assert.throws(() => sortRomImages([MAIN, doubled]), /main\.rom and doubled\.rom/);
});
