// SPDX-License-Identifier: GPL-3.0-or-later

// The DOM-free half of the page's Warp Speed: its speed limits, and when it
// yields to a hand on the controls. Split from try.js so the rules can be
// tested under Node.

// Multiples of real time the limit select offers; 0 is flat out.
export const WARP_SPEEDS = [2, 4, 8, 16, 0];

// Host time one step may spend in the core while warping. The core shares
// the page's one thread, so what is left of a 60 Hz frame goes to rendering
// and to keeping the page's own controls alive.
export const WARP_BUDGET_MS = 12;
// The same for a hidden page, which draws nothing and is stepped by the
// worklet's queue reports, one every ~29 ms.
export const WARP_HIDDEN_BUDGET_MS = 24;

// How long warp keeps running at real time after the last key or button was
// touched: longer than the gap inside a deliberate double-click, so the
// guest sees the second press as long after the first as the hand made it.
export const WARP_INPUT_GRACE_MS = 750;

export function warpSpeedLabel(speed) {
  return speed === 0 ? 'Max' : `${speed}x`;
}

// A limit from a link, the config file or browser storage: "max", "8" or
// "8x". Null for anything the select does not offer.
export function parseWarpSpeed(text) {
  const name = String(text ?? '').trim().toLowerCase();
  if (name === 'max') return 0;
  const match = /^([1-9]\d*)x?$/.exec(name);
  const speed = match ? Number(match[1]) : NaN;
  return WARP_SPEEDS.includes(speed) ? speed : null;
}

// The keys and buttons a visitor is holding, and whether warp should be
// running at real time for them. Under warp a short press would otherwise
// last seconds of emulated time: keys repeat, and the clicks of a
// double-click land too far apart to count. Holds are named by the caller
// ("key:KeyA", "mouse:0").
export class LiveInput {
  constructor() {
    this.held = new Set();
    this.until = -Infinity;
  }

  touch(nowMs) {
    this.until = nowMs + WARP_INPUT_GRACE_MS;
  }

  press(id, nowMs) {
    this.held.add(id);
    this.touch(nowMs);
  }

  // Only a release that ends a known hold counts: a keyup the machine never
  // saw the keydown of is not input to it.
  release(id, nowMs) {
    if (this.held.delete(id)) this.touch(nowMs);
  }

  // Forget holds whose release may never be reported, every one or those
  // whose name starts with `prefix`.
  forget(prefix = '') {
    for (const id of this.held) if (id.startsWith(prefix)) this.held.delete(id);
  }

  active(nowMs) {
    if (this.held.size > 0) this.touch(nowMs);
    return nowMs < this.until;
  }
}
