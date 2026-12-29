// SPDX-License-Identifier: GPL-3.0-or-later

// Telling the CD32's two ROMs apart. Its Kickstart answers at $F80000 like
// any other, and an extended ROM with the CD drivers at $E00000; dumps come
// as two files or as one of both. File names say nothing reliable, but
// every resident module in a ROM carries its own address (the RomTag's
// rt_MatchTag), which gives away where the image belongs. DOM-free, so it
// can be tested under Node.

const WINDOW = 512 * 1024;
const RT_MATCHWORD = 0x4afc;
const EXTENDED_BASE = 0xe00000;

// Whether a 512 KiB image is linked for the extended ROM's address. EPROM
// programmer dumps have the bytes of every word swapped.
function isExtendedRom(bytes) {
  if (bytes.length !== WINDOW) return false;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  for (const swapped of [false, true]) {
    const word = (offset) => view.getUint16(offset, swapped);
    for (let offset = 0; offset + 6 <= WINDOW; offset += 2) {
      if (word(offset) !== RT_MATCHWORD) continue;
      if (word(offset + 2) * 0x10000 + word(offset + 4) === EXTENDED_BASE + offset) return true;
    }
  }
  return false;
}

// Sort ROM images ({ bytes, name }) into { main, ext }, either of which is
// null when it is not among them. A dump of both ROMs is taken apart.
export function sortRomImages(images) {
  const sorted = { main: null, ext: null };
  const put = (image) => {
    const part = isExtendedRom(image.bytes) ? 'ext' : 'main';
    if (sorted[part]) {
      throw new Error(`${sorted[part].name} and ${image.name} go in the same socket; choose one`);
    }
    sorted[part] = image;
  };
  for (const { bytes, name } of images) {
    const halves = [bytes.slice(0, WINDOW), bytes.slice(WINDOW)];
    if (bytes.length === 2 * WINDOW && halves.filter(isExtendedRom).length === 1) {
      for (const half of halves) put({ bytes: half, name });
    } else {
      put({ bytes, name });
    }
  }
  return sorted;
}
