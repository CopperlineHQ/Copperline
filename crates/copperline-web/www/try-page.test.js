// SPDX-License-Identifier: GPL-3.0-or-later
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createContext, runInContext } from 'node:vm';
import { CdFiles, missingDiscFile } from './cd-files.js';

// Exercise parts of the page without booting its DOM/WebGL shell.
const page = readFileSync(new URL('./try.js', import.meta.url), 'utf8');

function part(from, to) {
  const start = page.indexOf(from);
  const end = page.indexOf(to, start);
  assert.ok(start >= 0 && end > start, `${from} ... ${to}`);
  return page.slice(start, end);
}

test('restarting the frame loop leaves one loop running', () => {
  let requests = new Map();
  let nextId = 1;
  let steps = 0;
  const nothing = () => {};
  const context = createContext({
    requestAnimationFrame: (callback) => {
      requests.set(nextId, callback);
      return nextId++;
    },
    cancelAnimationFrame: (id) => requests.delete(id),
    running: true,
    paused: false,
    lastRafMs: 0,
    ticksThisSecond: 0,
    renderStride: { active: false },
    renderDeferredLastTick: false,
    warpActive: () => true,
    stepMachine: () => {
      steps++;
      return true;
    },
    presentFrame: () => false,
    pumpGamepads: nothing,
    syncCapsLed: nothing,
    pumpHostKeys: nothing,
    updateStatusLeds: nothing,
  });
  runInContext(part('let tickRequest', '// A hidden tab gets no animation frames'), context);
  const frame = () => {
    const due = requests;
    requests = new Map();
    steps = 0;
    for (const callback of due.values()) callback(0);
    return steps;
  };

  context.scheduleTick(); // boot
  assert.equal(frame(), 1);
  context.scheduleTick(); // another machine boots while the loop runs
  context.scheduleTick(); // and a pause is taken back within the frame
  assert.equal(frame(), 1);
  assert.equal(frame(), 1);
  assert.equal(page.match(/requestAnimationFrame\(tick\)/g).length, 1, 'all go through scheduleTick');
});

// The CD controls of a page whose CD32 is running. A disc needs one read
// before it goes in, which the test holds until it calls `finishReads`.
function cdPage() {
  const listeners = {};
  const held = [];
  const drive = { name: undefined };
  class WebCd {
    constructor() {
      this.fetched = false;
      this.requested = false;
    }
    add_file() {
      return 0;
    }
    take_requests() {
      if (this.requested) return [];
      this.requested = true;
      return [0, 0, 16];
    }
    supply() {
      this.fetched = true;
    }
  }
  const context = createContext({
    CdFiles,
    WebCd,
    missingDiscFile,
    HAS_CD: true,
    cdDisc: null,
    emu: {
      cd_name: () => drive.name,
      insert_cd: (cd, name) => {
        if (cd.fetched) drive.name = name;
        return cd.fetched;
      },
      eject_cd: () => {
        drive.name = undefined;
      },
    },
    status: '',
    cd32Running: () => true,
    requireLocalPage: () => {},
    updateStatusDisks: () => {},
    $: (id) => ({ addEventListener: (_, listener) => (listeners[id] = listener) }),
  });
  context.setLoadStatus = (text) => {
    context.status = text;
  };
  runInContext(part('const discInDrive', "// The CD32's save memory. Games keep"), context);
  const file = (name) => ({
    name,
    size: 16,
    slice: () => ({
      arrayBuffer: () => new Promise((resolve) => held.push(() => resolve(new ArrayBuffer(16)))),
    }),
  });
  return {
    drive,
    context,
    pick: (name) => listeners.cd({ target: { files: [file(name)] } }),
    eject: () => listeners.ejectcd(),
    finishReads: () => held.splice(0).forEach((finish) => finish()),
  };
}

test('ejecting cancels a disc that is still being opened', async () => {
  for (const mounted of [true, false]) {
    const { drive, context, pick, eject, finishReads } = cdPage();
    if (mounted) {
      const first = pick('first.iso');
      finishReads();
      await first;
      assert.equal(drive.name, 'first.iso');
    }
    const second = pick('second.iso');
    eject();
    finishReads();
    await second;
    assert.equal(drive.name, undefined);
    assert.equal(context.status, 'CD ejected');
  }
});

test('of two discs picked in a row the second goes in, and has the last word', async () => {
  const { drive, context, pick, finishReads } = cdPage();
  const first = pick('first.iso');
  const second = pick('second.iso');
  finishReads();
  await Promise.all([second, first]);
  assert.equal(drive.name, 'second.iso');
  assert.equal(context.status, 'CD: second.iso');
});

test('a disc that stops being readable leaves its replacement alone', async () => {
  const { drive, context, pick, finishReads } = cdPage();
  const first = pick('first.iso');
  finishReads();
  await first;
  const mounted = runInContext('cdDisc', context);
  const second = pick('second.iso');
  mounted.onFailure(new Error('gone'));
  assert.equal(drive.name, undefined);
  finishReads();
  await second;
  assert.equal(drive.name, 'second.iso');
});
