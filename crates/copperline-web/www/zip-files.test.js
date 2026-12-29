// SPDX-License-Identifier: GPL-3.0-or-later

import assert from 'node:assert/strict';
import test from 'node:test';

import { zipOf } from './test-zip.js';
import { isZipFile, zipFiles } from './zip-files.js';

const text = async (part) => new TextDecoder().decode(await part.arrayBuffer());

test('members are read whether stored or compressed, in parts and whole', async () => {
  for (const method of [0, 8]) {
    const options = { method, comment: 'made for a test', localExtra: 9 };
    const zip = await zipOf({ 'Game/a.cue': 'a cue sheet', 'b.bin': '0123456789' }, 'g.zip', options);
    const [cue, bin] = await zipFiles(zip);
    assert.deepEqual([cue.name, cue.size, bin.name, bin.size], ['Game/a.cue', 11, 'b.bin', 10]);
    assert.equal(await text(bin.slice(2, 5)), '234');
    assert.equal(await text(bin.slice(8, 20)), '89');
    assert.equal(await text(cue), 'a cue sheet');
  }
});

test('opening an archive does not read its contents', async () => {
  const zip = await zipOf({ 'track.bin': new Uint8Array(1 << 20) }, 'g.zip', { method: 0 });
  let bytes = 0;
  const watch = (blob) => ({
    name: blob.name,
    size: blob.size,
    slice: (start, end) => watch(blob.slice(start, end)),
    arrayBuffer: () => {
      bytes += blob.size;
      return blob.arrayBuffer();
    },
  });
  const [track] = await zipFiles(watch(zip));
  assert.ok(bytes < 70_000, `${bytes}`);
  const before = bytes;
  assert.equal((await track.slice(4096, 8192).arrayBuffer()).byteLength, 4096);
  assert.equal(bytes - before, 30 + 4096, 'the member header and the part');
});

test('directories and what the desktop adds are left out', async () => {
  const names = ['Game/', 'Game/a.cue', '__MACOSX/Game/._a.cue', 'Game/._b.bin', 'Game/.DS_Store'];
  const zip = await zipOf(Object.fromEntries(names.map((name) => [name, ''])));
  assert.deepEqual((await zipFiles(zip)).map(({ name }) => name), ['Game/a.cue']);
});

test('an archive that cannot be read says why', async () => {
  const contents = { 'a.cue': 'text' };
  await assert.rejects(zipFiles(new File(['not one'], 'x.zip')), /x\.zip is not a ZIP file/);
  await assert.rejects(zipFiles(new File([], 'x.zip')), /not a ZIP file/);
  await assert.rejects(zipFiles(await zipOf(contents, 'x', { flags: 1 })), /encrypted/);
  await assert.rejects(zipFiles(await zipOf(contents, 'x', { method: 12 })), /a\.cue is packed/);
  const good = Buffer.from(await (await zipOf(contents)).arrayBuffer());
  const cut = new File([good.subarray(0, 10), good.subarray(20)], 'x.zip');
  await assert.rejects(async () => (await zipFiles(cut))[0].arrayBuffer(), /damaged|not a ZIP/);
  const spoiled = Buffer.from(good);
  spoiled.fill(0xff, 35, 39);
  const [member] = await zipFiles(new File([spoiled], 'x.zip'));
  await assert.rejects(member.arrayBuffer(), /a\.cue/);
});

test('a ZIP is known by its name', () => {
  assert.equal(isZipFile('Game.ZIP'), true);
  assert.equal(isZipFile('zip'), false);
});
