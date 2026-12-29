// SPDX-License-Identifier: GPL-3.0-or-later
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

// Content blockers that hook the DOM insertion methods can assume an element
// argument, so a string argument throws inside the hook. At module level that
// stops the page before it loads the emulator.
for (const file of ['try.js', 'netplay.js', 'kit-player.js', 'kit-loader.js']) {
  test(`${file} inserts text as nodes, not strings`, () => {
    const source = readFileSync(new URL(`./${file}`, import.meta.url), 'utf8');
    const strings = source.match(
      /\.(?:append|prepend|before|after|replaceWith|replaceChildren)\(\s*['"`].*/g,
    );
    assert.deepEqual(strings ?? [], []);
  });
}
