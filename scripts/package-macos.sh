#!/bin/sh
# Makes dist/Notes.app.
# Usage: scripts/package-macos.sh <binary>...
# Several binaries for different processors are combined into one.
set -eu

app=dist/Notes.app
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create "$@" -output "$app/Contents/MacOS/notes"
sed "s/@VERSION@/$version/" packaging/Info.plist >"$app/Contents/Info.plist"
cp LICENSE assets/FiraMono-LICENSE "$app/Contents/Resources"
# Not a real signature, but Apple silicon does not run anything without one.
codesign --force --sign - "$app"
