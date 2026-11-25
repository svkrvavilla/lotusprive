#!/bin/bash
set -e

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$DIR"

BUILD_DMG=0
for arg in "$@"; do
    if [ "$arg" = "--dmg" ]; then
        BUILD_DMG=1
    fi
done

echo "=== Building LotusPrivé Native Rust Release Binary ==="
TARGETS_INSTALLED=$(rustup target list --installed 2>/dev/null || true)

BIN_ARM="target/aarch64-apple-darwin/release/lotus-prive"
BIN_X64="target/x86_64-apple-darwin/release/lotus-prive"
BIN_HOST="target/release/lotus-prive"
FINAL_BIN=""

if command -v lipo >/dev/null 2>&1 \
   && echo "$TARGETS_INSTALLED" | grep -q "aarch64-apple-darwin" \
   && echo "$TARGETS_INSTALLED" | grep -q "x86_64-apple-darwin"; then
    echo "Building Universal Binary (Apple Silicon arm64 + Intel x86_64)..."
    cargo build --release --target aarch64-apple-darwin
    cargo build --release --target x86_64-apple-darwin
    mkdir -p "target/universal-apple-darwin/release"
    FINAL_BIN="target/universal-apple-darwin/release/lotus-prive"
    lipo -create "$BIN_ARM" "$BIN_X64" -output "$FINAL_BIN"
else
    echo "Building single-arch host release binary..."
    cargo build --release
    FINAL_BIN="$BIN_HOST"
fi

APP_NAME="LotusPrivé.app"
APP_DIR="$DIR/../$APP_NAME"

echo "=== Packaging $APP_NAME ==="
# Back up existing Electron bundle if not backed up yet
if [ -d "$APP_DIR" ] && [ ! -d "$DIR/../LotusPrivé.electron.bak" ]; then
    echo "Backing up old Electron app to LotusPrivé.electron.bak..."
    mv "$APP_DIR" "$DIR/../LotusPrivé.electron.bak"
fi

rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS"
mkdir -p "$APP_DIR/Contents/Resources/assets"

# 1. Copy binary
cp "$FINAL_BIN" "$APP_DIR/Contents/MacOS/lotus-prive"
chmod +x "$APP_DIR/Contents/MacOS/lotus-prive"

# 2. Copy Resources (only runtime files needed by the app)
cp "$DIR/../index.html" "$APP_DIR/Contents/Resources/"
cp "$DIR/../library.html" "$APP_DIR/Contents/Resources/"

for asset in lotus-icon-dark.png trayTemplate.png trayTemplate@2x.png app-icon-256.png; do
    if [ -f "$DIR/../assets/$asset" ]; then
        cp "$DIR/../assets/$asset" "$APP_DIR/Contents/Resources/assets/"
    fi
done

if [ -f "$DIR/../assets/icon.icns" ]; then
    cp "$DIR/../assets/icon.icns" "$APP_DIR/Contents/Resources/"
fi

# Bundle static ffmpeg/ffprobe if provided in vendor/macos
if [ -d "$DIR/vendor/macos" ]; then
    mkdir -p "$APP_DIR/Contents/Resources/bin"
    for tool in ffmpeg ffprobe; do
        if [ -f "$DIR/vendor/macos/$tool" ]; then
            cp "$DIR/vendor/macos/$tool" "$APP_DIR/Contents/Resources/bin/$tool"
            chmod +x "$APP_DIR/Contents/Resources/bin/$tool"
        fi
    done
fi

# 3. Create Info.plist
cat << 'EOF' > "$APP_DIR/Contents/Info.plist"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDisplayName</key>
	<string>LotusPrivé</string>
	<key>CFBundleExecutable</key>
	<string>lotus-prive</string>
	<key>CFBundleIconFile</key>
	<string>icon.icns</string>
	<key>CFBundleIdentifier</key>
	<string>com.lotusprive.desktop</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>LotusPrivé</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>1.0.0</string>
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>LSArchitecturePriority</key>
	<array>
		<string>arm64</string>
		<string>x86_64</string>
	</array>
	<key>LSMinimumSystemVersion</key>
	<string>12.0</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSSupportsAutomaticGraphicsSwitching</key>
	<true/>
	<key>NSRequiresAquaSystemAppearance</key>
	<false/>
</dict>
</plist>
EOF

# Ad-hoc sign so Apple Silicon & Intel Macs run clean locally; replace '-' with Developer ID for public notarization
if command -v codesign >/dev/null 2>&1; then
    codesign --force --deep --sign - "$APP_DIR" >/dev/null 2>&1 || true
fi

echo "=== Bundle Created Successfully! ==="
du -sh "$APP_DIR"
file "$APP_DIR/Contents/MacOS/lotus-prive"
ls -lh "$APP_DIR/Contents/MacOS/lotus-prive"

if [ "$BUILD_DMG" = "1" ] && command -v hdiutil >/dev/null 2>&1; then
    DMG_PATH="$DIR/../LotusPrivé-macOS-Universal.dmg"
    STAGE_DIR=$(mktemp -d)
    cp -R "$APP_DIR" "$STAGE_DIR/"
    ln -s /Applications "$STAGE_DIR/Applications"
    rm -f "$DMG_PATH"
    hdiutil create -volname "LotusPrivé" -srcfolder "$STAGE_DIR" -ov -format UDZO "$DMG_PATH"
    rm -rf "$STAGE_DIR"
    echo "=== DMG Created: $DMG_PATH ==="
    ls -lh "$DMG_PATH"
fi
