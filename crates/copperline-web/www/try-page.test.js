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

test('controls the page does not place go beside a related one, or where it asks', () => {
  for (const home of [null, { children: [], appendChild(el) { this.children.push(el); } }]) {
    const beside = { inserted: [], insertAdjacentElement(_, el) { this.inserted.push(el); } };
    const context = createContext({ $: (id) => (id === 'extra-controls' ? home : null), beside });
    runInContext(part('function insertControl', 'function ensureDf1Controls'), context);
    runInContext("insertControl('warp', beside)", context);
    assert.deepEqual(home?.children ?? beside.inserted, ['warp']);
    assert.equal(beside.inserted.length, home ? 0 : 1);
  }
});

test('the touch pad leaves the picture while the page has room for it', () => {
  const surface = (height, { cd32 = false, fullscreen = false, keyboard = false } = {}) => {
    const context = createContext({
      $: () => (height === null ? null : { clientHeight: height }),
      canvas: 'canvas',
      joyMode: 'touch',
      isFullscreen: () => fullscreen,
      kbdOpen: keyboard,
      hostKbdOpen: false,
      cd32Running: () => cd32,
    });
    runInContext(part('const touchpad = ', 'function ensureTouchJoyUi'), context);
    return runInContext("touchJoySurface() === canvas ? 'picture' : 'pad'", context);
  };
  assert.equal(surface(null), 'picture', 'no #touchpad in the page');
  assert.equal(surface(0), 'picture', 'not laid out');
  assert.equal(surface(200), 'pad');
  assert.equal(surface(200, { cd32: true }), 'picture', 'too short for the CD32 buttons');
  assert.equal(surface(300, { cd32: true }), 'pad');
  assert.equal(surface(300, { fullscreen: true }), 'picture');
  assert.equal(surface(300, { keyboard: true }), 'picture');
});

test('a link is asked for in the page, and dismissing it gives nothing', async () => {
  assert.doesNotMatch(page, /\bprompt\(/);
  const ask = async (value, returnValue) => {
    const made = [];
    const context = createContext({
      document: {
        createElement: (tag) => {
          const el = {
            tag,
            style: {},
            listeners: {},
            addEventListener: (type, listener) => (el.listeners[type] = listener),
            appendChild: () => {},
            remove: () => (el.removed = true),
            showModal: () => (el.shown = true),
            focus: () => {},
          };
          made.push(el);
          return el;
        },
        body: { appendChild: () => {} },
      },
    });
    runInContext(part('function askForUrl', '// Optional in the page shell'), context);
    const answer = runInContext("askForUrl('Disk image URL')", context);
    const dialog = made.find((el) => el.tag === 'dialog');
    assert.ok(dialog.shown);
    made.find((el) => el.tag === 'input').value = value;
    dialog.returnValue = returnValue;
    dialog.listeners.close();
    assert.ok(dialog.removed);
    return answer;
  };
  assert.equal(await ask(' https://example.org/a.adf ', 'open'), 'https://example.org/a.adf');
  assert.equal(await ask('  ', 'open'), null);
  assert.equal(await ask('https://example.org/a.adf', ''), null);
});
