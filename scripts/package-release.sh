#!/bin/sh
# Package one built target for a release: the CLI archive, plus the macOS app
# zip or the Debian package, each with a .sha256 file.
# usage: scripts/package-release.sh <target triple> <tag, e.g. v0.1.0-beta.8> <out-dir>
set -eu
TARGET="$1"
TAG="$2"
OUT="$3"
NAME="diskdiet-${TAG}-${TARGET}"
BIN="target/${TARGET}/release"
mkdir -p "$OUT/$NAME"
cp "$BIN/diskdiet" "$BIN/diskdiet-gui" "$BIN/diskdiet-menubar" README.md LICENSE "$OUT/$NAME/"
tar -C "$OUT/$NAME" -czf "$OUT/$NAME.tar.gz" .
rm -rf "${OUT:?}/${NAME:?}"
case "$TARGET" in
  *-apple-darwin)
    scripts/bundle-macos.sh "$BIN/diskdiet-gui" "$OUT" "${TAG#v}"
    (cd "$OUT" && ditto -c -k --keepParent "Disk Diet.app" "diskdiet-app-${TAG}-${TARGET}.zip")
    rm -rf "${OUT:?}/Disk Diet.app"
    ;;
  x86_64-unknown-linux-gnu)
    scripts/package-deb.sh "$BIN" "$OUT" "${TAG#v}" amd64
    ;;
esac
cd "$OUT"
for f in *.tar.gz *.zip *.deb; do
  if [ -f "$f" ] && [ ! -f "$f.sha256" ]; then
    shasum -a 256 "$f" > "$f.sha256"
  fi
done
ls -la
