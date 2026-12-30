// SPDX-License-Identifier: GPL-3.0-or-later
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createContext, runInContext } from 'node:vm';
import { CdFiles, discFiles, missingDiscFile } from './cd-files.js';
import { sortRomImages } from './rom-images.js';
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
    ...whdloadFiles,
    HAS_CD: true,
    cdDisc: null,
    whdWaiting: null,
    whdPicks: 0,
    insertWhdload: () => {
      context.games++;
      context.whdPicks++;
    },
    games: 0,
    emu: {
      cd_name: () => drive.name,
      insert_cd: (cd, path) => {
        if (cd.fetched) Object.assign(drive, { path, name: path.split('/').pop() });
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
  runInContext(
    part('const discInDrive', "// The CD32's save memory. Games keep") +
      part('async function handleDroppedFiles', '\n}\n') +
      '}',
    context,
  );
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
    drop: (...files) => context.handleDroppedFiles(files),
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
  assert.equal(drive.path, 'Game/Game.cue', 'the core can tell its directory');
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

test('what a dropped ZIP turns out to be is too late after an eject or a newer pick', async () => {
  const disc = await zipOf({ 'a.cue': 'FILE' }, 'a.zip');
  const game = await zipOf({ 'Game/Game.slave': 'slave' }, 'game.zip');
  for (const mounted of [true, false]) {
    const { drive, context, pick, drop, eject, finishReads } = cdPage();
    if (mounted) {
      const first = pick('first.iso');
      finishReads();
      await first;
    }
    const dropped = drop(disc);
    eject();
    await dropped;
    assert.equal(drive.name, undefined);
    assert.equal(context.status, mounted ? 'CD ejected' : '');
    // The next one is not held to it.
    await drop(disc);
    assert.equal(drive.name, 'a.cue');
  }

  const { drive, context, pick, drop, finishReads } = cdPage();
  const dropped = drop(disc);
  const picked = pick('b.iso');
  await dropped;
  finishReads();
  await picked;
  assert.equal(drive.name, 'b.iso');

  const waiting = drop(game);
  context.whdPicks++; // another game, or Remove
  await waiting;
  assert.equal(context.games, 0);
  await drop(game);
  assert.equal(context.games, 1);
});

// The ROM section of a page, with stand-ins for the machine and storage.
function romPage({ machineModel = 'A500', running = false } = {}) {
  const store = new Map();
  const fitted = [];
  const context = createContext({
    sortRomImages,
    wasm: {},
    emu: running
      ? {
          load_rom: (rom, ext) => {
            if (rom.length < 16) throw new Error('not a ROM');
            fitted.push([rom, ext]);
          },
        }
      : null,
    bootBtn: {},
    machineModel,
    bootRom: null,
    cd32Rom: null,
    cd32Parts: { main: null, ext: null },
    whdWaiting: null,
    ROM_STORE: 'roms',
    ROM_SLOT: 'kick',
    CD32_ROM_SLOT: 'cd32',
    WHDLOAD_ROM_SLOT: 'whdload',
    busy: false,
    storageFails: false,
    status: '',
    withDb: async (_name, _mode, run) => {
      await new Promise(setImmediate);
      if (context.storageFails) throw new Error('blocked');
      return run({
        put: (value, key) => store.set(key, value),
        delete: (key) => store.delete(key),
      });
    },
    netplayBusy: () => context.busy,
    requireLocalPage: () => {
      if (context.busy) throw new Error('Disconnect netplay');
    },
    syncNetplayControls: () => {},
    updateStateButtons: () => {},
    refreshStatesPanel: () => {},
    showOsd: () => {},
  });
  const button = {};
  context.$ = (id) => (id === 'aros' ? button : null);
  context.setLoadStatus = (text) => (context.status = text);
  context.cd32Selected = () => context.machineModel === 'CD32';
  context.cd32Running = () => running && context.cd32Selected();
  runInContext(
    part('function romForModel', '// Startup probe: put the remembered ROM') +
      part('async function deleteStoredRom', '// Route disk bytes from any source'),
    context,
  );
  const run = (code) => runInContext(code, context);
  const aros = { rom: new Uint8Array(32), ext: new Uint8Array(16), label: 'AROS' };
  context.aros = aros;
  run('arosRom = aros; bootRom = aros; refreshBootButton()');
  return {
    context,
    store,
    fitted,
    button,
    aros,
    run,
    fit: async (...images) => {
      context.images = images;
      run('fitRoms(images)');
      for (let turn = 0; turn < 5; turn++) await new Promise(setImmediate);
    },
  };
}

test('Use AROS takes out a Kickstart picked a moment ago and forgets it', async () => {
  const kick = { bytes: new Uint8Array(64), name: 'kick31.rom' };
  for (const running of [false, true]) {
    const { context, store, fitted, button, aros, run, fit } = romPage({ running });
    assert.equal(button.disabled, true, 'nothing to go back from');
    await fit(kick);
    assert.equal(button.disabled, false);
    assert.equal(context.bootBtn.textContent, 'Boot Kickstart');
    assert.ok(store.has('kick'));

    await run('fitAros()');
    assert.equal(button.disabled, true);
    assert.equal(context.bootBtn.textContent, 'Boot AROS');
    assert.equal(run('romForModel()'), aros);
    assert.ok(!store.has('kick'), 'the next visit boots AROS too');
    assert.equal(run('storedRoms.size'), 0);
    assert.equal(context.status, running ? 'AROS loaded - machine power-cycled' : 'will boot AROS');
    assert.equal(fitted.length, running ? 2 : 0);
    if (running) assert.deepEqual(fitted[1], [aros.rom, aros.ext]);
  }
});

test('Use AROS leaves the ROMs of the other machines and of WHDLoad games', async () => {
  const { context, store, button, aros, run } = romPage({ machineModel: 'CD32' });
  run(`cd32Rom = { rom: [], ext: [], label: 'cd32.rom' };
    bootRom = { rom: [], ext: null, label: 'kick31.rom' };
    refreshBootButton();`);
  for (const slot of ['kick', 'cd32', 'whdload']) store.set(slot, {});
  await run('fitAros()');
  assert.equal(run('romForModel()'), aros);
  assert.equal(button.disabled, true);
  assert.deepEqual([...store.keys()], ['kick', 'whdload']);

  context.machineModel = 'A500';
  run('refreshBootButton()');
  assert.equal(run('romForModel()').label, 'kick31.rom');
  assert.equal(button.disabled, false);
});

test('Use AROS is offered for a machine whose Kickstart came out of a save state', async () => {
  const { fitted, button, aros, run } = romPage({ running: true });
  run('romFromState = true; updateArosButton()');
  assert.equal(button.disabled, false);
  await run('fitAros()');
  assert.deepEqual(fitted, [[aros.rom, aros.ext]]);
  assert.equal(button.disabled, true);
});

test('Use AROS says so when the browser cannot forget the Kickstart', async () => {
  const { context, aros, run, fit } = romPage();
  await fit({ bytes: new Uint8Array(64), name: 'kick31.rom' });
  context.storageFails = true;
  await run('fitAros()');
  assert.equal(run('romForModel()'), aros);
  assert.equal(context.status, 'AROS loaded, but could not forget the Kickstart: blocked');
});

test('Use AROS does nothing while netplay owns the machine', async () => {
  const { context, store, fitted, run, fit } = romPage({ running: true });
  await fit({ bytes: new Uint8Array(64), name: 'kick31.rom' });
  context.busy = true;
  await assert.rejects(run('fitAros()'), /Disconnect netplay/);
  assert.equal(fitted.length, 1);
  assert.ok(store.has('kick'));
});

// The WHDLoad section of a page, with stand-ins for the wasm classes and
// for the browser's storage. With `realBoot`, the page's own boot() builds the
// machines.
function whdloadPage({ running = false, needs = null, realBoot = false } = {}) {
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
    // As the wasm class does, it answers nothing once freed.
    free() {
      this.whdload_id = this.whdload_saves = () => {
        throw new Error('null pointer passed to rust');
      };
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
      await new Promise(setImmediate);
      if (context.storageFails) throw new Error('quota');
      const store = stores[name];
      return run({
        get: (key) => store.get(key),
        put: (value, key) => store.set(key, value),
        delete: (key) => store.delete(key),
      });
    },
    readFile: async (file) => ({ name: file.name, bytes: new Uint8Array(await file.arrayBuffer()) }),
    matchModelOption: (name) => name,
    keepUploadedDisksForRebuild: () => {},
    refreshStatesPanel: () => {},
    requireLocalPage: () => {},
    showOsd: (text) => context.osd.push(text),
    osd: [],
    storageFails: false,
    console: { warn: () => {}, error: (e) => assert.fail(e) },
    $: (id) =>
      (controls[id] ??= { addEventListener: (_, listener) => (controls[id].fire = listener) }),
  });
  context.chooseMachine = (model) => (context.machineModel = model);
  context.boot = () => boots.push(runInContext('whdGame?.name ?? null', context));
  context.setLoadStatus = (text) => (context.status = text);
  runInContext(
    part('const whdSelected', '// What a machine of `model` boots from') +
      part('const HAS_WHDLOAD', '// --- fullscreen ---') +
      part('async function deleteWhdSaves', '// Rebuild the panel from storage'),
    context,
  );
  if (realBoot) bootFor(context, machineWith);
  return {
    context,
    stores,
    freed,
    boots,
    machineWith,
    pick: (...files) => controls.whdload.fire({ target: { files } }),
    remove: () => controls.ejectwhdload.fire(),
    // Resolves once everything the page has started is done.
    idle: async () => {
      for (let turn = 0; turn < 20; turn++) await new Promise(setImmediate);
    },
    run: (code) => runInContext(code, context),
  };
}

// Give `context` the page's boot(), over machines whose other methods do
// nothing, on a page whose other functions do nothing.
function bootFor(context, machineWith) {
  const nothing = () => {};
  const machine = (id) =>
    new Proxy(machineWith(id), {
      get: (target, name) => (name in target ? target[name] : nothing),
    });
  class WebEmu {
    constructor() {
      return machine(undefined);
    }
    static with_whdload(pkg) {
      return machine(pkg.id());
    }
  }
  Object.assign(context, {
    WebEmu,
    performance,
    window: {},
    bootBtn: {},
    overlay: { style: {} },
    machineGeneration: 0,
    PAGE_FLOPPY_DRIVES: 2,
    pendingDisks: [null, null],
    diskNames: [null, null],
    padAssignments: new Map(),
    cdDisc: null,
    discInDrive: () => false,
    storedPref: () => null,
    romForModel: () => context.arosRom,
    netplayBusy: () => false,
  });
  const boot = part('async function boot(', '// --- main loop ---');
  for (const [, name, call] of boot.matchAll(/(?<![.\w$])([a-z_]\w*)(\()?/gi)) {
    if (!(name in globalThis) && !context[name]) context[name] = call ? nothing : null;
  }
  runInContext(boot, context);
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

test('the saves of the machine that goes are kept, whatever comes instead', async () => {
  for (const next of ['nothing', 'another game', 'the same game']) {
    const page = whdloadPage({ running: true, realBoot: true });
    await page.pick(new File(['one'], 'One.lha'));
    await page.idle();
    const old = page.context.emu;
    assert.equal(old.whdload_id(), 'id of one', page.context.status);
    old.saves = Uint8Array.of(5);
    await page.run('keepWhdSaves()');
    assert.equal(page.stores.saves.size, 0, 'seen once, not stored yet');
    old.saves = Uint8Array.of(5, 6);

    if (next === 'nothing') page.remove();
    else await page.pick(new File([next === 'another game' ? 'two' : 'one'], 'Next.lha'));
    await page.idle();
    assert.notEqual(page.context.emu, old);
    assert.throws(() => old.whdload_id(), /null pointer/);
    assert.deepEqual([...page.stores.saves.get('id of one').saves], [5, 6], next);
    assert.equal(page.stores.saves.size, 1);
    const { emu } = page.context;
    if (next === 'nothing') assert.equal(emu.whdload_id(), undefined);
    else assert.deepEqual([...emu.saves], next === 'the same game' ? [5, 6] : []);
  }
  // Netplay takes the machine away without booting another.
  const goes = part('netplayMachineReady = false;\n        document', 'emu = null;');
  assert.match(goes, /keepWhdSaves\(false\);\s+emu\?\.free\(\);/);
});

test('saves that storage refused are tried again, and are not lost meanwhile', async () => {
  const page = whdloadPage();
  await page.pick(new File(['one'], 'One.lha'));
  const { context, stores } = page;
  context.emu = page.machineWith('id of one', [1]);
  page.run('watchWhdSaves()');
  context.emu.saves = Uint8Array.of(1, 2);
  context.storageFails = true;
  await page.run('keepWhdSaves(false)');
  await page.run('keepWhdSaves()');
  assert.equal(stores.saves.size, 0);
  assert.equal(context.osd.length, 1, 'said once, not every second');
  assert.match(context.osd[0], /could not keep the game's saves.*quota/);
  context.storageFails = false;

  // The same game again finds them before storage has them.
  context.fresh = page.machineWith('id of one');
  assert.equal(await page.run('loadWhdSaves(fresh)'), '');
  assert.deepEqual([...context.fresh.saves], [1, 2]);
  await page.idle();
  assert.deepEqual([...stores.saves.get('id of one').saves], [1, 2]);

  // One written while the last is on its way to storage goes after it.
  context.emu.saves = Uint8Array.of(3);
  page.run('keepWhdSaves(false)');
  context.emu.saves = Uint8Array.of(4);
  page.run('keepWhdSaves(false)');
  await page.idle();
  assert.deepEqual([...stores.saves.get('id of one').saves], [4]);

  // Deleted ones do not come back from a write that was still to be done.
  context.emu.saves = Uint8Array.of(5);
  page.run('keepWhdSaves(false)');
  await page.run("deleteWhdSaves('id of one', 'One')");
  await page.idle();
  await page.run('keepWhdSaves()');
  assert.equal(stores.saves.size, 0);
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
  assert.equal(surface(103), 'picture', 'too short for the stick');
  assert.equal(surface(104), 'pad');
  assert.equal(surface(200, { cd32: true }), 'picture', 'too short for the CD32 buttons');
  assert.equal(surface(300, { cd32: true }), 'pad');
  assert.equal(surface(300, { fullscreen: true }), 'picture');
  assert.equal(surface(300, { keyboard: true }), 'picture');
});

test('the touch pad keeps off the start screen, and whole on a short #touchpad', () => {
  const element = () => ({ style: {} });
  const draw = ({ height, started }) => {
    const box = { left: 0, top: 0, width: 300, height };
    const canvas = { getBoundingClientRect: () => ({ ...box, height: 240 }) };
    const pad = { clientHeight: height, getBoundingClientRect: () => box };
    const onPad = height >= 104;
    const ui = {
      base: element(), knob: element(), fire: element(), padButtons: [],
      surface: onPad ? pad : canvas, host: onPad ? pad : canvas,
    };
    const context = createContext({
      $: () => pad, canvas, ui, joyMode: 'touch', isFullscreen: () => false,
      kbdOpen: false, hostKbdOpen: false, cd32Running: () => false,
      padButtonTouches: new Map(), overlay: { style: { display: started ? 'none' : '' } },
    });
    runInContext(part('let touchJoyUi = ', 'function ensureTouchJoyUi'), context);
    runInContext('touchJoyUi = ui; function ensureTouchJoyUi() { return ui; }', context);
    runInContext(part('function placeTouchJoyAtRest', '// The CD32 pad button under'), context);
    runInContext(part('function updateTouchJoyUi', 'function touchJoyPos'), context);
    runInContext('updateTouchJoyUi()', context);
    return ui.base.style;
  };
  assert.equal(draw({ height: 0, started: false }).visibility, 'hidden');
  assert.equal(draw({ height: 0, started: true }).visibility, 'visible');
  assert.equal(draw({ height: 104, started: false }).visibility, 'visible', 'covers nothing there');
  // The stick is 96 pixels across.
  assert.equal(draw({ height: 104, started: true }).top, '52px');
  assert.equal(draw({ height: 200, started: true }).top, '120px');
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
      keepKeysIn: () => {},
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

// The page's key handlers and its URL dialog, with a guest that records the
// keys it is sent. Events bubble from the dialog to the window.
function dialogPage() {
  const sent = [];
  const windowKeys = {};
  const made = [];
  const context = createContext({
    window: { addEventListener: (type, listener) => (windowKeys[type] = listener) },
    running: true,
    joyKeys: false,
    joyHeld: { right: false },
    performance: { now: () => 0 },
    liveInput: { press: () => {}, release: () => {}, touch: () => {}, forget: () => {} },
    emu: {
      key_event: (code, down) => {
        sent.push(`${code} ${down ? 'down' : 'up'}`);
        return true;
      },
    },
    document: {
      pointerLockElement: null,
      createElement: (tag) => {
        const el = {
          tag,
          style: {},
          listeners: {},
          addEventListener: (type, listener) => (el.listeners[type] = listener),
          appendChild: () => {},
          remove: () => {},
          showModal: () => {},
          focus: () => {},
          value: '',
        };
        made.push(el);
        return el;
      },
      body: { appendChild: () => {} },
    },
  });
  context.joystickKey = (code, down) => {
    if (!context.joyKeys || code !== 'ArrowRight') return false;
    context.joyHeld.right = down;
    return true;
  };
  runInContext(part('const consumedKeys', '// --- mouse'), context);
  runInContext(part('function askForUrl', '// Optional in the page shell'), context);
  const key = (target, type, code) => {
    const event = {
      code,
      key: code,
      stopped: false,
      prevented: false,
      stopPropagation: () => (event.stopped = true),
      preventDefault: () => (event.prevented = true),
    };
    target?.listeners[type]?.(event);
    if (!event.stopped) windowKeys[type](event);
    return event;
  };
  const open = () => {
    runInContext("askForUrl('Disk image URL')", context);
    return made.findLast((el) => el.tag === 'dialog');
  };
  return { context, sent, key, open };
}

test('a key held while the URL dialog opens is let go of in the machine', () => {
  const { context, sent, key, open } = dialogPage();
  key(null, 'keydown', 'ShiftLeft');
  context.joyKeys = true;
  key(null, 'keydown', 'ArrowRight');
  assert.equal(context.joyHeld.right, true);
  const dialog = open();
  key(dialog, 'keyup', 'ShiftLeft');
  key(dialog, 'keyup', 'ArrowRight');
  assert.deepEqual(sent, ['ShiftLeft down', 'ShiftLeft up']);
  assert.equal(context.joyHeld.right, false);
});

test('what is typed in the URL dialog stays in it, the key that closes it included', () => {
  const { sent, key, open } = dialogPage();
  const dialog = open();
  key(dialog, 'keydown', 'KeyA');
  key(dialog, 'keyup', 'KeyA');
  // A button is pressed by the release of Space, so that must not be cancelled.
  key(dialog, 'keydown', 'Space');
  assert.equal(key(dialog, 'keyup', 'Space').prevented, false);
  key(dialog, 'keydown', 'Enter');
  key(null, 'keyup', 'Enter'); // the dialog closed on the press
  assert.deepEqual(sent, []);
  key(null, 'keydown', 'Enter');
  key(null, 'keyup', 'Enter');
  assert.deepEqual(sent, ['Enter down', 'Enter up']);
});
