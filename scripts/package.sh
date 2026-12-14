#!/usr/bin/env bash
# Packs the release builds into one archive for this system, in dist/.
#
#     scripts/package.sh linux   VERSION   (after building on Linux)
#     scripts/package.sh windows VERSION   (after building on Windows)
#     scripts/package.sh macos   VERSION   (after building both Mac targets)
#
# What it expects already built (see .github/workflows/release.yml):
#   linux:   target/release/mini-daw, target/release/librunedsp.so
#   windows: target/release/mini-daw.exe, target/release/runedsp.dll
#   macos:   target/{aarch64,x86_64}-apple-darwin/release/mini-daw and
#            librunedsp.dylib (joined into universal files here)
#
# Prints the archive's path on its last line.
set -euo pipefail

os="${1:?linux, windows or macos}"
version="${2:-dev}"
root="$(cd "$(dirname "$0")/.." && pwd)"
dist="$root/dist"
mkdir -p "$dist"

readme() {
  # $1: how to start it on this system
  cat <<EOF
mini-daw $version: a small DAW with the RuneDSP synth built in
https://github.com/ValkyrieSentinel/runedsp

$1

With no options mini-daw opens its window and plays through the system's
sound output. A MIDI keyboard that is plugged in before it starts plays the
selected track. Run it with --help for the typed commands, export to
WAV/FLAC/MP3/MIDI, and the other options.

runedsp.clap is the same synth as a CLAP plugin for DAWs such as Reaper or
Bitwig; copy it into your CLAP plugin folder.

mini-daw is MIT licensed (LICENSE). MP3 export uses LAME (LGPL-3.0), compiled
in; its source and mini-daw's are at the address above.
EOF
}

case "$os" in
linux)
  name="mini-daw-$version-linux-x86_64"
  out="$dist/$name"
  rm -rf "$out" && mkdir -p "$out"
  cp "$root/target/release/mini-daw" "$out/"
  cp "$root/target/release/librunedsp.so" "$out/runedsp.clap"
  cp "$root/LICENSE" "$out/"
  readme "Start: ./mini-daw (or double-click it).
It plays through JACK when a JACK server runs, otherwise through ALSA
(which reaches PipeWire and PulseAudio too). Needs a desktop with OpenGL.
The plugin goes in ~/.clap/." > "$out/README.txt"
  tar -C "$dist" -czf "$dist/$name.tar.gz" "$name"
  echo "$dist/$name.tar.gz"
  ;;
windows)
  name="mini-daw-$version-windows-x86_64"
  out="$dist/$name"
  rm -rf "$out" && mkdir -p "$out"
  cp "$root/target/release/mini-daw.exe" "$out/"
  cp "$root/target/release/runedsp.dll" "$out/runedsp.clap"
  cp "$root/LICENSE" "$out/LICENSE.txt"
  readme "Start: double-click mini-daw.exe. Windows SmartScreen may warn that the
app is from an unknown publisher (it is not signed): click More info, then
Run anyway. A console window opens next to mini-daw's window; it shows
messages and closes with it.
The plugin goes in C:\\Program Files\\Common Files\\CLAP\\." | sed 's/$/\r/' > "$out/README.txt"
  (cd "$dist" && 7z a -tzip -bso0 "$name.zip" "$name")
  echo "$dist/$name.zip"
  ;;
macos)
  name="mini-daw-$version-macos"
  out="$dist/$name"
  rm -rf "$out" && mkdir -p "$out"
  arm="$root/target/aarch64-apple-darwin/release"
  x86="$root/target/x86_64-apple-darwin/release"

  app="$out/mini-daw.app"
  mkdir -p "$app/Contents/MacOS"
  lipo -create "$arm/mini-daw" "$x86/mini-daw" -output "$app/Contents/MacOS/mini-daw"
  cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>mini-daw</string>
  <key>CFBundleDisplayName</key><string>mini-daw</string>
  <key>CFBundleIdentifier</key><string>io.github.valkyriesentinel.mini-daw</string>
  <key>CFBundleExecutable</key><string>mini-daw</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version#v}</string>
  <key>CFBundleVersion</key><string>${version#v}</string>
  <key>LSMinimumSystemVersion</key><string>${MACOSX_DEPLOYMENT_TARGET:-11.0}</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF

  clap="$out/runedsp.clap"
  mkdir -p "$clap/Contents/MacOS"
  lipo -create "$arm/librunedsp.dylib" "$x86/librunedsp.dylib" -output "$clap/Contents/MacOS/runedsp"
  cat > "$clap/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>runedsp</string>
  <key>CFBundleIdentifier</key><string>io.github.valkyriesentinel.runedsp</string>
  <key>CFBundleExecutable</key><string>runedsp</string>
  <key>CFBundlePackageType</key><string>BNDL</string>
  <key>CFBundleShortVersionString</key><string>${version#v}</string>
  <key>CFBundleVersion</key><string>${version#v}</string>
</dict>
</plist>
EOF

  # not signed by a developer: an ad-hoc signature lets it run at all on
  # Apple Silicon; Gatekeeper still asks the first time
  codesign --force --deep --sign - "$app"
  codesign --force --deep --sign - "$clap"
  cp "$root/LICENSE" "$out/"
  readme "Start: drag mini-daw.app into Applications and open it. The app is not
signed by a registered developer, so the first time macOS says it cannot
check it: open System Settings, Privacy & Security, and click Open Anyway
next to mini-daw (on older macOS: right-click the app, Open, then Open).
Works on Apple Silicon and Intel Macs, macOS ${MACOSX_DEPLOYMENT_TARGET:-11.0} or newer.
New songs are saved in your home folder unless you pick another.
From Terminal: mini-daw.app/Contents/MacOS/mini-daw --help
The plugin goes in ~/Library/Audio/Plug-Ins/CLAP/." > "$out/README.txt"
  (cd "$dist" && ditto -c -k --sequesterRsrc --keepParent "$name" "$name.zip")
  echo "$dist/$name.zip"
  ;;
*)
  echo "unknown system: $os" >&2
  exit 1
  ;;
esac
