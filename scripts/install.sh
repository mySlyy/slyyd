#!/bin/sh
# Install slyyd on a DART VM.
#
#   curl -fsSL https://raw.githubusercontent.com/mySlyy/slyyd/main/scripts/install.sh | sh
#
# This is the development and bootstrap path. Production DARTs are signed
# read-only images with all state on the data volume (hub architecture ground
# rule 2), so a running VM is not meant to install its own server; the image
# carries it. Use this to bring up a VM by hand, or on a dev box.
#
# Environment:
#   SLYYD_VERSION   tag to install, e.g. v0.1.0 (default: the latest release)
#   SLYYD_PREFIX    install directory (default: /usr/local/bin, else ~/.local/bin)
set -eu

REPO="mySlyy/slyyd"
API="https://api.github.com/repos/$REPO/releases"
DL="https://github.com/$REPO/releases/download"

die() { echo "install: $*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || die "$1 is required"; }

need curl
need uname

case "$(uname -s)" in
  Linux) ;;
  *) die "slyyd runs on Linux (the DART); found $(uname -s)" ;;
esac

case "$(uname -m)" in
  x86_64 | amd64) target="x86_64-unknown-linux-gnu" ;;
  aarch64 | arm64) target="aarch64-unknown-linux-gnu" ;;
  *) die "unsupported architecture $(uname -m)" ;;
esac

version="${SLYYD_VERSION:-}"
if [ -z "$version" ]; then
  # No jq on a minimal image: take the first tag_name the API reports.
  version=$(curl -fsSL "$API/latest" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -1)
  [ -n "$version" ] || die "could not determine the latest release; set SLYYD_VERSION"
fi

prefix="${SLYYD_PREFIX:-}"
if [ -z "$prefix" ]; then
  if [ -w /usr/local/bin ] 2>/dev/null; then
    prefix=/usr/local/bin
  else
    prefix="$HOME/.local/bin"
    echo "install: /usr/local/bin is not writable, using $prefix"
  fi
fi
mkdir -p "$prefix" || die "cannot create $prefix"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM

echo "install: slyyd $version ($target)"
curl -fsSL -o "$tmp/slyyd" "$DL/$version/slyyd-$target" \
  || die "download failed: $DL/$version/slyyd-$target"

# Every release carries SHA256SUMS. Refuse to install if it is missing or does
# not match: a silent mismatch is the one failure mode worth being strict about.
if curl -fsSL -o "$tmp/SHA256SUMS" "$DL/$version/SHA256SUMS"; then
  expected=$(sed -n "s/^\([0-9a-f]\{64\}\)  *slyyd-$target\$/\1/p" "$tmp/SHA256SUMS" | head -1)
  [ -n "$expected" ] || die "SHA256SUMS has no entry for slyyd-$target"
  if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$tmp/slyyd" | cut -d' ' -f1)
  elif command -v shasum >/dev/null 2>&1; then
    actual=$(shasum -a 256 "$tmp/slyyd" | cut -d' ' -f1)
  else
    die "no sha256sum or shasum to verify the download"
  fi
  [ "$expected" = "$actual" ] || die "checksum mismatch: expected $expected, got $actual"
  echo "install: checksum verified"
else
  die "SHA256SUMS is missing from release $version; refusing to install unverified"
fi

chmod 755 "$tmp/slyyd"
mv "$tmp/slyyd" "$prefix/slyyd" || die "cannot write $prefix/slyyd"

echo "install: $prefix/slyyd"
"$prefix/slyyd" --version

case ":$PATH:" in
  *":$prefix:"*) ;;
  *) echo "install: add $prefix to PATH" ;;
esac

cat <<'USAGE'

Next: point it at the agent side on loopback.

  slyyd --listen 127.0.0.1:8443 --upstream ws://127.0.0.1:7319

A non-loopback listener needs TLS, which this version does not implement yet.
  Spec: https://github.com/mySlyy/.github/blob/main/docs/slyyd/spec.md
USAGE
