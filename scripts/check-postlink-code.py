#!/usr/bin/env python3
"""Require code/initialized mapped section identity after Mach-O postprocessing."""
import argparse
import hashlib
import json
from pathlib import Path
import struct


def sections(path):
    data = path.read_bytes()
    if data[:4] != b'\xcf\xfa\xed\xfe':
        raise ValueError('Expected a little-endian 64-bit Mach-O image')
    count = struct.unpack_from('<I', data, 16)[0]
    offset = 32
    result = {}
    for _ in range(count):
        command, length = struct.unpack_from('<II', data, offset)
        if command == 0x19:
            _, _, _, _, _, _, protection, nsects, _ = struct.unpack_from('<16sQQQQiiII', data, offset + 8)
            for index in range(nsects):
                name, segment, address, size, start, _, _, _, flags, _, _, _ = struct.unpack_from(
                    '<16s16sQQIIIIIIII', data, offset + 72 + index * 80)
                if not protection or (flags & 0xff) in (1, 12, 18):
                    continue
                key = segment.rstrip(b'\0').decode() + ',' + name.rstrip(b'\0').decode()
                payload = data[start:start + size]
                if len(payload) != size:
                    raise ValueError('Truncated section: ' + key)
                result[key] = dict(address=address, bytes=size, sha256=hashlib.sha256(payload).hexdigest())
        if length < 8:
            raise ValueError('Invalid Mach-O load command')
        offset += length
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--before', type=Path, required=True)
    parser.add_argument('--after', type=Path, required=True)
    args = parser.parse_args()
    before, after = sections(args.before), sections(args.after)
    if before != after:
        changed = sorted(key for key in before.keys() | after.keys() if before.get(key) != after.get(key))
        raise SystemExit('Post-link processing changed initialized sections: ' + ', '.join(changed))
    print(json.dumps(dict(initialized_sections_identical=True, sections=len(before),
                          section_bytes=sum(row['bytes'] for row in before.values()))))


if __name__ == '__main__':
    main()
