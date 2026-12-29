// SPDX-License-Identifier: GPL-3.0-or-later

// What the page needs to know about WHDLoad's files: which of the files a
// visitor picked or dropped are a game and which are Kickstarts for one, and
// what to call a Kickstart that is missing. The game itself is opened by the
// core (WebWhdGame). DOM-free, so it can be tested under Node.

import { isDiscFile } from './cd-files.js';
import { isZipFile, zipFiles } from './zip-files.js';

// More than any package holds: the core unpacks games into memory.
export const MAX_PACKAGE_BYTES = 128 * 1024 * 1024;

const isLhaFile = (name) => /\.(lha|lzh)$/i.test(name);
const isPackage = (name) => isLhaFile(name) || isZipFile(name);

// A ROM dump is one of two sizes, or 11 bytes more when it is encrypted, and
// that says more than its name does.
const ROM_BYTES = [256 * 1024, 512 * 1024];
const isRomImage = ({ size }) =>
  ROM_BYTES.some((bytes) => size === bytes || size === bytes + 11);
const isRomKey = (name) => /(^|\/)rom\.key$/i.test(name);

// Whether every file is a Kickstart or the key to one.
export const areRoms = (files) => files.every((file) => isRomImage(file) || isRomKey(file.name));

// What a drop is: 'whdload', 'cd', or 'other' for everything the page sorts
// out by itself. Games, discs and floppies all come as ZIPs, so what is in
// one decides.
export async function dropKind(files) {
  const names = files.map((file) => file.name);
  if (names.some(isDiscFile)) return 'cd';
  if (names.some(isLhaFile)) return 'whdload';
  for (const file of files.filter(({ name }) => isZipFile(name))) {
    let inside;
    try {
      inside = (await zipFiles(file)).map(({ name }) => name);
    } catch {
      continue; // the drive it goes to reports what is wrong with it
    }
    if (inside.some((name) => /\.slave$/i.test(name))) return 'whdload';
    if (inside.some(isDiscFile)) return 'cd';
  }
  return 'other';
}

// Sort files picked for WHDLoad into { game, roms, key }: at most one
// package, Kickstart images, and the key that encrypted ones come with.
export function sortWhdloadFiles(files) {
  const games = files.filter(({ name }) => isPackage(name));
  const roms = files.filter((file) => !games.includes(file) && isRomImage(file));
  const key = files.find(({ name }) => isRomKey(name)) ?? null;
  if (games.length > 1) throw new Error(`that is ${games.length} games; choose one`);
  const other = files.find((file) => file !== games[0] && file !== key && !roms.includes(file));
  if (other) {
    throw new Error(`${other.name} is neither a WHDLoad game (.lha or .zip) nor a Kickstart ROM`);
  }
  if (games[0]?.size > MAX_PACKAGE_BYTES) throw new Error(`${games[0].name}: file too large`);
  return { game: games[0] ?? null, roms, key };
}

// The version of a Kickstart image, from its header: 34 is 1.3, 40 is 3.1.
export function kickstartVersion(bytes) {
  const swapped = bytes[2] === 0xf9 && bytes[3] === 0x4e; // an EPROM dump
  return swapped ? (bytes[13] << 8) | bytes[12] : (bytes[12] << 8) | bytes[13];
}

const RELEASES = { 33: '1.2', 34: '1.3', 36: '2.0', 37: '2.04', 39: '3.0', 40: '3.1' };

// The core names the missing images the way WHDLoad does (kick34005.A500,
// with its size and checksum), any one of which will do. Put the releases
// they are known by in front.
export function describeKickstart(missing) {
  const versions = [...missing.matchAll(/(\d{2})\d{3}(?!\d)/g)].map((match) => match[1]);
  const releases = [...new Set(versions.map((version) => RELEASES[version]).filter(Boolean))];
  return `Kickstart ${releases.length ? `${releases.join(' or ')}: ` : ''}${missing}`;
}

export const sameBytes = (a, b) =>
  a === b || (!!a && !!b && a.length === b.length && a.every((byte, i) => byte === b[i]));
