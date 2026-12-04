#!/bin/bash
set -euo pipefail
umask 077

usage() {
  printf '%s\n' '用法 ./scripts/create-signing-cert.sh [--upload OWNER/REPO]'
}

upload_repo=""
case "${1:-}" in
  "") ;;
  --upload)
    if [[ $# != 2 || "$2" != */* ]]; then
      usage >&2
      exit 2
    fi
    upload_repo="$2"
    ;;
  -h|--help)
    usage
    exit 0
    ;;
  *)
    usage >&2
    exit 2
    ;;
esac

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
mkdir -p "$HOME/.config"
config_root="$(cd "$HOME/.config" && pwd -P)"
if [[ "$config_root/" == "$repo_root/"* ]]; then
  printf '%s\n' '签名目录必须位于仓库外。' >&2
  exit 1
fi

signing_dir="$config_root/kohlarnhin-signing"
identity="Kohlarnhin Code Signing"
certificate="$signing_dir/certificate.pem"
pkcs12="$signing_dir/certificate.p12"
password_file="$signing_dir/certificate-password.txt"

create_certificate() (
  openssl_bin="${OPENSSL_BIN:-openssl}"
  if [[ -z "${OPENSSL_BIN:-}" && "$(openssl version 2>/dev/null || true)" != OpenSSL\ 3.* ]] && command -v brew >/dev/null; then
    openssl_bin="$(brew --prefix openssl@3)/bin/openssl"
  fi
  if [[ "$("$openssl_bin" version 2>/dev/null || true)" != OpenSSL\ 3.* ]]; then
    printf '%s\n' '生成证书需要 OpenSSL 3。可用 OPENSSL_BIN 指定可执行文件。' >&2
    exit 1
  fi

  # Reserve the path before generating keys so concurrent runs cannot replace a certificate.
  mkdir -m 700 "$signing_dir"
  scratch=""
  trap 'if [[ -n "$scratch" ]]; then rm -rf "$scratch"; fi
        rmdir "$signing_dir" 2>/dev/null || true' EXIT
  scratch="$(mktemp -d "$signing_dir/.create.XXXXXXXX")"

  "$openssl_bin" req -x509 -newkey rsa:3072 -noenc -sha256 -days 3650 \
    -subj "/CN=$identity" \
    -addext 'basicConstraints=critical,CA:false' \
    -addext 'keyUsage=critical,digitalSignature' \
    -addext 'extendedKeyUsage=codeSigning' \
    -keyout "$scratch/private-key.pem" -out "$scratch/certificate.pem"

  password="$("$openssl_bin" rand -hex 32)"
  printf '%s' "$password" > "$scratch/certificate-password.txt"
  "$openssl_bin" pkcs12 -export -legacy -name "$identity" \
    -inkey "$scratch/private-key.pem" -in "$scratch/certificate.pem" \
    -passout "file:$scratch/certificate-password.txt" -out "$scratch/certificate.p12"

  mv "$scratch/certificate.pem" "$scratch/certificate.p12" "$scratch/certificate-password.txt" "$signing_dir/"
)

if [[ -L "$signing_dir" ]]; then
  printf '%s\n' '签名目录必须是实际目录。' >&2
  exit 1
fi
if [[ ! -e "$signing_dir" ]]; then
  create_certificate
fi
for file in "$certificate" "$pkcs12" "$password_file"; do
  if [[ -L "$file" || ! -f "$file" || ! -s "$file" ]]; then
    printf '签名目录内容不完整，请从备份恢复 %s。\n' "$file" >&2
    exit 1
  fi
done
chmod 700 "$signing_dir"
chmod 600 "$certificate" "$pkcs12" "$password_file"

printf '签名证书保存在 %s\n' "$signing_dir"
printf '%s\n' '请长期备份 certificate.p12 及其密码。丢失或更换签名身份会使用户需要重新授权。'

if [[ -n "$upload_repo" ]]; then
  if ! command -v gh >/dev/null || ! gh auth status >/dev/null 2>&1; then
    printf '%s\n' '请先运行 gh auth login，再执行上传。' >&2
    exit 1
  fi
  gh secret set MACOS_CERTIFICATE_PASSWORD --repo "$upload_repo" < "$password_file"
  base64 < "$pkcs12" | tr -d '\r\n' | gh secret set MACOS_CERTIFICATE --repo "$upload_repo"
else
  printf '%s\n' '可将 certificate.p12 的 Base64 内容和 certificate-password.txt 分别设为 MACOS_CERTIFICATE 和 MACOS_CERTIFICATE_PASSWORD。' \
    '也可使用 --upload OWNER/REPO 上传两项 GitHub Actions Secrets。'
fi
