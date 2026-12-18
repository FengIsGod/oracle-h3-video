#!/bin/bash
# Optional upstream oracle only. No service credentials or network access for JS.
set -euo pipefail
dist=$HOME/oracle-h3-video/bin
{
unzip -p "$dist/yt-dlp" yt_dlp_ejs/yt/solver/lib.min.js 2>/dev/null || test $? = 1
echo '
function require(name){return (lib.lib??lib)[name]}'
unzip -p "$dist/yt-dlp" yt_dlp_ejs/yt/solver/core.min.js 2>/dev/null || test $? = 1
echo
echo 'const player='
cat
echo ';'
cat <<'JS'
const input={type:"player",player,output_preprocessed:true,requests:[{type:"n",challenges:["abcdefghijklmnop","0123456789ABCDEF"]},{type:"sig",challenges:["abcdefghijklmnopqrstuvwxyz"]}]};
const out=jsc.default(input);
console.log(JSON.stringify(out.responses));
JS
} | "$dist/deno" run --ext=js --no-prompt --no-remote --no-npm --no-config --no-code-cache --v8-flags=--jitless -
