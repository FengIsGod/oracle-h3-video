# Oracle H3 Video

Single-user experimental Rust server and CLI for YouTube. The CLI uses HTTP/3. The server defaults to HTTP/3 and also supports a loopback HTTP origin. The native-extractor branch uses reqwest for YouTube requests, serde_json for metadata, Boa for TV playback, and upstream EJS 0.9.0 in embedded QuickJS for WEB. It does not invoke yt-dlp, Deno or Python. No transcoding or media storage. No graphical player is included.

## Build and test

Push to GitHub. The build workflow runs Rust tests and builds Linux x86_64 on Ubuntu 24.04. Download the linux artifact to a workstation with gh run download RUN_ID -n linux -D dist, check SHA256SUMS inside dist and copy video, parity, SHA256SUMS and scripts/smoke.sh to the test host. No local compilation is needed.

On an isolated Linux test account, run the following from the directory with a private, absolute Netscape Cookie file path. The test uses a temporary identity and sends real requests to YouTube.

```sh
sudo systemd-run --wait --pipe --collect --uid="$(id -un)" -p MemoryMax=128M -p WorkingDirectory="$PWD" /bin/bash smoke.sh /absolute/path/to/cookies.txt
```

## Interface

With no arguments video serves on 127.0.0.1:8443 (UDP). Use a private directory with umask 077, cert.der, PKCS#8 key.der, TMPDIR=/dev/shm, a random TOKEN of at least 32 characters and a separate KEY of 32 random bytes encoded as hex. See scripts/smoke.sh for temporary certificate generation. Keep the server key and encryption key off clients. Client needs cert.der and TOKEN. HOST defaults to 127.0.0.1:8443 and must match the certificate.

```sh
./video PUT /v1/cookies /absolute/path/to/cookies.txt
./video GET /v1/cookies
./video GET '/v1/search?q=rust'
./video GET /v1/videos/jNQXAC9IVRw
RANGE=bytes=0-65535 ./video GET /v1/videos/jNQXAC9IVRw/streams/FORMAT_ID > sample
./video GET /v1/videos/jNQXAC9IVRw/thumbnail > thumb
./video GET /v1/videos/jNQXAC9IVRw/captions/en > captions.vtt
./video DELETE /v1/cookies
```

One token grants all permissions. Cookies are filtered to YouTube, encrypted at rest with ChaCha20-Poly1305 and decrypted in memory for native requests. Upload probes a public video before replacing the jar. Upload and new playback manifests require an explicit LOGGED_IN=true flag in the YouTube watch page and successful extraction. GET /v1/session checks current login with YouTube. A missing flag fails closed. Already issued streams can use cached metadata for up to three minutes after an external logout. A probe can fail when a video becomes unavailable. GET /v1/cookies reports local configuration only. The extractor runs one job at a time. The last video is cached in RAM for three minutes. Only direct HTTPS formats and manual VTT subtitles are targeted. No redirect following, live manifests, automatic token refresh, multi-user isolation or fallback to TCP. Keep on loopback during testing.

## Compatibility checks

The TV player request follows [yt-dlp 2026.12.12](https://github.com/yt-dlp/yt-dlp/tree/2026.12.12/yt_dlp/extractor/youtube). The Rust adapter follows the pool matching, URL construction and result validation in [EJS 0.9.0](https://github.com/yt-dlp/ejs/tree/0.9.0/src/yt/solver) and yt-dlp's challenge director. Both upstream projects publish this code under the Unlicense. Deno 2.9.9 is used only as an independent reference. The TV path uses Boa with a reduced set of player functions. It targets the tested player layout and does not implement the complete EJS AST visitor. New player layouts, account verification requirements, or protected formats may fail.

Run the parity binary on the test host against the public script used for the three synthetic inputs. No account data is involved. The script is not redistributed.

```sh
curl -fsSL https://www.youtube.com/s/player/32ecd6ef/player_ias_tcl.vflset/en_US/base.js -o native-player.js
sha256sum native-player.js
chmod 700 parity
./parity native-player.js
```

For an optional independent baseline only, scripts/reference.sh expects the upstream yt-dlp zipapp with bundled EJS and Deno under ~/oracle-h3-video/bin. Supply the player as a JSON string on stdin, e.g. `jq -Rs . native-player.js | bash scripts/reference.sh`. Never pass Cookie files. The service and smoke test do not use this script.

The smoke test checks HTTP/3 error responses, uploads a Cookie jar, searches, and verifies short audio and video ranges plus a byte-exact seek on two public videos. Use cgroup memory.peak and memory.events from the running test. An unavailable public video can invalidate the test.
435cda77cc87bd4df3c06fed659dd48f46e3a9251a94421f793f085bd2cafbc4  native-player.js

## River for iOS

The [iOS client](https://github.com/FengIsGod/river-ios) uses this branch's authenticated `GET /v1/videos/{id}/playback` endpoint. The response includes title, duration, height and tracks. Each track has a decimal string id, a positive length in bytes and a Boolean audio flag. One track represents a combined MP4. Two tracks represent MP4 video and AAC audio. The default allows AVC, HEVC, AV1 and VP9 in MP4. Linux requests `?profile=linux` for AVC and HEVC. An incompatible format set gives HTTP 422.

The client uses `GET /v1/videos/{id}/streams/{format}` with bounded Range requests and checks HTTP/3, status 206, Content-Range and byte count. Media URLs and YouTube credentials stay on the server after import.

Run `bash scripts/profile.sh 127.0.0.1:8443` in the service directory with TOKEN exported and cert.der matching the host. Transfer River.profile.json privately and remove it after import. It grants the same administrator privileges as TOKEN. Never publish this file. A loopback address works only on the same host. An isolated Oracle loopback service is unreachable from an iPhone without a private UDP path.

## Linux and Hysteria 2

The [Rust desktop client](https://github.com/FengIsGod/river-linux) shares
the playback API with River. Set HTTP_BIND=127.0.0.1:25600 to replace the
native QUIC listener with a loopback-only HTTP origin. Set the Hysteria
masquerade proxy URL to http://127.0.0.1:25600 and use a public TLS certificate
on Hysteria. No cert.der or key.der is needed in this mode. The existing
pinned-certificate iOS profile is intended for the native QUIC listener.

Install the Actions video binary at /usr/local/lib/oracle-h3-video/video
and deploy/oracle-h3-video.service under /etc/systemd/system. Store TOKEN and
KEY as separate lines of NAME=value in root-only /etc/oracle-h3-video.env.
Generate each independently with openssl rand -hex 32. Keep KEY on the host.
Enable and start oracle-h3-video.service. The service stores its encrypted jar
in its private systemd state directory. The proxy terminates TLS and must
be trusted with request headers and bodies. Disable request body/header logging.

For a signed-in watch page with matching video ID and playability OK,
the server can use WEB tracks if TV extraction, format selection or the media probe fails.
The WEB player uses the non-TCL variant for the same player revision and
the vendored EJS library under QuickJS (rquickjs, a native C dependency).
The embedded runtime has no external host bindings. Its heap is limited
to 288 MiB and the interrupt deadline is 20 seconds. No cookies or account
metadata are passed to the JS engine. WEB may offer only a combined MP4.

All player and script choices are made by the server. The desktop and iOS
clients only specify a video ID. Before accepting a source, the server reads
bytes 0 through 31 of each selected track, checks the HTTP 206 range and MP4
file type box, and uses the observed total sizes in the playback manifest.
Only verified results enter the cache. A failed probe can reduce the available
resolution. WEB extraction can temporarily use more memory than TV extraction.
The systemd service imposes a 352 MiB ceiling for the whole process.

## Startup and track selection

After a fresh login check, the server runs TV and WEB concurrently and
ranks verified tracks by height. Split MP4 and AAC are
probed concurrently. Prefer default audio and higher bitrates, then try
lower renditions if a probe fails. With direct WEB media available the TV
request has four seconds. A TV timeout or 403 starts a two-minute cooldown.
A page that lists only SABR adaptive metadata cannot supply direct HD ranges
through this API. The combined MP4 can still be used when available.

Keep one public player script per variant in RAM for up to six hours.
A different revision replaces the entry immediately. Also retain the WEB
preprocessed script for that revision, without account data, media URLs or
per-video results. The existing three-minute media cache is independent.
The journal reports WEB preprocessing hits, extraction times and selected
height. The server does not use yt-dlp or Deno at runtime.

The supplied systemd unit sets WARM_PLAYER=1. On startup with a configured
jar, the service fetches the public test page without cookies and prepares
its WEB script in the background. This does not load media or create a
playback session. Playback always verifies the user's login and the current
player revision. A request during warmup can still wait for preprocessing.

## Linux format selection and SABR compatibility

River follows the intent of [yt-dlp's default format selection](https://github.com/yt-dlp/yt-dlp#format-selection)
within the Linux H.264/AAC MP4 profile. The server pools direct candidates
from eligible TV and WEB responses for the same video ID. It ranks video by
height, frame rate, width and bitrate. A verified combined file
already supplies audio. For video-only files, the server ranks AAC by default
language, bitrate, channels and sample rate, and checks both ranges in parallel.
Failed probes advance to the next eligible track. A silent track by itself
is never a successful result. For duplicate format IDs, retain the verified
URL and request headers together. This does not implement the yt-dlp expression
language or reproduce every upstream tie-breaker.

Run `river-linux inspect aqz-KE-bpKQ`. The returned tracks represent actual
verified choices. The web_availability object describes the watch page alone.
It reports SABR presence, number of listed adaptive entries, direct candidates
before probing, and highest listed height. These numbers exclude the combined
formats list. An empty adaptive candidate list can coexist with working format
18. HTTP 422 also includes this report if no source passes. No media URLs or
cookies are returned by this report.

### Protocol assessment

[YouTube WEB responses](https://github.com/yt-dlp/yt-dlp/issues/12482) can
list resolutions without a separate URL per track. SABR is detected only.
The existing origin uses fixed lengths and random byte ranges. A SABR session
returns [UMP media headers, payloads and end markers](https://github.com/LuanRT/googlevideo)
and cannot be substituted for a file URL. HTTP/3 between River and Oracle
can remain unchanged if a future server adapter can reconstruct stable ranges.

A future adapter would have to maintain per-playback state, separate audio
and video by media headers, retain initialization data and a bounded segment
index, and map forward and backward seeks to time and byte positions. A change
of representation must not change bytes under an already issued track ID.
If stable offsets and lengths are unavailable, the API will need a segmented
playback mode. Validate random seeks, cancellation, expiry, bounded memory and
audio sync before advertising support. No DRM-protected tracks are selected.
