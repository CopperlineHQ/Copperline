// SPDX-License-Identifier: GPL-3.0-or-later

// The page's half of a CD: the image files a visitor picked, read a part at
// a time as the emulated drive asks for them (WebCd). A picked File is a
// handle to the file on the visitor's disk, and slicing it reads only the
// slice, so a 600 MB disc costs the page the few megabytes the core caches.
// DOM-free, so it can be tested under Node.

import { isZipFile, zipFiles } from './zip-files.js';

// The files that name a whole disc, the most specific first: a cue sheet
// beside an ISO describes the audio tracks the ISO alone does not have.
const DISC_TYPES = ['cue', 'chd', 'nrg', 'iso'];

const extension = (name) => /\.([^.]+)$/.exec(name)?.[1].toLowerCase() ?? '';

export function isDiscFile(name) {
  return DISC_TYPES.includes(extension(name));
}

// The picked files, with the contents of a ZIP in place of the ZIP. A disc
// can be forty files, which are easier to keep and to pick as one.
export async function discFiles(files) {
  const contents = files.map((file) => (isZipFile(file.name) ? zipFiles(file) : [file]));
  return (await Promise.all(contents)).flat();
}

// Which of the picked files to open. The others are what it refers to.
export function mainDiscFile(files) {
  for (const type of DISC_TYPES) {
    const match = files.filter((file) => extension(file.name) === type);
    if (match.length > 1) {
      throw new Error(`that is ${match.length} discs (.${type}); choose the files of one`);
    }
    if (match.length === 1) return match[0];
  }
  throw new Error(
    files.some((file) => /^(bin|img|wav|mp3|sub)$/.test(extension(file.name)))
      ? 'choose the .cue file as well, together with the files it lists'
      : 'not a CD image: choose a .cue with the files it lists, a .zip of them, ' +
        'or a .chd, .nrg or .iso',
  );
}

// The file the core says it was not given, from its report of a disc or a
// save state it could not open; null when something else is wrong.
export function missingDiscFile(error) {
  return (
    /.*opening CD image (.+): not among the files supplied for the disc/.exec(
      String(error?.message ?? error),
    )?.[1] ?? null
  );
}

export class CdFiles {
  // `WebCd` is the class of the wasm bundle in use, `files` the picked
  // files. `onFailure(error)` hears of a file that stops being readable
  // (moved, edited or on a drive that went away) while the disc is in use.
  constructor(WebCd, files, onFailure = () => {}) {
    // Inside a ZIP the files have directories, and may share a name but for
    // those. `path` is for the core and `main` for people.
    this.path = mainDiscFile(files).name;
    this.main = this.path.split('/').pop();
    this.cd = new WebCd();
    this.files = new Map();
    for (const file of files) this.files.set(this.cd.add_file(file.name, file.size), file);
    this.reads = new Set();
    this.failure = null;
    this.closed = false;
    this.onFailure = onFailure;
  }

  // Start reading everything the core has asked for since the last call.
  serve() {
    if (this.closed) return;
    const wanted = this.cd.take_requests();
    for (let i = 0; i < wanted.length; i += 3) {
      const read = this.#read(wanted[i], wanted[i + 1], wanted[i + 2]);
      this.reads.add(read);
      read.then(() => this.reads.delete(read));
    }
  }

  async #read(id, offset, length) {
    try {
      const part = await this.files.get(id).slice(offset, offset + length).arrayBuffer();
      if (!this.closed) this.cd.supply(id, offset, new Uint8Array(part));
    } catch (e) {
      if (this.failure || this.closed) return;
      this.failure = e;
      this.onFailure(e);
    }
  }

  // Do something that opens the disc: `attempt` returns false for as long
  // as parts of the files have to be read first.
  async open(attempt) {
    while (!attempt()) {
      this.serve();
      if (this.reads.size === 0) throw new Error(`${this.main} could not be read`);
      await Promise.all(this.reads);
      if (this.failure) throw this.failure;
    }
  }

  // The disc is out of the drive: reads still under way go nowhere.
  close() {
    this.closed = true;
  }
}
