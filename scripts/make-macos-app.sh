#!/usr/bin/env bash
# 从交叉编译产物手工组装 macOS .app bundle(参照 tauri-bundler macos/app.rs 布局),
# 并用 certs/ 下的自签开发证书签名。
#
# 为什么不用 ad-hoc 签名:ad-hoc 签名的 cdhash 每次构建都会变化,macOS 的
# “输入监控”等 TCC 授权绑定二进制身份,重新构建后授权会静默失效。固定使用
# 同一张自签证书可以让授权跨构建保留。
#
# 用法: scripts/make-macos-app.sh <binary-path> <out-dir>
# 依赖: rcodesign(cargo install apple-codesign)、zip
set -euo pipefail

BIN="$1"
OUT="$2"
APP="$OUT/ScreenTimer.app"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CERT_DIR="$ROOT/certs"
SRC_TAURI="$ROOT/src-tauri"
CERT_KEY="$CERT_DIR/macos-dev.key"
CERT_PEM="$CERT_DIR/macos-dev.crt"

if [ ! -f "$CERT_KEY" ] || [ ! -f "$CERT_PEM" ]; then
  echo "缺少开发签名证书,先生成:" >&2
  mkdir -p "$CERT_DIR"
  rcodesign generate-self-signed-certificate \
    --algorithm ecdsa \
    --profile apple-development \
    --person-name "ScreenTimer Development" \
    --pem-filename "$CERT_DIR/macos-dev"
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/icons"

cp "$BIN" "$APP/Contents/MacOS/screentimer"
chmod +x "$APP/Contents/MacOS/screentimer"

# 应用图标(Info.plist 的 CFBundleIconFile)
cp "$SRC_TAURI/icons/icon.icns" "$APP/Contents/Resources/icon.icns"
# 托盘图标资源(iconPath: icons/32x32.png,按相对资源路径放入 Resources)
cp "$SRC_TAURI/icons/32x32.png" "$APP/Contents/Resources/icons/32x32.png"

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>English</string>
	<key>CFBundleDisplayName</key>
	<string>ScreenTimer</string>
	<key>CFBundleExecutable</key>
	<string>screentimer</string>
	<key>CFBundleIdentifier</key>
	<string>com.screentimer.desktop</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>ScreenTimer</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>0.1.0</string>
	<key>CFBundleVersion</key>
	<string>0.1.0</string>
	<key>CSResourcesFileMapped</key>
	<true/>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.utilities</string>
	<key>LSMinimumSystemVersion</key>
	<string>11.0</string>
	<key>CFBundleIconFile</key>
	<string>icon.icns</string>
	<key>LSRequiresCarbon</key>
	<true/>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSHumanReadableCopyright</key>
	<string>Copyright &#169; 2026 ScreenTimer contributors</string>
</dict>
</plist>
PLIST

# 用固定身份签名(替换链接器的 ad-hoc 签名),授权才能跨构建保留。
rcodesign sign \
  --pem-file "$CERT_KEY" \
  --pem-file "$CERT_PEM" \
  "$APP"

# 从输出目录打包 zip(保留 ScreenTimer.app 顶层目录)
(cd "$OUT" && rm -f "ScreenTimer_0.1.0_aarch64.app.zip" && zip -qr -y "ScreenTimer_0.1.0_aarch64.app.zip" "ScreenTimer.app")
echo "APP: $APP"
echo "ZIP: $OUT/ScreenTimer_0.1.0_aarch64.app.zip"
