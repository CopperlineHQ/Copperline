// SPDX-License-Identifier: GPL-3.0-or-later

// Makes the ZIP files that the tests open.

import { crc32, deflateRawSync } from 'node:zlib';

// A ZIP of `contents` (name -> text or bytes), as a File.
export async function zipOf(
  contents,
  name = 'test.zip',
  { method = 8, flags = 0, comment = '', localExtra = 0 } = {},
) {
  const parts = [];
  const directory = [];
  let offset = 0;
  for (const [member, data] of Object.entries(contents)) {
    const bytes = Buffer.from(data);
    const packed = method === 8 ? deflateRawSync(bytes) : bytes;
    const title = Buffer.from(member);
    const common = Buffer.alloc(26); // what both headers have in common
    common.writeUInt16LE(20, 0);
    common.writeUInt16LE(flags, 2);
    common.writeUInt16LE(method, 4);
    common.writeUInt32LE(crc32(bytes), 10);
    common.writeUInt32LE(packed.length, 14);
    common.writeUInt32LE(bytes.length, 18);
    common.writeUInt16LE(title.length, 22);
    const local = Buffer.concat([Buffer.from('PK\x03\x04'), common]);
    local.writeUInt16LE(localExtra, 28);
    const entry = Buffer.concat([Buffer.from('PK\x01\x02\x14\x00'), common, Buffer.alloc(14)]);
    entry.writeUInt32LE(offset, 42);
    directory.push(entry, title);
    parts.push(local, title, Buffer.alloc(localExtra), packed);
    offset += 30 + title.length + localExtra + packed.length;
  }
  const entries = Buffer.concat(directory);
  const end = Buffer.alloc(22);
  end.write('PK\x05\x06', 'latin1');
  end.writeUInt16LE(Object.keys(contents).length, 8);
  end.writeUInt16LE(Object.keys(contents).length, 10);
  end.writeUInt32LE(entries.length, 12);
  end.writeUInt32LE(offset, 16);
  end.writeUInt16LE(comment.length, 20);
  return new File([...parts, entries, end, comment], name);
}
