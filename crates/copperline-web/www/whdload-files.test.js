// SPDX-License-Identifier: GPL-3.0-or-later

import assert from 'node:assert/strict';
import test from 'node:test';

import {
  areRoms,
  describeKickstart,
  dropKind,
  kickstartVersion,
  sameBytes,
  sortWhdloadFiles,
} from './whdload-files.js';
import { zipOf } from './test-zip.js';

const file = (name, size = 10) => ({ name, size });
const KB = 1024;

test('a drop goes where its contents belong', async () => {
  const zip = (...names) => zipOf(Object.fromEntries(names.map((name) => [name, 'x'])));
  assert.equal(await dropKind([file('Game_v1.2.LHA')]), 'whdload');
  assert.equal(await dropKind([await zip('Game/Game.Slave', 'Game/disk.1')]), 'whdload');
  assert.equal(await dropKind([await zip('disc.cue', '02.mp3')]), 'cd');
  assert.equal(await dropKind([file('disc.cue'), file('disc.bin')]), 'cd');
  assert.equal(await dropKind([await zip('disk.adf')]), 'other');
  assert.equal(await dropKind([new File(['?'], 'broken.zip')]), 'other');
  assert.equal(await dropKind([file('kick.rom', 512 * KB)]), 'other');
});

test('a game and its Kickstarts are told apart by what they are', () => {
  const picked = [
    file('Game.lha', 900 * KB),
    file('kick13', 256 * KB),
    file('amiga-os-310-a1200.rom', 512 * KB + 11),
    file('rom.key', 1544),
  ];
  const { game, roms, key } = sortWhdloadFiles(picked);
  assert.deepEqual([game, roms, key], [picked[0], [picked[1], picked[2]], picked[3]]);
  assert.equal(sortWhdloadFiles([file('Big.lha', 512 * KB)]).roms.length, 0);
  assert.throws(() => sortWhdloadFiles([file('a.lha'), file('b.zip')]), /2 games/);
  assert.throws(() => sortWhdloadFiles([file('readme.txt')]), /readme\.txt is neither/);
  assert.throws(() => sortWhdloadFiles([file('a.lha', 2 ** 30)]), /too large/);
  assert.equal(areRoms([file('kick13', 256 * KB), file('rom.key')]), true);
  assert.equal(areRoms([file('disk.adf', 880 * KB)]), false);
});

test('a Kickstart is known by its header, in either byte order', () => {
  const header = [0x11, 0x14, 0x4e, 0xf9, 0, 0xf8, 0, 2, 0, 0, 0xff, 0xff, 0, 40, 0, 68];
  assert.equal(kickstartVersion(Uint8Array.from(header)), 40);
  const swapped = header.map((_, i) => header[i ^ 1]);
  assert.equal(kickstartVersion(Uint8Array.from(swapped)), 40);
});

test('a missing Kickstart goes by the name people know', () => {
  const one = 'kick34005.A500 (256 KiB, CRC16 $F9E3)';
  assert.equal(describeKickstart(one), `Kickstart 1.3: ${one}`);
  const both = `kick33180.A500 (256 KiB, CRC16 $1234), ${one}`;
  assert.equal(describeKickstart(both), `Kickstart 1.2 or 1.3: ${both}`);
  assert.equal(describeKickstart('custom (512 KiB, CRC16 $0000)'), 'Kickstart custom (512 KiB, CRC16 $0000)');
});

test('byte arrays compare by contents', () => {
  assert.equal(sameBytes(Uint8Array.of(1, 2), Uint8Array.of(1, 2)), true);
  assert.equal(sameBytes(Uint8Array.of(1, 2), Uint8Array.of(1, 3)), false);
  assert.equal(sameBytes(Uint8Array.of(1), null), false);
});
