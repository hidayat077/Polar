"""Read shader assets from Level-5's VFS3 archives with stripped zstd blocks, and from Falcom's VFS3 archives (Ys IX's data.vfs, the same skeleton with two table offsets after the file table, per-file chunk lists in name order and .shd shader assets)."""

import struct

from shader_split import field, red, zstd_mod   # this fork keeps the shader helpers in shader_split.py (upstream has them in shader_binary.py); shader_split imports vfs3 only inside its scan branch, so there is no import cycle


HEADER = b'VFS3\x10\0\0\0\x01\0\0\0'
FILE = struct.Struct('<QQQ4xIIhh')
SHADER_EXTENSIONS = (b'.vfxo', b'.pfxo', b'.gfxo', b'.cfxo')
MAX_SHADER = 16 << 20
MAX_BLOCK = 128 << 10


def shader_members(data, label):
    """Yield (filename, shader asset) pairs, without decoding other resources."""
    where = f'{label} VFS3'
    nfolders, = field(data, '<I', 12, where)
    files_at = 16 + 28 * nfolders
    nfiles, = field(data, '<I', files_at, where)
    files_at += 4
    files_end = files_at + FILE.size * nfiles
    chunks_at, dicts_at, names_at = field(data, '<3Q', files_end, where)
    payload = (files_end + 24 + 15) & ~15
    if not payload <= chunks_at < dicts_at < names_at < len(data):
        red(f'{where}: invalid table offsets')

    count, = field(data, '<I', names_at, where)
    if count != nfiles or count > (len(data) - names_at - 4) // 4:
        red(f'{where}: invalid file name count {count}')
    names, pos = {}, names_at + 4
    for index in range(nfiles):
        length, = field(data, '<I', pos, where)
        pos += 4
        if length > len(data) - pos:
            red(f'{where}: file name {index} exceeds the name table')
        if length >= 5 and data[pos + length - 5:pos + length] in SHADER_EXTENSIONS:
            names[index] = data[pos:pos + length].decode('utf-8', errors='replace')
        pos += length
    if not names:
        return

    chunk_bytes, = field(data, '<I', chunks_at, where)
    if chunks_at + 4 + chunk_bytes != dicts_at:
        red(f'{where}: chunk table does not end at the dictionary table')
    chunks, pos = {}, chunks_at + 4
    for index in range(nfiles):
        length, = field(data, '<I', pos, where)
        pos += 4
        if length % 4 or length > dicts_at - pos:
            red(f'{where}: invalid chunk list for file {index}')
        if index in names:
            if length > MAX_SHADER:
                red(f'{where}: chunk list for {names[index]} is too large')
            chunks[index] = (pos, length)
        pos += length
    if pos != dicts_at:
        red(f'{where}: wrong number of chunk lists')

    zstd = zstd_mod()
    ndicts, dict_bytes = field(data, '<2I', dicts_at, where)
    pos = dicts_at + 8
    if pos + dict_bytes != names_at or ndicts > dict_bytes // 4:
        red(f'{where}: invalid dictionary table size')
    dictionaries = []
    for index in range(ndicts):
        length, = field(data, '<I', pos, where)
        pos += 4
        if length > min(names_at - pos, MAX_SHADER):
            red(f'{where}: invalid size of dictionary {index}')
        dictionaries.append((pos, length))
        pos += length
    if pos != names_at:
        red(f'{where}: wrong number of dictionaries')

    decoded_dicts = {}
    for record in range(files_at, files_end, FILE.size):
        off, stored, decoded, index, folder, method, dictionary = FILE.unpack_from(data, record)
        if index >= nfiles or folder >= nfolders:
            red(f'{where}: invalid file or directory index at {record:#x}')
        if index not in names:
            continue
        name = f'#{index}/{names.pop(index)}'
        at = payload + off
        if not 0 < stored <= decoded <= MAX_SHADER or stored > chunks_at - at:
            red(f'{where}{name}: invalid shader asset range')
        if stored == decoded:
            yield name, data[at:at + stored]
            continue
        if method != 3 or not -1 <= dictionary < ndicts:
            red(f'{where}{name}: unsupported compression method or dictionary')
        pos, length = chunks[index]
        sizes = struct.unpack_from(f'<{length // 4}i', data, pos)
        if sum(map(abs, sizes)) != stored or any(not 0 < abs(size) <= MAX_BLOCK for size in sizes):
            red(f'{where}{name}: invalid zstd block lengths')

        # The game stores zstd block bodies with signed sizes (negative for
        # raw blocks). Recreate a single-segment frame with its decoded size.
        frame = bytearray(b'\x28\xb5\x2f\xfd\xa0' + struct.pack('<I', decoded))
        for i, size in enumerate(sizes, 1):
            n = abs(size)
            header = (n << 3) | (4 if size > 0 else 0) | (i == len(sizes))
            frame.extend(header.to_bytes(3, 'little'))
            frame.extend(data[at:at + n])
            at += n
        try:
            if dictionary >= 0 and dictionary not in decoded_dicts:
                pos, length = dictionaries[dictionary]
                decoded_dicts[dictionary] = zstd.ZstdDict(data[pos:pos + length])
            decoder = zstd.ZstdDecompressor(decoded_dicts.get(dictionary))
            body = decoder.decompress(frame, max_length=decoded + 1)
        except (ValueError, zstd.ZstdError) as error:
            red(f'{where}{name}: invalid zstd data: {error}')
        if not decoder.eof or decoder.unused_data or len(body) != decoded:
            red(f'{where}{name}: zstd output does not match the declared size {decoded}')
        yield name, body
    if names:
        red(f'{where}: missing records for {len(names)} shader assets')


# Falcom VFS3 (Ys IX: Monstrum Nox's data.vfs): the same 12-byte header, 28-byte folder records and 40-byte file
# records as Level-5's, but only two table offsets follow the file table (chunks, names; no dictionary table), the
# file record's last fields are (name hash, name index, type, folder) instead of (pad, index, folder, method,
# dictionary), the chunk lists are in name order, and the names table ends with the folder names at EOF. The
# payload compression is the same stripped zstd blocks (signed sizes, negative for raw blocks); a stored asset
# (stored == decoded) is kept whole. Shader assets are the .shd files (GLSLC outputs, in nxshader/ and custom/).
FALCOM_FILE = struct.Struct('<QQQIIII')   # offset, stored size, decoded size, name hash, name index, type, folder


def _take(fmt, data, at):
    """struct.unpack_from that gives None outside the archive instead of raising (archive detection below)"""
    try: return struct.unpack_from(fmt, data, at)
    except (struct.error, ValueError): return None


def _level5_offsets(data):
    """The modern VFS3 table offsets (payload, chunks, dictionaries, names) when they are in order and the chunk
    table ends at the dictionary table, else None: what tells a Level-5 archive from a Falcom one (a Falcom
    archive's third offset word is its alignment padding or payload, not a dictionary table)"""
    head = _take('<I', data, 12)
    if head is None: return None
    nfolders, = head
    files_at = 16 + 28 * nfolders
    head = _take('<I3Q', data, files_at)
    if head is None: return None
    nfiles, chunks_at, dicts_at, names_at = head
    payload = (files_at + 4 + 40 * nfiles + 24 + 15) & ~15
    chunk_bytes = _take('<I', data, chunks_at)
    if chunk_bytes is None or not payload <= chunks_at < dicts_at < names_at <= len(data): return None
    return (payload, chunks_at, dicts_at, names_at) if chunks_at + 4 + chunk_bytes[0] == dicts_at else None


def _falcom_tables(data):
    """A Falcom VFS3 archive's tables (payload offset, {name index: file record}, {name index: chunk sizes},
    file names) when the whole structure checks out - folder indices in order, the names table's counts and its
    end at EOF, every file's chunk sizes adding up to its stored size - else None (archive detection)"""
    head = _take('<I', data, 12)
    if head is None: return None
    nfolders, = head
    folders_at, files_at = 16, 16 + 28 * nfolders
    if files_at + 4 > len(data): return None
    for i in range(nfolders):
        idx = _take('<I', data, folders_at + 28 * i + 4)
        if idx is None or idx[0] != i: return None
    nfiles, = _take('<I', data, files_at)
    files_end = files_at + 4 + FALCOM_FILE.size * nfiles
    offsets = _take('<2Q', data, files_end)
    if offsets is None: return None
    chunks_at, names_at = offsets
    payload = (files_end + 16 + 15) & ~15
    if not payload <= chunks_at < names_at <= len(data): return None
    files = {}
    for i in range(nfiles):
        rec = _take('<QQQIIII', data, files_at + 4 + FALCOM_FILE.size * i)
        if rec is None: return None
        off, stored, decoded, _hash, name_idx, _type, folder = rec
        if name_idx >= nfiles or folder >= nfolders or name_idx in files: return None
        files[name_idx] = rec
    if len(files) != nfiles: return None
    total = _take('<I', data, chunks_at)
    if total is None or chunks_at + 4 + total[0] != names_at: return None
    chunks, pos = {}, chunks_at + 4
    for name_idx in range(nfiles):
        length = _take('<I', data, pos)
        if length is None: return None
        pos += 4
        if length[0] % 4 or pos + length[0] > names_at: return None
        sizes = _take(f'<{length[0] // 4}i', data, pos)
        if sizes is None or sum(map(abs, sizes)) != files[name_idx][1]: return None
        chunks[name_idx] = sizes
        pos += length[0]
    if pos != names_at: return None
    count = _take('<I', data, names_at)
    if count is None or count[0] != nfiles: return None
    names, pos = [], names_at + 4
    for _i in range(nfiles):
        length = _take('<I', data, pos)
        if length is None: return None
        pos += 4
        if length[0] > len(data) - pos: return None
        names.append(bytes(data[pos:pos + length[0]]).decode('utf-8', 'replace'))
        pos += length[0]
    count = _take('<I', data, pos)   # the folder names follow the file names
    if count is None or count[0] != nfolders: return None
    pos += 4
    for _i in range(nfolders):
        length = _take('<I', data, pos)
        if length is None: return None
        pos += 4
        if length[0] > len(data) - pos: return None
        pos += length[0]
    if pos != len(data): return None
    return payload, files, chunks, names


def is_falcom(data):
    """Whether data is a Falcom VFS3 archive (Ys IX's data.vfs) rather than a Level-5 one: its tables check
    out as Falcom's and its offsets do not check out as Level-5's (the shared 12-byte header alone does not
    tell them apart)"""
    return _falcom_tables(data) is not None and _level5_offsets(data) is None


def falcom_shader_members(data, label):
    """(filename, shader asset) pairs of a Falcom VFS3 archive's .shd files, decoded block by block (the
    stripped zstd blocks of the chunk table, as in shader_members; a stored asset is kept whole)"""
    where = f'{label} VFS3'
    tables = _falcom_tables(data)
    if tables is None: red(f'{where}: invalid table offsets')
    payload, files, chunks, names = tables
    zstd = None
    for name_idx, name in enumerate(names):
        if not name.lower().endswith('.shd'): continue
        off, stored, decoded, _hash, _idx, _type, _folder = files[name_idx]
        at = payload + off
        member = f'#{name_idx}/{name}'
        if not 0 < stored <= decoded <= MAX_SHADER or at + stored > len(data):
            red(f'{where}{member}: invalid shader asset range')
        if stored == decoded:
            yield member, bytes(data[at:at + stored])
            continue
        sizes = chunks[name_idx]
        if sum(map(abs, sizes)) != stored or any(not 0 < abs(size) <= MAX_BLOCK for size in sizes):
            red(f'{where}{member}: invalid zstd block lengths')
        zstd = zstd or zstd_mod()
        frame = bytearray(b'\x28\xb5\x2f\xfd\xa0' + struct.pack('<I', decoded))
        pos = at
        for i, size in enumerate(sizes, 1):
            n = abs(size)
            header = (n << 3) | (4 if size > 0 else 0) | (i == len(sizes))
            frame.extend(header.to_bytes(3, 'little'))
            frame.extend(data[pos:pos + n])
            pos += n
        try:
            decoder = zstd.ZstdDecompressor()
            body = decoder.decompress(frame, max_length=decoded + 1)
        except (ValueError, zstd.ZstdError) as error:
            red(f'{where}{member}: invalid zstd data: {error}')
        if not decoder.eof or decoder.unused_data or len(body) != decoded:
            red(f'{where}{member}: zstd output does not match the declared size {decoded}')
        yield member, body
