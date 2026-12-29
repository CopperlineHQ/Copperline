// SPDX-License-Identifier: GPL-3.0-or-later
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createContext, runInContext } from 'node:vm';
import { CdFiles, discFiles, missingDiscFile } from './cd-files.js';
import { zipOf } from './test-zip.js';
import * as whdloadFiles from './whdload-files.js';
import { isZipFile } from './zip-files.js';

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
    discFiles,
    isZipFile,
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
    pickFile: (picked) => listeners.cd({ target: { files: [picked] } }),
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

test('a disc in a ZIP goes in like its files would', async () => {
  const { drive, context, pickFile } = cdPage();
  await pickFile(await zipOf({ 'Game/Game.cue': 'FILE', 'Game/01.mp3': 'music' }, 'game.zip'));
  assert.equal(drive.name, 'Game.cue');
  assert.equal(context.status, 'CD: Game.cue');
  await pickFile(await zipOf({ 'game.adf': 'floppy' }, 'game.zip'));
  assert.equal(drive.name, 'Game.cue', 'the disc in the drive stays');
  assert.match(context.status, /^CD insert failed: not a CD image/);
});

test('ejecting or another pick cancels a ZIP that is still being read', async () => {
  for (const next of ['eject', 'pick']) {
    const { drive, context, pick, pickFile, eject, finishReads } = cdPage();
    const zipped = pickFile(await zipOf({ 'game.cue': 'FILE' }, 'game.zip'));
    const other = next === 'eject' ? eject() : pick('other.iso');
    finishReads();
    await Promise.all([zipped, other]);
    assert.equal(drive.name, next === 'eject' ? undefined : 'other.iso');
    assert.equal(context.status, next === 'eject' ? 'CD ejected' : 'CD: other.iso');
  }
});

// The WHDLoad section of a page, with stand-ins for the wasm classes and
// for the browser's storage.
function whdloadPage({ running = false, needs = null } = {}) {
  const stores = { roms: new Map(), saves: new Map() };
  const freed = [];
  const boots = [];
  class WebWhdGame {
    constructor(bytes) {
      this.contents = new TextDecoder().decode(bytes);
      if (this.contents === 'junk') throw new Error('no .slave file in it');
      this.roms = [];
    }
    static is_kickstart(bytes) {
      return bytes[0] === 0x11;
    }
    id() {
      return `id of ${this.contents}`;
    }
    title() {
      return this.contents === 'two' ? 'Two: the Sequel\nby someone' : undefined;
    }
    set_support(...support) {
      this.support = support;
    }
    add_kickstart(name) {
      this.roms.push(name);
    }
    missing_kickstart() {
      return needs && !this.roms.includes(needs) ? 'kick34005.A500 (256 KiB, CRC16 $F9E3)' : undefined;
    }
    free() {
      freed.push(this.contents);
    }
  }
  // A machine with a game in it, whose disk the test writes to.
  const machineWith = (id, saves = []) => ({
    saves: Uint8Array.from(saves),
    whdload_id: () => id,
    whdload_saves() {
      return this.saves.slice();
    },
    load_whdload_saves(bytes) {
      this.saves = bytes;
    },
  });
  const controls = {};
  const context = createContext({
    ...whdloadFiles,
    WebWhdGame,
    TextDecoder,
    wasm: {},
    emu: running ? machineWith(undefined) : null,
    running,
    whdGame: null,
    machineModel: 'A500',
    bootRom: null,
    arosRom: { rom: new Uint8Array(16), label: 'AROS' },
    storedRoms: new Map(),
    ROM_STORE: 'roms',
    SAVE_STORE: 'saves',
    status: '',
    fetchBytes: async (url) => url,
    withDb: async (name, _, run) => {
      const store = stores[name];
      return run({ get: (key) => store.get(key), put: (value, key) => store.set(key, value) });
    },
    readFile: async (file) => ({ name: file.name, bytes: new Uint8Array(await file.arrayBuffer()) }),
    matchModelOption: (name) => name,
    keepUploadedDisksForRebuild: () => {},
    refreshStatesPanel: () => {},
    requireLocalPage: () => {},
    showOsd: (text) => (context.osd = text),
    console: { warn: () => {} },
    $: (id) =>
      (controls[id] ??= { addEventListener: (_, listener) => (controls[id].fire = listener) }),
  });
  context.chooseMachine = (model) => (context.machineModel = model);
  context.boot = () => boots.push(runInContext('whdGame?.name ?? null', context));
  context.setLoadStatus = (text) => (context.status = text);
  runInContext(
    part('const whdRunning', '// What a machine of `model` boots from') +
      part('const HAS_WHDLOAD', '// --- fullscreen ---'),
    context,
  );
  return {
    context,
    stores,
    freed,
    boots,
    machineWith,
    pick: (...files) => controls.whdload.fire({ target: { files } }),
    remove: () => controls.ejectwhdload.fire(),
    run: (code) => runInContext(code, context),
  };
}

const romFile = (name, first = 0x11) => {
  const bytes = new Uint8Array(256 * 1024);
  bytes[0] = first;
  return new File([bytes], name);
};

test('a WHDLoad game waits for the A1200, or replaces the running machine', async () => {
  const idle = whdloadPage();
  await idle.pick(new File(['one'], 'One_v1.0.lha'));
  assert.equal(idle.context.status, 'WHDLoad: One_v1.0 (starts when the A1200 boots)');
  assert.equal(idle.context.machineModel, 'A1200');
  assert.deepEqual(idle.boots, []);

  const live = whdloadPage({ running: true });
  await live.pick(new File(['one'], 'One_v1.0.lha'));
  await live.pick(new File(['two'], 'Two.zip'));
  assert.deepEqual(live.boots, ['One_v1.0', 'Two: the Sequel']);
  assert.deepEqual(live.freed, ['one']);
  await live.pick(new File(['junk'], 'Three.lha'));
  assert.equal(live.context.status, 'WHDLoad: no .slave file in it');
  assert.equal(live.run('whdGame.name'), 'Two: the Sequel', 'the game that runs stays');
});

test('a game that lacks a Kickstart starts once it is chosen, and the ROM is kept', async () => {
  const page = whdloadPage({ needs: 'kick13.rom' });
  await page.pick(new File(['one'], 'One.lha'));
  assert.match(page.context.status, /^WHDLoad: One needs Kickstart 1\.3: kick34005/);
  await page.pick(romFile('notes.bin', 0));
  assert.match(page.context.status, /notes\.bin is not a Kickstart ROM/);
  assert.equal(page.run('whdGame'), null);
  await page.pick(romFile('kick13.rom'));
  assert.match(page.context.status, /^WHDLoad: One \(starts/);
  assert.equal(page.stores.roms.get('whdload').files[0].name, 'kick13.rom');
  // The next game has it from the start.
  await page.pick(new File(['two'], 'Two.lha'));
  assert.match(page.context.status, /^WHDLoad: Two: the Sequel \(starts/);
  assert.deepEqual(page.freed, ['one']);
});

test('a removed game is out of the machine and of the next boot', async () => {
  const page = whdloadPage({ running: true });
  await page.pick(new File(['one'], 'One.lha'));
  page.context.emu = page.machineWith('id of one');
  page.remove();
  assert.deepEqual(page.boots, ['One', null]);
  assert.deepEqual(page.freed, ['one']);
});

test('what a game writes is stored once the disk is quiet, and comes back', async () => {
  const page = whdloadPage();
  await page.pick(new File(['one'], 'One.lha'));
  const { saves } = page.stores;
  const emu = (page.context.emu = page.machineWith('id of one', [1]));
  page.run('watchWhdSaves()');
  await page.run('keepWhdSaves()');
  await page.run('keepWhdSaves()');
  assert.equal(saves.size, 0, 'nothing written, nothing stored');
  emu.saves = Uint8Array.of(1, 2);
  await page.run('keepWhdSaves()');
  emu.saves = Uint8Array.of(1, 2, 3);
  await page.run('keepWhdSaves()');
  assert.equal(saves.size, 0, 'still writing');
  await page.run('keepWhdSaves()');
  assert.deepEqual([...saves.get('id of one').saves], [1, 2, 3]);
  assert.equal(saves.get('id of one').name, 'One');

  // Rebuilding the machine must not lose what came after the last look.
  emu.saves = Uint8Array.of(4);
  page.context.fresh = page.machineWith('id of one');
  assert.equal(await page.run('loadWhdSaves(fresh)'), '');
  assert.deepEqual([...page.context.fresh.saves], [4]);
});

test('stored saves that cannot be used are left alone', async () => {
  const page = whdloadPage();
  const stored = { saves: Uint8Array.of(9) };
  page.stores.saves.set('id of one', stored);
  const emu = (page.context.emu = page.machineWith('id of one'));
  emu.load_whdload_saves = () => {
    throw new Error('damaged');
  };
  const problem = await page.run('loadWhdSaves(emu)');
  assert.match(problem, /could not be read.*damaged/);
  page.run('watchWhdSaves(false)');
  emu.saves = Uint8Array.of(1);
  await page.run('keepWhdSaves(false)');
  assert.equal(page.stores.saves.get('id of one'), stored);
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
