#!/bin/sh
# Isolated Linux queue probe. Requires a generated CSV, BusyBox or full wget,
# awk and /proc. Run inside an unpacked release with an available loopback port.
set -eu
CSV=${1:?Usage: tools/low-memory.sh prices.csv}
PORT=${QX_BENCH_PORT:-19783}
DIR=$(mktemp -d)
export QUANTXZEMO_DATA="$DIR/data"
BIN=${QX_BINARY:-./quantxzemo}
web=
worker=
cleanup() {
    if [ -n "$worker" ]; then kill "$worker" 2>/dev/null || true; fi
    if [ -n "$web" ]; then kill "$web" 2>/dev/null || true; fi
    wait 2>/dev/null || true
    # Only this process's private mktemp directory is disposable.
    if [ -n "$DIR" ] && [ -f "$DIR/owned" ]; then rm -rf -- "$DIR"; fi
}
trap cleanup EXIT
trap 'exit 1' INT TERM
touch "$DIR/owned"
clock() { awk '{print $1}' /proc/uptime; }
delta() { awk -v now="$1" -v then="$2" 'BEGIN{printf "%.2f\n",now-then}'; }
api() {
    wget -q -O - --header="Cookie: $cookie" --header="X-QuantXZeMo: 1" "http://127.0.0.1:$PORT/api/$1"
}
measure() {
    start=$(clock)
    api me > /dev/null
    delta "$(clock)" "$start"
}
stats() {
    sort -n "$1" | awk '{a[NR]=$1; t+=$1}END{if(NR<1)exit 1; printf "n=%d avg_ms=%.2f p95_ms=%.2f max_ms=%.2f\n",NR,1000*t/NR,a[int(0.95*NR+0.999)]*1000,a[NR]*1000}'
}
"$BIN" archive --spec examples/trend.json --csv "$CSV" --output "$DIR/job.json" > "$DIR/meta"
rows=$(awk -F'[:,]' '/"rows"/{print $2+0}' "$DIR/meta")
echo "BENCH rows_per_job=$rows"
"$BIN" web --no-worker --no-open --listen "127.0.0.1:$PORT" > "$DIR/web-log" &
web=$!
sleep 1
kill -0 "$web"
credential=$(cat /proc/sys/kernel/random/uuid)
wget -S -O "$DIR/account" --header="Content-Type: application/json" --header="X-QuantXZeMo: 1" \
    --post-data="{\"username\":\"benchmark\",\"password\":\"$credential\"}" \
    "http://127.0.0.1:$PORT/api/auth/register" 2>"$DIR/headers"
cookie=$(sed -n 's/^.*[Ss]et-[Cc]ookie:[[:space:]]*\(qx_session=[a-z0-9]*\);.*/\1/p' "$DIR/headers")
test -n "$cookie"
for i in $(seq 1 20); do measure >> "$DIR/idle"; done
printf 'BENCH baseline '
stats "$DIR/idle"
{ printf '{"job":'; cat "$DIR/job.json"; printf '}'; } > "$DIR/input"
for i in 1 2; do
    wget -q -O "$DIR/$i" --header="Cookie: $cookie" --header="X-QuantXZeMo: 1" --header='Content-Type: application/json' \
        --post-file="$DIR/input" "http://127.0.0.1:$PORT/api/jobs"
    grep -q '"id"' "$DIR/$i"
done
begin=$(clock)
"$BIN" worker > "$DIR/worker-log" &
worker=$!
first=
while :; do
    kill -0 "$worker"
    measure >> "$DIR/during"
    api jobs > "$DIR/jobs"
    if grep -q '"status":"failed"' "$DIR/jobs"; then cat "$DIR/jobs"; exit 1; fi
    done_count=$(grep -o '"status":"completed"' "$DIR/jobs" | wc -l)
    if [ "$done_count" -ge 1 ] && [ -z "$first" ]; then
        first=$(delta "$(clock)" "$begin")
        echo "BENCH first_complete_seconds=$first"
    fi
    if [ "$done_count" -eq 2 ]; then break; fi
    if [ "$(wc -l < "$DIR/during")" -gt 8000 ]; then exit 1; fi
    sleep 0.1
done
elapsed=$(delta "$(clock)" "$begin")
awk -v rows="$rows" -v t="$elapsed" 'BEGIN{printf "BENCH both_seconds=%.2f throughput_rows_s=%.1f\n",t,rows*2/t}'
printf 'BENCH loaded '
stats "$DIR/during"
for p in "$web" "$worker"; do awk '/VmHWM/{print "BENCH peak_process_KiB=" $2}' "/proc/$p/status"; done
echo 'BENCH pass'
