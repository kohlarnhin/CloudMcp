#!/bin/bash
# Sourced by the local macOS build scripts.
if [[ -z "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  APPLE_SIGNING_IDENTITY="$(/usr/bin/security find-identity -v -p codesigning |
    awk -F'"' '$2 == "Kohlarnhin Code Signing" { split($1, fields, " "); print fields[2] }' |
    sort -u)"
  if [[ "$APPLE_SIGNING_IDENTITY" == *$'\n'* ]]; then
    printf '%s\n' '钥匙串中有多个 Kohlarnhin Code Signing 身份，请用 APPLE_SIGNING_IDENTITY 指定证书指纹。' >&2
    return 1
  fi
fi
export APPLE_SIGNING_IDENTITY="${APPLE_SIGNING_IDENTITY:--}"
