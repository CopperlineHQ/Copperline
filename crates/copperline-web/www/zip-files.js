// SPDX-License-Identifier: GPL-3.0-or-later

// The files inside a picked ZIP, usable where picked files are. Opening an
// archive reads its directory alone. A member that was stored is then a part
// of the archive on the visitor's disk, read as it is asked for; a compressed
// one is unpacked whole, by the browser, the first time any of it is wanted.
// DOM-free, so it can be tested under Node.

const LOCAL_HEADER = 0x04034b50;
const DIRECTORY_ENTRY = 0x02014b50;
const DIRECTORY_END = 0x06054b50;
const DIRECTORY_END_BYTES = 22;
// The end record is the last thing in the file but for a comment.
const MAX_COMMENT_BYTES = 0xffff;
const MAX_DIRECTORY_BYTES = 16 * 1024 * 1024;
const ENCRYPTED = 1;
const STORED = 0;
const DEFLATED = 8;

export const isZipFile = (name) => /\.zip$/i.test(name);

const read = async (blob, start, end) =>
  new DataView(await blob.slice(start, end).arrayBuffer());

// Names are UTF-8 in most archives whether or not they say so.
function decodeName(bytes) {
  try {
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    return new TextDecoder('latin1').decode(bytes);
  }
}

// What Finder and Explorer add to the archives they write.
const isLitter = (name) =>
  /(^|\/)(__MACOSX\/|\._|\.DS_Store$|Thumbs\.db$|desktop\.ini$)/i.test(name);

// A member, with as much of the File interface as reading one takes.
class ZipMember {
  #archive;
  #entry;
  #contents = null;

  constructor(archive, entry) {
    this.#archive = archive;
    this.#entry = entry;
    this.name = entry.name; // with its directories, separated by /
    this.size = entry.size;
  }

  slice(start, end) {
    return {
      arrayBuffer: async () => (await this.#open()).slice(start, end).arrayBuffer(),
    };
  }

  async arrayBuffer() {
    return (await this.#open()).arrayBuffer();
  }

  #open() {
    this.#contents ??= this.#unpack();
    return this.#contents;
  }

  async #unpack() {
    const { name, size, packedSize, method, offset } = this.#entry;
    const header = await read(this.#archive, offset, offset + 30);
    if (header.byteLength < 30 || header.getUint32(0, true) !== LOCAL_HEADER) {
      throw new Error(`${name}: the ZIP is damaged`);
    }
    // The name and extra field here can differ in length from the directory's.
    const start = offset + 30 + header.getUint16(26, true) + header.getUint16(28, true);
    const packed = this.#archive.slice(start, start + packedSize);
    if (method === STORED) return packed;
    if (typeof DecompressionStream !== 'function') {
      throw new Error('this browser cannot unpack ZIP files; unpack it first');
    }
    let contents;
    try {
      const unpacked = packed.stream().pipeThrough(new DecompressionStream('deflate-raw'));
      // Through a Response, for browsers keep a large blob made this way on
      // disk rather than in memory.
      contents = await new Response(unpacked).blob();
    } catch (e) {
      throw new Error(`${name} could not be unpacked: ${e.message ?? e}`);
    }
    if (contents.size !== size) throw new Error(`${name}: the ZIP is damaged`);
    return contents;
  }
}

// The files in `archive` (a File or Blob), directories and litter left out.
export async function zipFiles(archive) {
  const tailStart = Math.max(0, archive.size - DIRECTORY_END_BYTES - MAX_COMMENT_BYTES);
  const tail = await read(archive, tailStart, archive.size);
  let end = tail.byteLength - DIRECTORY_END_BYTES;
  while (end >= 0 && tail.getUint32(end, true) !== DIRECTORY_END) end--;
  if (end < 0) throw new Error(`${archive.name ?? 'that'} is not a ZIP file`);
  const count = tail.getUint16(end + 10, true);
  const length = tail.getUint32(end + 12, true);
  const start = tail.getUint32(end + 16, true);
  if (count === 0xffff || start === 0xffffffff) {
    throw new Error('ZIP64 archives are not supported; unpack it first');
  }
  if (length > MAX_DIRECTORY_BYTES) throw new Error('the ZIP is damaged');

  const directory = await read(archive, start, start + length);
  const members = [];
  let at = 0;
  for (let n = 0; n < count; n++) {
    if (
      at + 46 > directory.byteLength ||
      directory.getUint32(at, true) !== DIRECTORY_ENTRY
    ) {
      throw new Error('the ZIP is damaged');
    }
    const nameLength = directory.getUint16(at + 28, true);
    if (at + 46 + nameLength > directory.byteLength) throw new Error('the ZIP is damaged');
    const entry = {
      name: decodeName(
        new Uint8Array(directory.buffer, directory.byteOffset + at + 46, nameLength),
      ).replaceAll('\\', '/'),
      method: directory.getUint16(at + 10, true),
      packedSize: directory.getUint32(at + 20, true),
      size: directory.getUint32(at + 24, true),
      offset: directory.getUint32(at + 42, true),
    };
    const flags = directory.getUint16(at + 8, true);
    at +=
      46 + nameLength + directory.getUint16(at + 30, true) + directory.getUint16(at + 32, true);
    if (entry.name.endsWith('/') || isLitter(entry.name)) continue;
    if (flags & ENCRYPTED) throw new Error('the ZIP is encrypted; unpack it first');
    if (entry.method !== STORED && entry.method !== DEFLATED) {
      throw new Error(
        `${entry.name} is packed in a way that is not supported; unpack the ZIP first`,
      );
    }
    if ([entry.size, entry.packedSize, entry.offset].includes(0xffffffff)) {
      throw new Error('ZIP64 archives are not supported; unpack it first');
    }
    members.push(new ZipMember(archive, entry));
  }
  return members;
}
