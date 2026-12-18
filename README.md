# Oracle H3 Video

Single-user experimental Rust server and CLI for YouTube. The CLI and server use HTTP/3 only. The native-extractor branch uses reqwest for YouTube requests, serde_json for metadata, and the Rust ytdlp-ejs library with only its embedded Boa feature for player JavaScript. It does not invoke yt-dlp, Deno or Python. No transcoding or media storage. No graphical player is included.

## Build and test

Push to GitHub. The build workflow runs Rust tests and builds Linux x86_64 on Ubuntu 24.04. Download the linux artifact to a workstation with gh run download RUN_ID -n linux -D dist, check SHA256SUMS inside dist and copy video, SHA256SUMS and scripts/smoke.sh to the test host. No local compilation is needed.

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

One token grants all permissions. Cookies are filtered to YouTube, encrypted at rest with ChaCha20-Poly1305 and decrypted in memory for native requests. Upload probes a public video before replacing the jar. Success indicates extraction works, not proof of account identity. A probe can fail when a video becomes unavailable. Status reports local configuration only. The extractor runs one job at a time. The last video is cached in RAM for three minutes. Only direct HTTPS formats and manual VTT subtitles are targeted. No redirect following, live manifests, automatic token refresh, multi-user isolation or fallback to TCP. Keep on loopback during testing.
