Unmodified lib.min.js and core.min.js from the yt-dlp-ejs 0.9.0
Python distribution, yt_dlp_ejs/yt/solver. Upstream source and licenses
are at https://github.com/yt-dlp/ejs/tree/0.9.0. The original notices
are included in the distribution files. Only these static assets
are compiled into the executable. No Python interpreter is needed.

Actions verifies SHA256SUMS before building. As with yt-dlp's
`--remote-components ejs:github`, the local copy takes priority.
Run `bash scripts/prepare-ejs.sh` from the repository root for offline
verification. Add `--github` to restore missing or changed files from
the pinned upstream release. Both downloads must match before installation.
The running service never downloads EJS. Version upgrades require review
of the release and matching changes to the script and checksums.
