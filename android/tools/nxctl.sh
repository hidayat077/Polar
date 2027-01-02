#!/bin/sh
# Live control of a running game on the phone (android/TESTING.md "Live control"): appends one control line to the app's ctl.txt, which the host reads every 100 ms
# (DM_CTL, hle_hid.c; the replay's commands in dm/gfx/vk_android/vka_ctl.c), then prints the log lines that answer it.
#   nxctl.sh env DM_VK_DRAW=0       a switch, applied at the next frame boundary ("env KEY=" clears it)
#   nxctl.sh env_reset              restore all live env overrides to their boot values at the next frame boundary
#   nxctl.sh capture 30             one log line per frame for the next 30 frames
#   nxctl.sh screenshot [file.png]  the next game frame as a PNG; pulled to file.png (default ./ctl-shot-<frame>.png)
#   nxctl.sh framedump [dir] [dim]  1-frame passdump + texdump + final.png + anomalies.txt; pulled to dir
#   nxctl.sh framedump_on_nan [dir] [dim]  watch written float RTs & compute images across all submissions (12 KiB); auto-framedump on first NaN/Inf frame
#   nxctl.sh framedump_cancel       cancel an armed framedump / framedump_on_nan watch
#   nxctl.sh glitch_watch [dir] [max] [sens]  arm A->X->A 320x180 temporal glitch watch + blackbox (sens: 1=default, 2=sensitive, 3=very sensitive)
#   nxctl.sh glitch_mark [note]     force-save last 3 frames + blackbox ring while watch is active
#   nxctl.sh glitch_stop            stop glitch_watch
#   nxctl.sh glitch_pull [dir] [remote]  pull newest glitchwatch-*/gwatch* folder (or named remote dir) from the phone
#   nxctl.sh glitch_crop <event_dir> [out.png]  create 2x side-by-side prev|glitch|next zoom crop around report.txt bbox
#   nxctl.sh passdump [dir]         1-frame passes.tsv + passes_detail.json + stats (no PNGs); pulled to dir
#   nxctl.sh texdump [dir] [dim]    1-frame intermediate RT PNGs (default max dim 512); pulled to dir
#   nxctl.sh spv_dump <keys> [dir]  dump raw SPIR-V for comma-separated 16-hex shader keys; pulled to dir
#   nxctl.sh stats                  averages of the last 60 frames, the switches set live
#   nxctl.sh dump                   any other DM_CTL line as it is (key presses "A~0.2", "dump", ...)
#   nxctl.sh log [n]                the last n (40) lines of the run's log, nothing sent
# NX_SERIAL (default: adb's, ANDROID_SERIAL or the only phone) picks the phone, NX_PKG (default: auto-detect running dev.nxnative.android[.exp], else dev.nxnative.android) the app, NX_WAIT (default 3) the seconds to wait for the answer.
set -eu
WAIT=${NX_WAIT:-3}
A="adb${NX_SERIAL:+ -s $NX_SERIAL}"
[ $# -ge 1 ] || { sed -n '2,12p' "$0"; exit 2; }

if [ "$1" = glitch_crop ]; then
    [ $# -ge 2 ] || { echo "usage: nxctl.sh glitch_crop <event_dir> [out.png]" >&2; exit 2; }
    evdir=$2
    outpng=${3:-"$evdir/crop.png"}
    python3 - "$evdir" "$outpng" <<'PY'
import glob, os, re, sys
from PIL import Image

evdir, outpng = sys.argv[1], sys.argv[2]
rep = os.path.join(evdir, "report.txt")
if not os.path.isfile(rep):
    raise SystemExit(f"missing {rep}")
txt = open(rep, encoding="utf-8", errors="replace").read()
m = re.search(r"bbox:\s*\((\d+),(\d+)\)-\((\d+),(\d+)\)", txt)
x0, y0, x1, y1 = (int(v) for v in m.groups()) if m else (0, 0, 320, 180)
def pick(suffix):
    c = sorted(glob.glob(os.path.join(evdir, f"*_{suffix}.png")))
    if not c:
        raise SystemExit(f"missing *_{suffix}.png in {evdir}")
    return Image.open(c[0])
p, g, n = pick("prev"), pick("glitch"), pick("next")
w, h = p.size
pad = 32
cx0, cy0 = max(0, x0 - pad), max(0, y0 - pad)
cx1, cy1 = min(w, x1 + pad), min(h, y1 + pad)
cw, ch = max(1, cx1 - cx0), max(1, cy1 - cy0)
strip = Image.new("RGB", (cw * 3, ch))
for i, im in enumerate((p, g, n)):
    strip.paste(im.crop((cx0, cy0, cx1, cy1)), (i * cw, 0))
strip.resize((cw * 6, ch * 2), Image.NEAREST).save(outpng)
print(f"wrote {outpng} (bbox=({x0},{y0})-({x1},{y1}), crop=({cx0},{cy0})-({cx1},{cy1}))")
PY
    exit 0
fi

if [ "$1" = glitch_watch ] && [ $# -ge 4 ]; then
    case "$4" in
        1|2|3) ;;
        *) echo "glitch_watch: sens must be 1 (default), 2 (sensitive), or 3 (very sensitive); got '$4'" >&2; exit 2 ;;
    esac
fi

if [ -n "${NX_PKG:-}" ]; then
    PKG=$NX_PKG
elif $A shell pidof dev.nxnative.android:game >/dev/null 2>&1; then
    PKG=dev.nxnative.android
elif $A shell pidof dev.nxnative.android.exp:game >/dev/null 2>&1; then
    PKG=dev.nxnative.android.exp
else
    PKG=dev.nxnative.android
fi
FILES=/sdcard/Android/data/$PKG/files

newest_log() { $A shell "ls -t $FILES/logs/*.log 2>/dev/null | head -1" | tr -d '\r'; }
LOG=$(newest_log)
if [ "$1" = log ]; then [ -n "$LOG" ] || { echo "no log in $FILES/logs" >&2; exit 1; }; $A shell "tail -n ${2:-40} '$LOG'"; exit 0; fi
if [ "$1" = glitch_pull ]; then
    dest=${2:-glitchwatch}
    if [ $# -ge 3 ]; then
        case "$3" in /*) remote=$3;; *) remote=$FILES/$3;; esac
    else
        remote=$($A shell "ls -td $FILES/glitchwatch-* $FILES/gwatch* 2>/dev/null | head -1" | tr -d '\r')
    fi
    [ -n "$remote" ] || { echo "no glitchwatch-* / gwatch* dir in $FILES" >&2; exit 1; }
    $A pull "$remote" "$dest" >/dev/null && echo "pulled $remote → $dest"
    exit 0
fi
if [ "$1" = glitch_stop ]; then set -- glitch_watch_stop; fi
$A shell pidof "$PKG:game" >/dev/null 2>&1 || { echo "the game ($PKG:game) is not running" >&2; exit 1; }

shot_local=
fd_cmd=
fd_local=
case "$1" in
    screenshot)
        if [ $# -ge 2 ]; then shot_local=$2; set -- screenshot; fi
        ;;
    framedump|passdump|texdump)
        fd_cmd=$1
        if [ $# -ge 2 ]; then fd_local=$2; shift 2; set -- "$fd_cmd" "-" "$@"; fi
        WAIT=${NX_WAIT:-15}
        ;;
    framedump_on_nan)
        fd_cmd=$1
        if [ $# -ge 2 ]; then fd_local=$2; shift 2; set -- "$fd_cmd" "-" "$@"; fi
        WAIT=${NX_WAIT:-60}
        ;;
    spv_dump)
        fd_cmd=$1
        [ $# -ge 2 ] || { echo "usage: nxctl.sh spv_dump <key>[,...] [local_dir]" >&2; exit 2; }
        keys=$2
        if [ $# -ge 3 ]; then fd_local=$3; fi
        set -- spv_dump "$keys"
        WAIT=${NX_WAIT:-10}
        ;;
esac
line=$*
case "$line" in *"'"*) echo "a control line cannot hold a single quote" >&2; exit 2;; esac
n0=$($A shell "wc -l < '$LOG'" | tr -d '\r ')
$A shell "f=$FILES/ctl.txt; echo '$line' >> \$f; chmod 666 \$f 2>/dev/null; true"

# The answer: the log lines after the ones there before, from the replay's control ("[vk] ctl:") and the host's reader ("DM_CTL"), and any [RED] line
want=1; case "$1" in capture) want=$(( ${2:-60} + 2 ));; esac
t=0; got=0
while [ "$t" -lt $((WAIT * 4 + want / 6)) ]; do
    sleep 0.25; t=$((t + 1))
    out=$($A shell "tail -n +$((n0 + 1)) '$LOG'" | tr -d '\r' | grep -E '\[vk\] ctl:|DM_CTL|\[RED\]|new swapchain' || true)
    got=$(printf '%s' "$out" | grep -c 'ctl: \(env .* applied\|env_reset applied\|capture done\|stats at\|screenshot of frame\|screenshot:\|framedump done\|passdump done\|texdump done\|spv_dump done\|spv_dump:\|glitch_watch armed\|glitch_watch stopped\|glitch_mark\)\|DM_CTL: press\|DM_CTL: env' || true)
    [ "$got" -ge 1 ] && { [ "$1" != capture ] || printf '%s' "$out" | grep -q 'capture done'; } && break
done
printf '%s\n' "${out:-(no answer in the log yet: nxctl.sh log)}"
if [ "$1" = screenshot ]; then
    remote=$(printf '%s' "$out" | sed -n 's/.*screenshot of frame [0-9]*, [0-9x]* → //p' | tail -1)
    [ -n "$remote" ] || { echo "no screenshot written" >&2; exit 1; }
    $A pull "$remote" "${shot_local:-$(basename "$remote")}" >/dev/null && echo "pulled ${shot_local:-$(basename "$remote")}"
elif [ -n "$fd_cmd" ]; then
    pat=$fd_cmd; [ "$fd_cmd" = framedump_on_nan ] && pat=framedump
    remote=$(printf '%s' "$out" | sed -n "s/.*ctl: $pat done → \([^ ]*\).*/\1/p" | tail -1)
    [ -n "$remote" ] || { echo "no $fd_cmd written" >&2; exit 1; }
    dest=${fd_local:-$(basename "$remote")}
    $A pull "$remote" "$dest" >/dev/null && echo "pulled $dest"
fi
