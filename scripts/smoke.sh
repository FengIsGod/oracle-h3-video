#!/bin/bash
set -euo pipefail
umask 077
sha256sum -c SHA256SUMS
chmod 700 video
base=$PWD
export TMPDIR=/dev/shm
work=$(mktemp -d)
cd "$work"
if [[ ! -f "$1" ]]; then exit 1; fi
openssl genpkey -algorithm ED25519 -outform DER -out key.der
openssl req -new -x509 -key key.der -days 1 -subj /CN=localhost -addext 'subjectAltName=IP:127.0.0.1' -addext 'basicConstraints=critical,CA:FALSE' -outform DER -out cert.der
export TOKEN=$(openssl rand -hex 32)
KEY=$(openssl rand -hex 32) PATH=/nonexistent "$base/video" &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; rm -f cookies.enc cookies.new key.der cert.der part meta search status; rmdir "$work"' EXIT
sleep 1
kill -0 "$pid"
client(){
  timeout 85 "$base/video" "$@" 2>status || { cat status >&2; return 1; }
  cat status >&2
  if [[ -n ${RANGE:-} ]]; then grep -q 'HTTP/3.0 206' status; fi
}
client GET /v1/cookies
if TOKEN=$(openssl rand -hex 32) "$base/video" GET /v1/cookies > part 2>meta; then exit 2; fi
grep 'HTTP/3.0 401' meta
grep -q unauthorized part
for i in {1..5}; do
  if "$base/video" GET /v1/videos/jNQXAC9IVRw > part 2>meta; then exit 3; fi
  grep 'HTTP/3.0 428' meta
  grep -q 'cookies required' part
done
client PUT /v1/cookies "$1"
client GET '/v1/search?q=rust' > search
grep -q '"id":' search
for vid in jNQXAC9IVRw aqz-KE-bpKQ; do
echo "Testing $vid"
client GET /v1/videos/$vid > meta
select_format(){
  grep -oE '\{[^{}]*\}' meta | grep -E "$1" | grep -E "$2" | sed -nE 's/.*"id":"([0-9]+)".*/\1/p' | sed -n '1p'
}
id=$(select_format '"ext":"mp4"' '"video":"[^n]')
echo format "$id"
RANGE=bytes=0-65535 client GET "/v1/videos/$vid/streams/$id" > part
wc -c part
file part
test "$(stat -c %s part)" = 65536
grep -a -q ftyp part
grep -E 'VmRSS|VmHWM' /proc/$pid/status
RANGE=bytes=32768-65535 client GET "/v1/videos/$vid/streams/$id" | cmp - <(tail -c 32768 part)
audio=$(select_format '"video":"none"' '"audio":"[^n]')
RANGE=bytes=0-16383 client GET "/v1/videos/$vid/streams/$audio" > part
test "$(stat -c %s part)" = 16384
file part
done
client DELETE /v1/cookies
cat "/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)/memory.peak"
cg="/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)"
cat "$cg/memory.events" "$cg/memory.pressure"
grep oom_kill /proc/vmstat
