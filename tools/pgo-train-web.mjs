#!/usr/bin/env node
// SPDX-License-Identifier: GPL-3.0-or-later
// Run the training workloads for a profile-guided (PGO) browser bundle.
//
// usage: node tools/pgo-train-web.mjs PKG_DIR PROFILE_DIR
//
// PKG_DIR holds a wasm-bindgen bundle built with -Cprofile-generate and
// linked with the counter runtime in tools/pgo-web-runtime.rs. Each workload
// below runs in its own instance of the module and leaves its execution
// counts in PROFILE_DIR as one raw profile for llvm-profdata to merge.
// tools/pgo-build-web.sh calls this between its two builds; see
// docs/internals/jit-performance.md ("The browser bundle").
//
// The browser counterpart of tools/pgo-train.sh: the same AROS boots and
// timing-test probes, on the machines the page offers (WebEmu.models) and
// through the calls the page makes, one animation frame at a time. There is
// no JIT in the browser, and nothing here can start a program the way --run
// does, so those workloads have no counterpart.
//
// Time is a synthetic clock, so a run is deterministic and goes as fast as
// the host allows. A workload that fails stops the build.
//
// Environment:
//   PGO_TRAIN_JOBS   workloads to keep going at once (default: CPU count)
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { availableParallelism } from 'node:os';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { Worker, isMainThread, parentPort, workerData } from 'node:worker_threads';

const root = fileURLToPath(new URL('../', import.meta.url));

const BOOT_SECONDS = 20;
const BOOTS = [['A500', 'PAL'], ['A500', 'NTSC'], ['A1200', 'PAL'], ['CD32', 'PAL']];

// PROBE SECONDS MODEL, as in tools/pgo-train.sh: AROS hands over to the boot
// block about 11 seconds in and a probe's display has settled by 16.
const PROBES = `
test                32 A500
cia-movem-irq       16 A500
bltbench-disjoint   16 A500
bltprobe-pace       16 A500
bltprobe-fillasc    16 A500
bltprobe-linezero   16 A500
bltprobe-final-d    16 A1200
audprobe-en         16 A500
copprobe-eol        16 A500
ddfprobe-cc3        16 A500
ddfprobe            16 A500
ddfprobe-hscroll    16 A500
ddfprobe-sprmulti   16 A500
sprprobe-dpfpri     16 A500
clxprobe            16 A500
vdiwprobe-lace      16 A500
hamprobe-prediw     16 A500
ehbprobe-kill       16 A500
agaplanes           16 A1200
agafetch-mode       16 A1200
agafine-scroll      16 A1200
ddfprobe-agafold2   16 A1200
hamprobe-ham8       16 A1200
hamprobe-aga6       16 A1200
dpfprobe-aga        16 A1200
agashres-sprites    16 A1200
sprprobe-banks      16 A1200
dblpal-hires-lace   16 A1200
bfprobe             16 A1200
rdprobe             16 A1200
accelprobe          16 A1200
`;

const ADF_SIZE = 901120;
const BOOT_BLOCK_SIZE = 1024;

// The disk timing-test/make_adf.py builds: the boot block with its checksum
// at offset 4, then the probe.
function makeAdf(boot, program) {
  if (boot.length > BOOT_BLOCK_SIZE || BOOT_BLOCK_SIZE + program.length > ADF_SIZE) {
    throw new Error('the probe does not fit on a disk');
  }
  const adf = new Uint8Array(ADF_SIZE);
  adf.set(boot, 0);
  adf.set(program, BOOT_BLOCK_SIZE);
  const view = new DataView(adf.buffer);
  view.setUint32(4, 0);
  let sum = 0;
  for (let at = 0; at < BOOT_BLOCK_SIZE; at += 4) {
    sum += view.getUint32(at);
    if (sum > 0xffffffff) sum = (sum % 0x100000000) + 1;
  }
  view.setUint32(4, ~sum >>> 0);
  return adf;
}

// Copy the counters out of linear memory in LLVM's raw profile format, what
// compiler-rt's runtime writes at exit on targets that have one. Both the
// header and the per-function record change with the format version
// (INSTR_PROF_RAW_HEADER and INSTR_PROF_DATA in LLVM's
// llvm/ProfileData/InstrProfData.inc). `record` is the size of a record with
// 32-bit pointers; `uniform` is the header's words on uniform counters, a
// GPU feature that is always empty here.
const LAYOUTS = new Map([
  [10n, { record: 48, uniform: [] }], // LLVM 22
  [11n, { record: 56, uniform: [0n, 0n, 0n] }], // LLVM 23
]);
const MAGIC_32 = 0xff6c70726f665281n; // "\xfflprofR\x81"
function rawProfile(wasm) {
  const at = (which) => wasm.copperline_profile_section(which) >>> 0;
  const memory = new Uint8Array(wasm.memory.buffer);
  const [data, dataEnd, counters, countersEnd, names, namesEnd] = [0, 1, 2, 3, 4, 5].map(at);
  const version = new DataView(wasm.memory.buffer).getBigUint64(at(6), true);
  // The top byte of the version holds variant flags (IR-level profile).
  const layout = LAYOUTS.get(version & 0x00ffffffffffffffn);
  if (!layout) {
    throw new Error(`rustc's LLVM writes raw profile version ${version & 0xffffn}, which this `
      + 'tool does not know: add its layout to LAYOUTS from that LLVM\'s InstrProfData.inc');
  }
  if ((dataEnd - data) % layout.record !== 0) {
    throw new Error('the profile data section is not a whole number of records');
  }
  const pointer = (value) => BigInt(value >>> 0);
  const header = [
    MAGIC_32,
    version,
    0n, // binary ids
    BigInt((dataEnd - data) / layout.record),
    0n, // padding before the counters
    BigInt((countersEnd - counters) / 8),
    0n, // padding after the counters
    0n, // bitmap bytes
    0n, // padding after the bitmap
    ...layout.uniform,
    BigInt(namesEnd - names),
    pointer(counters - data),
    pointer(0 - data), // no bitmap section
    pointer(names),
    0n, // vtables
    0n, // vtable names
    2n, // IPVK_Last
  ];
  const sections = [[data, dataEnd], [counters, countersEnd], [names, namesEnd]];
  const body = sections.reduce((bytes, [from, to]) => bytes + to - from, 0);
  const raw = new Uint8Array(Math.ceil((header.length * 8 + body) / 8) * 8);
  const view = new DataView(raw.buffer);
  header.forEach((word, index) => view.setBigUint64(index * 8, word, true));
  let end = header.length * 8;
  for (const [from, to] of sections) {
    raw.set(memory.subarray(from, to), end);
    end += to - from;
  }
  return raw;
}

// wasm-bindgen reads the crate's types by interpreting `describe` functions
// at build time, then drops them. An instrumented build's profile records
// hold every function's address, which keeps those functions, and the
// imports they call, in the module. The glue knows nothing of the imports.
// Supply them; nothing calls them once the bundle is built.
function stubDescriptors(module) {
  const left = WebAssembly.Module.imports(module)
    .filter((entry) => entry.module === '__wbindgen_placeholder__');
  const stubs = Object.fromEntries(left.map(({ name }) => [name, () => {
    throw new Error(`${name} was called at run time`);
  }]));
  const instantiate = WebAssembly.instantiate;
  WebAssembly.instantiate = (source, imports) => (
    instantiate(source, { ...imports, __wbindgen_placeholder__: stubs }));
}

async function runWorkload({ pkg, out, name, model, video, seconds, probe }) {
  const glue = await readFile(`${pkg}/copperline_web.js`, 'utf8');
  const { default: init, WebEmu } = await import(
    `data:text/javascript;base64,${Buffer.from(glue).toString('base64')}`);
  const module = await WebAssembly.compile(await readFile(`${pkg}/copperline_web_bg.wasm`));
  stubDescriptors(module);
  const wasm = await init({ module_or_path: module });
  const asset = async (path) => new Uint8Array(await readFile(resolve(root, path)));
  const emu = new WebEmu(model, video);
  emu.load_rom(await asset('assets/aros/aros-amiga-m68k-rom.bin'),
    await asset('assets/aros/aros-amiga-m68k-ext.bin'));
  if (probe) {
    const adf = makeAdf(await asset('timing-test/boot.bin'), await asset(`timing-test/${probe}.bin`));
    emu.insert_floppy(0, adf, `${probe}.adf`);
  }
  // One 60 Hz animation frame per step, as the page drives it.
  let samples = 0;
  for (let tick = 0; emu.emulated_seconds() < seconds; tick++) {
    if (tick > seconds * 120) throw new Error('emulated time is not advancing');
    emu.run(tick * (1000 / 60), 8);
    samples += emu.take_audio().length;
  }
  if (samples === 0 || emu.presentation_revision() === 0) {
    throw new Error('the run produced no audio or no picture');
  }
  await writeFile(`${out}/${name}.profraw`, rawProfile(wasm));
}

async function main() {
  if (process.argv.length !== 4) {
    console.error('usage: node tools/pgo-train-web.mjs PKG_DIR PROFILE_DIR');
    process.exit(2);
  }
  const pkg = resolve(process.argv[2]);
  const out = resolve(process.argv[3]);
  await mkdir(out, { recursive: true });
  const work = BOOTS.map(([model, video]) => (
    { name: `boot-${model}-${video}`, model, video, seconds: BOOT_SECONDS }));
  for (const line of PROBES.trim().split('\n')) {
    const [probe, seconds, model] = line.trim().split(/\s+/);
    work.push({ name: `${probe}-${model}`, model, video: 'PAL', seconds: Number(seconds), probe });
  }
  const total = work.length;
  const jobs = Number(process.env.PGO_TRAIN_JOBS) || availableParallelism();
  let failed = 0;
  const lane = async () => {
    for (let item = work.shift(); item; item = work.shift()) {
      const { name } = item;
      await new Promise((done) => {
        const worker = new Worker(fileURLToPath(import.meta.url), {
          workerData: { ...item, pkg, out },
          stdout: true,
          stderr: true,
        });
        // The machine logs its boot to the console: worth seeing only when
        // the run goes wrong.
        let log = '';
        for (const stream of [worker.stdout, worker.stderr]) {
          stream.on('data', (chunk) => { log += chunk; });
        }
        let finished = false;
        worker.on('message', () => { finished = true; });
        worker.on('error', (error) => console.error(`error: training run ${name}: ${error.stack ?? error}`));
        worker.on('exit', () => {
          if (!finished) {
            failed += 1;
            console.error(log.split('\n').slice(-12).join('\n'));
          }
          done();
        });
      });
    }
  };
  await Promise.all(Array.from({ length: Math.min(jobs, total) }, lane));
  if (failed) {
    console.error(`error: ${failed} of ${total} training runs failed`);
    process.exit(1);
  }
  console.log(`==> Browser PGO training done: ${total} runs`);
}

if (isMainThread) {
  await main();
} else {
  await runWorkload(workerData);
  parentPort.postMessage('done');
}
