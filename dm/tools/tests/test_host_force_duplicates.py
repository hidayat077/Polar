"""No two sources linked into libnxhost may register the same forced-takeover (swforce) symbol.

loader.c dies at startup with "duplicate entry in the forced takeover list" when two
HLE_FORCE entries carry the same mangled name, so a duplicate in any host source aborts
every game before nnMain (the nnsocketRecvMsg/SendMsg copies in hle_offline.c vs
hle_net.c did exactly that). These tests scan the C sources android/host/CMakeLists.txt
links into libnxhost statically, so the duplicate fails here instead of on device.

Covered registrations: direct HLE_FORCE / HLE_FORCE_BIG string literals and every
local wrapper macro that expands to them (SKF/SSF/SSC in hle_net.c, PALMA_FAIL,
STPL_PAD, IKB_IGNORE(_CB), the CV_FAMILY/CV_SDK22/CV_SDK19 codec families and the
stringified TOUCH(N) templates in hle_hid.c). Registrations inside #if 0 do not compile
and are skipped; an unrecognised registration shape fails the test loudly instead of
being silently missed, so a new macro family has to teach this parser about itself.
"""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
FORCE_MACROS = ('HLE_FORCE', 'HLE_FORCE_BIG')


def scope_files():
    """The C sources android/host/CMakeLists.txt links into libnxhost, as relative paths."""
    cmake = (REPO / 'android/host/CMakeLists.txt').read_text(encoding='utf-8')
    # Pin the CMake patterns this list mirrors: if the build's source list changes
    # shape, this test fails and the mirror below has to be updated with it.
    for needle in ('file(GLOB HOST_C CONFIGURE_DEPENDS ${HOST}/*.c)',
                   'list(REMOVE_ITEM HOST_C ${HOST}/hle_movie_avc.c)',
                   '${HOST}/plat/plat_android.c', '${HOST}/plat/movie_avc_android.c',
                   '${HOST}/plat/front_android.c',
                   'file(GLOB HOST_ANDROID_C CONFIGURE_DEPENDS ${HOST}/android/*.c)',
                   'file(GLOB GFX_C CONFIGURE_DEPENDS ${GFX}/*.c ${GFX}/nvn/*.c ${GFX}/tex/*.c ${GFX}/vk_android/*.c)'):
        assert needle in cmake, f'android/host/CMakeLists.txt no longer contains {needle!r}: update scope_files()'
    host = [p for p in sorted((REPO / 'dm/host').glob('*.c')) if p.name != 'hle_movie_avc.c']
    plat = [REPO / 'dm/host/plat/plat_android.c', REPO / 'dm/host/plat/movie_avc_android.c',
            REPO / 'dm/host/plat/front_android.c']
    android = sorted((REPO / 'dm/host/android').glob('*.c'))
    gfx = (sorted((REPO / 'dm/gfx').glob('*.c')) + sorted((REPO / 'dm/gfx/nvn').glob('*.c'))
           + sorted((REPO / 'dm/gfx/tex').glob('*.c')) + sorted((REPO / 'dm/gfx/vk_android').glob('*.c'))
           + sorted((REPO / 'dm/gfx/vk_android/lsfg').glob('*.c')))   # NX_LSFG is ON by default
    return [str(p.relative_to(REPO)) for p in host + plat + android + gfx]


def strip_comments(text):
    """Blank out // and /* */ comments (newlines kept), respecting string/char literals."""
    out = []
    i, n = 0, len(text)
    state = None   # None | '"' | "'" | 'line' | 'block'
    while i < n:
        c = text[i]
        nxt = text[i + 1] if i + 1 < n else ''
        if state is None:
            if c == '/' and nxt == '/':
                state = 'line'; out.append('  '); i += 2
            elif c == '/' and nxt == '*':
                state = 'block'; out.append('  '); i += 2
            elif c in '"\'':
                state = c; out.append(c); i += 1
            else:
                out.append(c); i += 1
        elif state == 'line':
            if c == '\n':
                state = None; out.append(c)
            else:
                out.append(' ')
            i += 1
        elif state == 'block':
            if c == '*' and nxt == '/':
                state = None; out.append('  '); i += 2
            else:
                out.append('\n' if c == '\n' else ' '); i += 1
        else:   # inside a string or char literal: copy verbatim, honour escapes
            out.append(c); i += 1
            if c == '\\' and i < n:
                out.append(text[i]); i += 1
            elif c == state:
                state = None
    return ''.join(out)


def split_args(text, open_idx):
    """Split the argument list starting at text[open_idx] == '(' on top-level commas.

    Returns (args, index just past the matching ')'). String and char literals are
    passed through untouched, so commas/parens inside them do not split."""
    args, cur = [], []
    depth = 0
    i = open_idx
    while i < len(text):
        c = text[i]
        if c in '"\'':
            j = i + 1
            while j < len(text):
                if text[j] == '\\':
                    j += 2; continue
                if text[j] == c:
                    break
                j += 1
            cur.append(text[i:j + 1]); i = j + 1; continue
        if c == '(':
            depth += 1
            if depth > 1:
                cur.append(c)
            i += 1; continue
        if c == ')':
            depth -= 1
            if depth == 0:
                args.append(''.join(cur)); return args, i + 1
            cur.append(c); i += 1; continue
        if c == ',' and depth == 1:
            args.append(''.join(cur)); cur = []; i += 1; continue
        cur.append(c); i += 1
    args.append(''.join(cur)); return args, i


def literal_value(expr):
    """The string literal (concatenation) an expression is, or None if it is not pure literals."""
    parts = re.findall(r'"((?:[^"\\]|\\.)*)"', expr)
    if not parts:
        return None
    if re.sub(r'"(?:[^"\\]|\\.)*"', '', expr).strip():
        return None
    return ''.join(parts)


def macro_definitions(lines):
    """Function-like #define macros whose body registers forced takeovers.

    Returns (families, defined_lines): families maps macro name to its parameter list,
    the indices of parameters used as a forced symbol, and template first-argument
    expressions (stringified forms like the TOUCH(N) names); defined_lines is the set of
    0-based line indices belonging to any macro definition (never scanned as call sites)."""
    families = {}
    defined = set()
    i = 0
    while i < len(lines):
        m = re.match(r'\s*#define\s+(\w+)\s*\(', lines[i])
        if not m:
            i += 1; continue
        start = i
        logical = lines[i]
        while logical.rstrip().endswith('\\') and i + 1 < len(lines):
            i += 1; logical += '\n' + lines[i]
        defined.update(range(start, i + 1))
        head = re.match(r'\s*#define\s+(\w+)\s*\(([^)]*)\)', logical)
        body = logical[head.end():] if head else ''
        if not re.search(r'\bHLE_FORCE(?:_BIG)?\s*\(', body):
            i += 1; continue
        params = [p.strip() for p in head.group(2).split(',')]
        sym_params, templates = [], []
        for hit in re.finditer(r'\bHLE_FORCE(?:_BIG)?\s*\(', body):
            args, _ = split_args(body, body.index('(', hit.start()))
            first = args[0].strip() if args else ''
            if re.fullmatch(r'[A-Za-z_]\w*', first) and first in params:
                if params.index(first) not in sym_params:
                    sym_params.append(params.index(first))
            elif '"' in first:
                templates.append(first)
            else:
                raise AssertionError(f'unhandled forced-takeover first argument {first!r} in macro {head.group(1)}')
        fam = {'params': params, 'sym_params': sym_params, 'templates': templates}
        if head.group(1) in families and families[head.group(1)] != fam:
            raise AssertionError(f'macro {head.group(1)} defined two different ways; teach the scanner about it')
        families[head.group(1)] = fam
        i += 1
    return families, defined


def active_lines(lines, defined):
    """Lines that reach the compiler: macro definitions blanked, #if 0 branches blanked.

    Other conditionals keep both branches (a duplicate across them is still reported;
    the Android build takes the __linux__/__ANDROID__ side)."""
    out = []
    stack = []   # frames: [kind, active]; kind 'zero' starts inactive until #else/#elif
    for idx, line in enumerate(lines):
        s = line.strip()
        if re.match(r'#\s*(if|ifdef|ifndef)\b', s):
            parent_active = all(f[1] for f in stack)
            zero = bool(re.match(r'#\s*if\s+0\b', s))
            stack.append(['zero' if zero else 'unknown', parent_active and not zero])
            out.append(''); continue
        if re.match(r'#\s*(elif|else)\b', s):
            if stack:
                if stack[-1][0] == 'zero':
                    stack[-1][1] = all(f[1] for f in stack[:-1])
                # 'unknown' stays active in both branches, by design (see docstring)
            out.append(''); continue
        if re.match(r'#\s*endif\b', s):
            if stack:
                stack.pop()
            out.append(''); continue
        if s.startswith('#') or idx in defined or not all(f[1] for f in stack):
            out.append('')
        else:
            out.append(line)
    return out


def collect():
    """symbol -> [(file, line, macro)], plus registration shapes the parser did not understand."""
    files = scope_files()
    stripped = {}
    families = {}
    defined_by_file = {}
    for rel in files:
        lines = strip_comments((REPO / rel).read_text(encoding='utf-8')).split('\n')
        stripped[rel] = lines
        fam, defined = macro_definitions(lines)
        defined_by_file[rel] = defined
        for name, shape in fam.items():
            if name in families and families[name] != shape:
                raise AssertionError(f'macro {name} defined two different ways; teach the scanner about it')
            families[name] = shape
    occ = {}
    unhandled = []

    def record(symbol, rel, text, offset, macro):
        line = text.count('\n', 0, offset) + 1
        occ.setdefault(symbol, []).append((rel, line, macro))

    for rel in files:
        lines = active_lines(stripped[rel], defined_by_file[rel])
        text = '\n'.join(lines)
        for macro in FORCE_MACROS:
            for hit in re.finditer(rf'\b{macro}\s*\(', text):
                args, _ = split_args(text, text.index('(', hit.start()))
                value = literal_value(args[0]) if args else None
                if value is None:
                    unhandled.append(f'{rel}:{text.count(chr(10), 0, hit.start()) + 1}: {macro}({args[0].strip()[:60]})')
                else:
                    record(value, rel, text, hit.start(), macro)
        for name, shape in families.items():
            for hit in re.finditer(rf'\b{re.escape(name)}\s*\(', text):
                args, _ = split_args(text, text.index('(', hit.start()))
                for idx in shape['sym_params']:
                    value = literal_value(args[idx]) if idx < len(args) else None
                    if value is None:
                        unhandled.append(f'{rel}:{text.count(chr(10), 0, hit.start()) + 1}: {name} argument {idx}')
                    else:
                        record(value, rel, text, hit.start(), name)
                for template in shape['templates']:
                    value = expand_template(template, shape['params'], args)
                    if value is None:
                        unhandled.append(f'{rel}:{text.count(chr(10), 0, hit.start()) + 1}: {name} template {template[:60]}')
                    else:
                        record(value, rel, text, hit.start(), name)
    return occ, unhandled


def expand_template(expr, params, args):
    """Expand a stringified template first argument, e.g. TOUCH's "...ILm" #N "EEE..." at N=5.

    String literals contribute their contents and #param contributes the invocation's
    argument text (spliced between the literals, as the compiler concatenates them).
    Any other token makes the shape unrecognised (None)."""
    out = []
    pos = 0
    for hit in re.finditer(r'"(?:[^"\\]|\\.)*"|#\w+|[^\s"]+', expr):
        if hit.start() != pos and expr[pos:hit.start()].strip():
            return None   # unexpected separator between tokens
        pos = hit.end()
        tok = hit.group(0)
        if tok.startswith('"'):
            out.append(tok[1:-1])
        elif tok.startswith('#'):
            p_name = tok[1:]
            if p_name not in params or params.index(p_name) >= len(args):
                return None
            out.append(args[params.index(p_name)].strip())
        else:
            return None
    if expr[pos:].strip():
        return None
    return ''.join(out)


class ForceDuplicates(unittest.TestCase):
    def test_no_duplicate_force_entries(self):
        occ, unhandled = collect()
        self.assertEqual(unhandled, [], 'forced-takeover registrations the scanner does not understand '
                                        '(teach test_host_force_duplicates.py about them):\n' + '\n'.join(unhandled))
        total = sum(len(v) for v in occ.values())
        self.assertGreater(total, 1000, f'only {total} forced takeovers found; the scanner is missing registrations')
        # Spot-check each registration shape is really being read.
        for sample in ('nnsocketRecvMsg', 'nnsocketSendMsg', 'poll',
                       '_ZN2nn5codec29CalculateVp9DecoderWorkBufferEPmS1_mtt',
                       '_ZN2nn3hid19GetTouchScreenStateILm16EEEvPNS0_16TouchScreenStateIXT_EEE',
                       '_ZN2nn3ssl10Connection6CreateEPNS0_7ContextE'):
            self.assertIn(sample, occ, f'expected forced takeover {sample} not found by the scanner')
        dups = {sym: where for sym, where in occ.items() if len(where) > 1}
        detail = '\n'.join(f'{sym}:\n' + '\n'.join(f'  {f}:{line} [{macro}]' for f, line, macro in sorted(where))
                           for sym, where in sorted(dups.items()))
        self.assertEqual(dups, {}, f'duplicate forced-takeover entries (loader.c aborts on these):\n{detail}')


if __name__ == '__main__':
    unittest.main()
