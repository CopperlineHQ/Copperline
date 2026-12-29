// SPDX-License-Identifier: GPL-3.0-or-later

import assert from 'node:assert/strict';
import test from 'node:test';

import { CdFiles, isDiscFile, mainDiscFile, missingDiscFile } from './cd-files.js';

const named = (...names) => names.map((name) => new File(['0123456789'], name));

// The WebCd interface over a list of parts to ask for.
class FakeCd {
  constructor() {
    this.names = [];
    this.wanted = [];
    this.supplied = [];
  }
  add_file(name, size) {
    this.names.push([name, size]);
    return this.names.length - 1;
  }
  take_requests() {
    return this.wanted.splice(0);
  }
  supply(id, offset, bytes) {
    this.supplied.push([id, offset, new TextDecoder().decode(bytes)]);
  }
}

test('a cue sheet is opened before the images it lists', () => {
  assert.equal(mainDiscFile(named('a.iso', 'track2.wav', 'Game.CUE')).name, 'Game.CUE');
  assert.equal(mainDiscFile(named('game.sub', 'game.chd')).name, 'game.chd');
  assert.equal(mainDiscFile(named('game.iso')).name, 'game.iso');
  assert.equal(isDiscFile('Game.NRG'), true);
  assert.equal(isDiscFile('game.adf'), false);
  assert.equal(isDiscFile('chd'), false);
});

test('a pick that is not one disc says what to choose', () => {
  assert.throws(() => mainDiscFile(named('game.bin')), /\.cue file as well/);
  assert.throws(() => mainDiscFile(named('a.cue', 'b.cue')), /2 discs/);
  assert.throws(() => mainDiscFile(named('game.adf')), /not a CD image/);
});

test('opening a disc reads just the parts asked for, until there is enough', async () => {
  const disc = new CdFiles(FakeCd, named('game.cue', 'game.bin'));
  assert.deepEqual(disc.cd.names, [['game.cue', 10], ['game.bin', 10]]);
  const rounds = [[0, 0, 4], [1, 2, 3, 0, 8, 2]];
  await disc.open(() => {
    if (rounds.length === 0) return true;
    disc.cd.wanted.push(...rounds.shift());
    return false;
  });
  assert.deepEqual(disc.cd.supplied, [[0, 0, '0123'], [1, 2, '234'], [0, 8, '89']]);
  assert.equal(disc.reads.size, 0);
});

test('a file that can no longer be read fails the disc, once', async () => {
  const failures = [];
  const files = named('game.iso');
  files[0].slice = () => ({ arrayBuffer: () => Promise.reject(new Error('gone')) });
  const disc = new CdFiles(FakeCd, files, (e) => failures.push(e.message));
  disc.cd.wanted.push(0, 0, 4, 0, 4, 4);
  await assert.rejects(disc.open(() => false), /gone/);
  assert.deepEqual(failures, ['gone']);
});

test('an image that wants nothing and does not open is an error, not a wait', async () => {
  const disc = new CdFiles(FakeCd, named('game.iso'));
  await assert.rejects(disc.open(() => false), /could not be read/);
});

test('a read that ends after the disc left the drive is dropped', async () => {
  const disc = new CdFiles(FakeCd, named('game.iso'));
  disc.cd.wanted.push(0, 0, 4);
  disc.serve();
  disc.close();
  await Promise.all(disc.reads);
  assert.deepEqual(disc.cd.supplied, []);
});

test('a file the disc lacks is named, whichever way the core reports it', () => {
  const cause = 'not among the files supplied for the disc';
  const insert = new Error(`opening CD image Game (Track 1).bin: ${cause}`);
  assert.equal(missingDiscFile(insert), 'Game (Track 1).bin');
  const restore = `restoring the bus: reopening CD image a.chd: opening CD image a.chd: ${cause}`;
  assert.equal(missingDiscFile(restore), 'a.chd');
  assert.equal(missingDiscFile(new Error('not a readable CHD image')), null);
});

test('the core gets the path of a disc inside a ZIP, the visitor its name', () => {
  const files = named('disc.cue', 'track.bin', 'track.bin');
  const paths = ['Game/disc.cue', 'Game/data/track.bin', 'Game/extra/track.bin'];
  files.forEach((file, i) => Object.defineProperty(file, 'name', { value: paths[i] }));
  const disc = new CdFiles(FakeCd, files);
  assert.equal(disc.path, 'Game/disc.cue');
  assert.equal(disc.main, 'disc.cue');
  assert.deepEqual(disc.cd.names.map(([name]) => name), paths);
});
