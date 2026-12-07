#!/usr/bin/env bash
# Calls the REAL Kitsu and Torrentio sites through the add-on, once, by hand.
#   tools/check.sh BIN
# Starts BIN, reads the start line, asks feed / details / episodes / videos for kitsu:46474 and
# prints a short summary. Exit code 0 only if every answer parsed. It never starts a torrent.
# Not run by the tests: it needs the internet.
#
#   tools/check.sh BIN --play movie/tt1254207
# Also plays one of the two freely licensed films (Big Buck Bunny movie/tt1254207, Sintel
# movie/tt1727587; any other title is refused): picks the best version that has sharers, resolves it,
# reads the first 1 MiB and 1 MiB at the middle of the file through the add-on's stream address, and
# prints speed and sharers. Passes only if both parts arrive within 120 s each. The download goes into
# a folder below target/ and is deleted at the end.
set -u
root=$(cd "$(dirname "$0")/.." && pwd)
bin=""
play=""
while [ $# -gt 0 ]; do
    case "$1" in
    --play)
        play=${2:-}
        [ -n "$play" ] || { echo "usage: tools/check.sh BIN --play movie/tt1254207" >&2; exit 2; }
        shift 2
        ;;
    *) bin=$1; shift ;;
    esac
done
if [ -n "$play" ]; then
    case "$play" in
    movie/tt1254207 | movie/tt1727587) ;;
    *)
        echo "REFUSED: --play only plays Big Buck Bunny (movie/tt1254207) or Sintel (movie/tt1727587), both freely licensed." >&2
        exit 2
        ;;
    esac
    [ -n "$bin" ] || bin="$root/target/release/holo-torrentio-service"
fi
[ -n "$bin" ] || { echo "usage: tools/check.sh BIN [--play movie/tt1254207]" >&2; exit 2; }
mkdir -p "$root/target"
work=$(mktemp -d -p "$root/target" check.XXXXXX)
data="$work/data"
mkdir -p "$data"
mkfifo "$work/in"
exec 3<>"$work/in" # keeps the add-on's input open until we are done
"$bin" serve --data "$data" <"$work/in" >"$work/out" 2>"$work/err" &
pid=$!
cleanup() {
    [ -n "${base:-}" ] && curl -s --noproxy "*" --max-time 5 -X POST "$base/stop" >/dev/null 2>&1
    exec 3>&-
    kill "$pid" 2>/dev/null
    rm -rf "$work"
}
trap cleanup EXIT

# the first line, within 10 s
line=""
for _ in $(seq 1 100); do
    line=$(head -n 1 "$work/out" 2>/dev/null)
    [ -n "$line" ] && break
    read -r -t 0.1 -u 3 _ || true
done
[ -n "$line" ] || { echo "FAIL: no start line within 10 s"; exit 1; }
port=$(python3 -I -c 'import json,sys; print(json.loads(sys.argv[1])["port"])' "$line") || { echo "FAIL: bad start line: $line"; exit 1; }
secret=$(python3 -I -c 'import json,sys; print(json.loads(sys.argv[1])["secret"])' "$line")
base="http://127.0.0.1:$port/$secret"
echo "started: port $port (secret hidden), version $(python3 -I -c 'import json,sys; print(json.loads(sys.argv[1])["version"])' "$line")"

fail=0
ask() { # name, url, python summary expression over the parsed answer `v`
    local name=$1 url=$2 expr=$3 out
    out=$(curl -s --noproxy "*" --max-time 30 -A "HoloManga-Torrentio-check/0.1" "$url") || { echo "FAIL $name: no answer"; fail=1; return; }
    printf '%s' "$out" | python3 -I -c "
import json,sys
try:
    v=json.load(sys.stdin)
    if isinstance(v,dict) and 'error' in v: print('FAIL $name:',v['error']); sys.exit(1)
    print('ok   $name:',$expr)
except SystemExit: raise
except Exception as e: print('FAIL $name: could not read the answer'); sys.exit(1)
" || fail=1
}
ask feed "$base/feed?source=7340000001&kind=popular&page=1" '"%d titles, more=%s, first: %s" % (len(v["items"]), v["more"], v["items"][0]["title"])'
ask latest "$base/feed?source=7340000001&kind=latest&page=1" '"%d titles" % len(v["items"])'
ask search "$base/feed?source=7340000001&kind=search&query=frieren" '"%d titles, first: %s" % (len(v["items"]), v["items"][0]["title"])'
ask details "$base/details?source=7340000001&url=kitsu:46474" '"%s, status %s, genre %s" % (v["title"], v["status"], v["genre"])'
ask episodes "$base/episodes?source=7340000001&url=kitsu:46474" '"%d episodes, newest: %s, oldest: %s" % (len(v), v[0]["name"], v[-1]["name"])'
ask videos "$base/videos?source=7340000001&url=series/kitsu:46474:1" '"%d versions, best: %s" % (len(v[0]["videos"]), v[0]["videos"][0]["title"])'
[ "$fail" = 0 ] && echo "all answers read" || echo "SOME FAILED"

if [ -n "$play" ]; then
    echo "--- playing $play (Films catalogue)"
    versions=$(curl -s --noproxy "*" --max-time 30 -A "HoloManga-Torrentio-check/0.1" "$base/videos?source=7340000002&url=$play")
    # the best versions first, those with at least 3 sharers, at most three of them tried
    tokens=$(printf '%s' "$versions" | python3 -I -c "
import json,sys
v=json.load(sys.stdin)
if isinstance(v,dict): print('ERR '+v.get('error','?')); sys.exit(0)
rows=[r for r in v[0]['videos'] if r.get('sharers',0)>=3][:3]
for r in rows: print(r['token'], '|', r['title'])
") || { echo "FAIL versions: could not read the answer"; exit 1; }
    case "$tokens" in ERR*) echo "FAIL versions: ${tokens#ERR }"; exit 1 ;; "") echo "FAIL versions: no version with sharers"; exit 1 ;; esac
    played=0
    while IFS= read -r line; do
        token=${line%% | *}
        label=${line#* | }
        echo "version: $label ($token)"
        start=$(date +%s)
        out=$(curl -s --noproxy "*" --max-time 100 -X POST -H 'Content-Type: application/json' -d "{\"token\":\"$token\"}" "$base/resolve")
        url=$(printf '%s' "$out" | python3 -I -c "import json,sys; v=json.load(sys.stdin); print(v.get('url') or ('ERR '+v.get('error','?')))")
        case "$url" in ERR*) echo "  resolve: ${url#ERR }"; continue ;; esac
        size=$(printf '%s' "$out" | python3 -I -c "import json,sys; print(json.load(sys.stdin)['bytes'])")
        hash=$(printf '%s' "$token" | cut -d'|' -f2)
        echo "  resolved after $(( $(date +%s) - start )) s; file $size bytes"
        mid=$(( size / 2 ))
        ok=1
        for range in "0-1048575" "$mid-$(( mid + 1048575 ))"; do
            r=$(curl -s --noproxy "*" --max-time 120 -r "$range" -o /dev/null -w '%{http_code} %{size_download} %{time_total}' "$url") || r="no answer"
            echo "  bytes=$range -> $r"
            set -- $r
            [ "${1:-}" = 206 ] && [ "${2:-0}" = 1048576 ] || ok=0
        done
        st=$(curl -s --noproxy "*" --max-time 10 "$base/stats?hash=$hash")
        printf '%s' "$st" | python3 -I -c "
import json,sys
s=json.load(sys.stdin)
print('  state %s, %d sharers, %.1f MB/s down, %.1f of %.1f MB on disk, %d ms since the last byte' % (s['state'], s['sharers'], s['down_bps']/1e6, s['have_bytes']/1e6, s['file_bytes']/1e6, s['since_last_byte_ms']))"
        if [ "$ok" = 1 ]; then played=1; break; fi
    done <<EOF2
$tokens
EOF2
    curl -s --noproxy "*" --max-time 5 -X POST "$base/close" >/dev/null 2>&1
    if [ "$played" = 1 ]; then echo "PLAY OK"; else echo "PLAY FAILED"; fail=1; fi
fi
exit "$fail"
