// SPDX-License-Identifier: GPL-3.0-or-later

import assert from 'node:assert/strict';
import test from 'node:test';

import {
  LiveInput,
  WARP_INPUT_GRACE_MS,
  WARP_SPEEDS,
  parseWarpSpeed,
  warpSpeedLabel,
} from './warp.js';

test('every offered limit survives its own label', () => {
  for (const speed of WARP_SPEEDS) {
    assert.equal(parseWarpSpeed(warpSpeedLabel(speed)), speed);
  }
  assert.equal(parseWarpSpeed(' MAX '), 0);
  assert.equal(parseWarpSpeed('8'), 8);
  assert.equal(parseWarpSpeed(4), 4);
});

test('a limit that is not offered is refused', () => {
  for (const text of ['', '0', '3', '1x', '-2', 'fast', '8xx', null, undefined, true]) {
    assert.equal(parseWarpSpeed(text), null, String(text));
  }
});

test('a held key keeps warp at real time, and for the grace after its release', () => {
  const input = new LiveInput();
  assert.equal(input.active(0), false);
  input.press('key:KeyA', 1000);
  assert.equal(input.active(1000 + 10 * WARP_INPUT_GRACE_MS), true);
  input.release('key:KeyA', 20000);
  assert.equal(input.active(20000 + WARP_INPUT_GRACE_MS - 1), true);
  assert.equal(input.active(20000 + WARP_INPUT_GRACE_MS), false);
});

test('the release of a key that was never held is not input', () => {
  const input = new LiveInput();
  input.release('key:Enter', 1000);
  assert.equal(input.active(1000), false);
});

test('forgotten holds end with the grace', () => {
  const input = new LiveInput();
  input.press('key:KeyA', 0);
  input.press('mouse:0', 0);
  input.forget('key:');
  assert.equal(input.active(5000), true);
  input.forget();
  assert.equal(input.active(5000 + WARP_INPUT_GRACE_MS), false);
});
