#!/bin/sh
# Builds dist/Spool.app: a background app with only a menu bar icon (no Dock
# icon), so the Accessibility permission belongs to Spool itself instead of to
# the terminal that started it. Its Finder icon is drawn by `spool icon`.
#
#   scripts/bundle-macos.sh && open dist/Spool.app
#
# macOS ties the Accessibility permission to the app's signature. Run
# scripts/macos-signing-cert.sh once, and every build is signed with the same
# certificate, so the permission survives rebuilds. Without it the bundle is
# signed ad hoc, which differs on every build, and you have to remove Spool from
# System Settings → Privacy & Security → Accessibility and add it again.
#
# SPOOL_SIGN_IDENTITY picks another certificate (e.g. a Developer ID).
# SPOOL_BINARY bundles an already built binary (the release workflow's
# universal one) instead of building one.
set -eu

cd "$(dirname "$0")/.."
bin=${SPOOL_BINARY:-target/release/spool}
if [ -z "${SPOOL_BINARY:-}" ]; then
    cargo build --release -p spool-wm
fi

app=dist/Spool.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/spool"

iconset=$(mktemp -d)/Spool.iconset
"$bin" icon "$iconset" >/dev/null
iconutil -c icns "$iconset" -o "$app/Contents/Resources/Spool.icns"
rm -rf "$(dirname "$iconset")"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)

cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Spool</string>
    <key>CFBundleIdentifier</key><string>dev.spool.app</string>
    <key>CFBundleExecutable</key><string>spool</string>
    <key>CFBundleIconFile</key><string>Spool</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${version}</string>
    <key>CFBundleVersion</key><string>${version}</string>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
    <key>LSUIElement</key><true/>
</dict>
</plist>
EOF

identity=${SPOOL_SIGN_IDENTITY:-Spool Development}
if security find-identity -p codesigning | grep -q "\"$identity\""; then
    codesign --force --sign "$identity" "$app"
    echo "built $app, signed with \"$identity\""
else
    codesign --force --sign - "$app"
    echo "built $app, signed ad hoc"
    echo "warning: no \"$identity\" certificate, so macOS will ask for the" >&2
    echo "Accessibility permission again after every rebuild." >&2
    echo "Run scripts/macos-signing-cert.sh once to fix that." >&2
fi
