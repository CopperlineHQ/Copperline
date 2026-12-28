// SPDX-License-Identifier: GPL-3.0-or-later

// The page's tube passes are GLSL ports of the desktop's WGSL presets.
// Hold their constants to the originals, so a retuned desktop preset cannot
// leave the browser's behind.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const page = read('./try.js');
const desktop = '../../../src/video/window';

function constants(source, pattern) {
  const found = {};
  for (const [, name, value] of source.matchAll(pattern)) found[name] = Number(value);
  assert.ok(Object.keys(found).length > 0, 'no constants found');
  return found;
}

for (const [shader, file] of [['FS_CRT', 'crt'], ['FS_TV', 'tv']]) {
  test(`${shader} has the constants of ${file}.wgsl`, () => {
    const glsl = page.split(`const ${shader} = \``)[1].split('\n`;')[0];
    assert.deepEqual(
      constants(glsl, /^const (?:float|int) (\w+) = ([\d.]+);/gm),
      constants(read(`${desktop}/shaders/${file}.wgsl`), /^const (\w+): [fi]32 = ([\d.]+);/gm),
    );
  });
}

test('each preset has the look the desktop gives it', () => {
  const rust = read(`${desktop}/crt_shader.rs`);
  const curvature = Number(/ShaderKind::Crt \| ShaderKind::Tv => ([\d.]+),/.exec(rust)[1]);
  assert.equal(Number(/MONITOR_TUBE_CURVATURE = ([\d.]+);/.exec(page)[1]), curvature);
  for (const [preset, kind] of [['crt', 'Crt'], ['tv', 'Tv']]) {
    const [, mask, vignette] = new RegExp(
      `ShaderKind::${kind} => \\(([\\d.]+), face_curvature\\(kind\\), ([\\d.]+)\\)`,
    ).exec(rust);
    const look = new RegExp(`${preset}: \\{ mask: ([\\d.]+), vignette: ([\\d.]+) \\}`).exec(page);
    assert.deepEqual(look.slice(1).map(Number), [Number(mask), Number(vignette)], preset);
  }
});
