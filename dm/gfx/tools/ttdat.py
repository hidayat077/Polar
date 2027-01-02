"""TT Games' DAT indices (CC4 v2 and legacy v-7) and shader members.

CC4 v2: the DAT's little-endian pointer names a big-endian .CC40TAD index. Name
records form a folder tree, while FNV-1a hashes map full names to the sorted
file records. Legacy v-7 (LEGO Jurassic World): the same pointer names a
little-endian index with version -7, packed byte offsets in file flags, and
signed leaf name links (-file_id). Only requested members are read. Layout
reference:
https://github.com/linterniGamer/Tt-Games-quickbms-scripts/blob/main/files/ttgames_TSS.bms
"""
import struct
import zlib
from romfs import open

MAGIC = b'.CC40TAD'
MAX_TABLE = 64 << 20
MAX_MEMBER = 64 << 20


def _range(offset, size, end, what):
    if offset < 0 or size < 0 or offset > end or size > end - offset:
        raise ValueError(f'{what}: range {offset:#x}+{size:#x} exceeds {end:#x} bytes')


def index_header(f):
    """(index offset, length, header), or None for a different DAT format."""
    f.seek(0, 2); size = f.tell(); f.seek(0); h = f.read(8)
    if len(h) < 8: return None
    offset, length = struct.unpack('<II', h)
    if offset & 0x80000000: offset = ((offset ^ 0xffffffff) + 1) << 8
    if offset < 8 or offset > size - 12: return None
    f.seek(offset); header = f.read(32)
    is_cc4 = header[4:12] == MAGIC
    if not is_cc4 and (len(header) < 8 or struct.unpack_from('<i', header, 0)[0] != -7): return None
    what = 'CC4 index' if is_cc4 else 'DAT v-7 index'
    if len(header) < 32: raise ValueError(f'{what}: truncated header')
    _range(offset, length, size, what)
    if not 32 <= length <= MAX_TABLE: raise ValueError(f'{what}: invalid length {length}')
    return offset, length, header


def needs_oodle(path):
    """Probe shader members for OODL framing. The splitter reports damaged archives."""
    try:
        shaders = entries(path)
        if shaders:
            with open(path, 'rb') as f:
                for _, offset, stored, _ in shaders:
                    if stored >= 4:
                        f.seek(offset)
                        if f.read(4) == b'OODL': return True
    except (OSError, ValueError):
        pass
    return False


def name_hash(name):
    value = 0xcbf29ce484222325
    for byte in name.replace('/', '\\').lstrip('\\').upper().encode('utf-8'):
        value = ((value ^ byte) * 1099511628211) & 0xffffffffffffffff
    return value


def _entries_v7(f, path, offset, length, h):
    ver, count = struct.unpack_from('<iI', h, 0)
    if ver != -7: raise ValueError(f'{path}: unsupported TT Games DAT version {ver}')
    names_at = 8 + 16 * count
    _range(8, 16 * count + 4, length, 'DAT v-7 file records')
    f.seek(offset); data = f.read(length)
    if len(data) != length: raise ValueError(f'{path}: truncated DAT v-7 index')
    names = struct.unpack_from('<I', data, names_at)[0]
    rows_at = names_at + 4
    strings_at = rows_at + 12 * names
    _range(rows_at, 12 * names + 4, length, 'DAT v-7 name records')
    strings = struct.unpack_from('<I', data, strings_at)[0]
    str_base = strings_at + 4
    _range(str_base, strings, length, 'DAT v-7 name strings')
    rows = [struct.unpack_from('<hhII', data, rows_at + 12 * i) for i in range(names)]
    parents = {par for _, _, _, par in rows[1:]}
    for par in parents:
        if par >= names: raise ValueError(f'{path}: DAT v-7 parent {par} out of bounds')
    path_cache = {0: ''}

    def full_path(idx):
        if idx in path_cache: return path_cache[idx]
        parts, cur, steps = [], idx, 0
        while cur > 0:
            if steps >= names or cur >= names: raise ValueError(f'{path}: invalid DAT v-7 parent chain at {idx}')
            _, _, soff, par = rows[cur]
            _range(soff, 1, strings, 'DAT v-7 name')
            end = data.find(b'\0', str_base + soff, str_base + strings)
            if end < 0: raise ValueError(f'{path}: unterminated DAT v-7 name')
            parts.append(data[str_base + soff:end].decode('utf-8'))
            if par == cur: raise ValueError(f'{path}: cyclic DAT v-7 parent at {cur}')
            cur = par; steps += 1
        full = '/'.join(reversed(parts))
        if len(full) > 4096: raise ValueError(f'{path}: DAT v-7 path exceeds 4096 characters')
        path_cache[idx] = full
        return full

    seen, out = set(), []
    for i in range(1, names):
        if i in parents: continue
        nxt = rows[i][0]
        if nxt > 0: raise ValueError(f'{path}: DAT v-7 leaf {i} has positive file link {nxt}')
        fid = -nxt
        if fid >= count: raise ValueError(f'{path}: DAT v-7 file index {fid} out of bounds')
        if fid in seen: raise ValueError(f'{path}: duplicate DAT v-7 file index {fid}')
        seen.add(fid)
        full = full_path(i)
        if not full.lower().endswith('.nnx_shaders'): continue
        packed_off, stored, raw, flags = struct.unpack_from('<IIII', data, 8 + 16 * fid)
        at = (packed_off << 8) | (flags >> 24)
        _range(at, stored, offset, f'{path}/{full}')
        if not 0 < raw <= MAX_MEMBER: raise ValueError(f'{path}/{full}: invalid shader member length {raw}')
        if not 0 < stored <= MAX_MEMBER * 2: raise ValueError(f'{path}/{full}: invalid stored shader length {stored}')
        out.append((full, at, stored, raw))
    return out


def entries(path):
    """Shader members as (name, offset, stored length, decoded length).
    Unrecognized archives return None. Recognized invalid indices fail before
    any member is decoded. No archive path is materialized on the filesystem.
    """
    with open(path, 'rb') as f:
        header = index_header(f)
        if header is None: return None
        offset, length, h = header
        if h[4:12] != MAGIC:
            return _entries_v7(f, path, offset, length, h)
        hlen, _, kind, version, count, names, strings = struct.unpack('>I8si4I', h)
        if version != 2 or kind != -13: raise ValueError(f'{path}: unsupported CC4 version {version}, layout {kind}')
        if hlen + 4 != length: raise ValueError(f'{path}: CC4 index length disagrees with its header')
        names_at = 32 + strings + 4
        files_at = names_at + 12 * names + 8
        hashes_at = files_at + 16 * count
        _range(32, strings, length, 'CC4 name strings')
        _range(names_at, 12 * names + 8, length, 'CC4 name records')
        _range(files_at, 24 * count, length, 'CC4 files and hashes')
        f.seek(offset); data = f.read(length)
    if len(data) != length: raise ValueError(f'{path}: truncated CC4 index')
    if struct.unpack_from('>iI', data, files_at - 8) != (kind, count): raise ValueError(f'{path}: CC4 file counts disagree')
    hashes = {}
    for i in range(count):
        key = struct.unpack_from('>Q', data, hashes_at + 8 * i)[0]
        if key in hashes: raise ValueError(f'{path}: duplicate CC4 file hash')
        hashes[key] = i
    folders, out = {0: ''}, []
    for i in range(names):
        no, parent, _, _, file_id = struct.unpack_from('>I4H', data, names_at + 12 * i)
        if no == 0xffffffff: continue
        _range(no, 1, strings, 'CC4 name')
        end = data.find(b'\0', 32 + no, 32 + strings)
        if end < 0: raise ValueError(f'{path}: unterminated CC4 name')
        if parent not in folders: raise ValueError(f'{path}: CC4 name {i} has an unknown parent {parent}')
        name = data[32 + no:end].decode('utf-8')
        full = folders[parent] + name
        if len(full) > 4096: raise ValueError(f'{path}: CC4 path exceeds 4096 characters')
        if not file_id and i != names - 1:
            folders[i] = full + '/'; continue
        if not full.lower().endswith('.nnx_shaders'): continue
        key = name_hash(full)
        if key not in hashes: raise ValueError(f'{path}/{full}: no matching CC4 file hash')
        encoded, stored, raw = struct.unpack_from('>QII', data, files_at + 16 * hashes[key])
        at = encoded & 0x00ffffffffffffff   # top byte carries the packing flags, not the file address
        raw &= 0x7fffffff
        _range(at, stored, offset, f'{path}/{full}')
        if not 0 < raw <= MAX_MEMBER: raise ValueError(f'{path}/{full}: invalid shader member length {raw}')
        if not 0 < stored <= MAX_MEMBER * 2: raise ValueError(f'{path}/{full}: invalid stored shader length {stored}')
        out.append((full, at, stored, raw))
    return out


def _inflate_dflt(data, size, name):
    # The DLC's DFLT chunks each contain one final DEFLATE block. Its
    # dynamic Huffman type is 0 instead of 2. Fixed Huffman keeps type 1.
    header = data[0] & 7
    if header == 1:
        data = bytes([data[0] | 4]) + data[1:]
    elif header != 3:
        raise ValueError(f'{name}: unsupported DFLT block header {header:#x}')
    decoder = zlib.decompressobj(-15)
    try:
        out = decoder.decompress(data, size + 1)
    except zlib.error as exc:
        raise ValueError(f'{name}: invalid DFLT stream') from exc
    if not decoder.eof or decoder.unused_data or len(out) != size:
        raise ValueError(f'{name}: DFLT stream disagrees with its chunk length')
    return out


def _inflate_rfpk(data, size, name):
    """Decode TT's headerless RFPK bytecode within the enclosing chunk lengths."""
    out = bytearray()
    pos = 0
    while pos < len(data):
        op = data[pos]
        pos += 1
        distance = match = 0
        if op < 0x80:
            if pos >= len(data): raise ValueError(f'{name}: truncated RFPK command')
            literal = (op >> 2) & 3
            match = (op >> 4) + 3
            distance = ((op & 3) << 8) + data[pos] + 1
            pos += 1
        elif op < 0xc0:
            if pos + 2 > len(data): raise ValueError(f'{name}: truncated RFPK command')
            hi, lo = data[pos:pos + 2]
            literal = hi >> 6
            match = (op & 63) + 4
            distance = ((hi & 63) << 8) + lo + 1
            pos += 2
        elif op < 0xe0:
            if pos + 3 > len(data): raise ValueError(f'{name}: truncated RFPK command')
            hi, lo, extra = data[pos:pos + 3]
            literal = (op >> 3) & 3
            match = ((op & 7) << 7) + extra + 5
            distance = (hi << 8) + lo + 1
            pos += 3
        elif op < 0xfc:
            literal = 4 * (op - 0xdf)
        else:
            literal = op & 3

        if pos + literal > len(data): raise ValueError(f'{name}: truncated RFPK literals')
        if len(out) + literal + match > size: raise ValueError(f'{name}: RFPK output exceeds chunk length')
        out.extend(data[pos:pos + literal])
        pos += literal
        if match:
            start = len(out) - distance
            if start < 0: raise ValueError(f'{name}: invalid RFPK backreference')
            seed = out[start:start + min(distance, match)]
            repeats, tail = divmod(match, len(seed))
            out.extend(seed * repeats)
            out.extend(seed[:tail])
    if len(out) != size: raise ValueError(f'{name}: RFPK output disagrees with chunk length')
    return bytes(out)


def read(f, entry, decode):
    """Decode a bounded member, using the game's own Oodle for OODL chunks."""
    name, offset, stored, size = entry
    f.seek(offset); tag = f.read(4); f.seek(offset)
    if tag not in (b'OODL', b'DFLT', b'RFPK'):
        if stored != size: raise ValueError(f'{name}: unsupported TT Games compression {tag!r}')
        data = f.read(size)
        if len(data) != size: raise ValueError(f'{name}: truncated stored member')
        return data
    codec = tag.decode('ascii')
    remaining, out = stored, bytearray()
    while remaining:
        if remaining < 12: raise ValueError(f'{name}: truncated {codec} header')
        header = f.read(12)
        if len(header) != 12: raise ValueError(f'{name}: truncated {codec} header')
        magic, packed, raw = struct.unpack('<4sII', header)
        if magic != tag or not packed or not raw or packed > min(remaining - 12, MAX_MEMBER) or raw > size - len(out):
            raise ValueError(f'{name}: invalid {codec} chunk header')
        data = f.read(packed)
        if len(data) != packed: raise ValueError(f'{name}: truncated {codec} chunk')
        if packed == raw:
            chunk = data
        elif tag == b'DFLT':
            chunk = _inflate_dflt(data, raw, name)
        elif tag == b'RFPK':
            chunk = _inflate_rfpk(data, raw, name)
        else:
            chunk = decode(data, raw)
        if len(chunk) != raw: raise ValueError(f'{name}: Oodle returned the wrong length')
        out += chunk; remaining -= 12 + packed
    if len(out) != size: raise ValueError(f'{name}: {codec} decoded length disagrees with the index')
    return bytes(out)
