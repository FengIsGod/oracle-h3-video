#!/bin/bash
# Run inside the service directory with TOKEN supplied by the operator.
set -euo pipefail
umask 077
: "${TOKEN:?missing service token}"
host=${1:-127.0.0.1:8443}
[[ $host =~ ^[a-zA-Z0-9.-]+:[0-9]{1,5}$ ]] || { echo 'Expected DNS name or IPv4 address with port' >&2; exit 1; }
[[ $TOKEN =~ ^[a-zA-Z0-9_-]{32,}$ ]] || { echo 'Expected a URL-safe token' >&2; exit 1; }
openssl x509 -in cert.der -inform DER -noout -checkend 0
cert=$(openssl base64 -A -in cert.der)
set -C
printf '{"host":"%s","token":"%s","certificate":"%s"}\n' "$host" "$TOKEN" "$cert" > River.profile.json
