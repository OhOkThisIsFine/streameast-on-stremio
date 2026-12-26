#!/usr/bin/env bash
# Package only native binaries. Run from a full, version-stamped checkout.
set -euo pipefail
cd "$(dirname "$0")/.."

# Keep the package and Cargo output on the same native target even when
# Cargo configuration redirects the default target or build directory.
host=$(rustc -vV | sed -n 's/^host: //p')
case "$(uname -sm) $host" in
  'Linux x86_64 x86_64-unknown-linux-'*) platform=linux; arch=x64; debarch=amd64
    digest=a531f5c08156828506cb0db029ef0ed4c4411482a2961763bcb1408ff2dbc0c0 ;;
  'Linux aarch64 aarch64-unknown-linux-'*) platform=linux; arch=arm64; debarch=arm64
    digest=7fee839b2ac4e5f1ed4cf56c2e484b317e9ca8e06b7829fa10ba465a98251e67 ;;
  'Darwin x86_64 x86_64-apple-darwin') platform=darwin; arch=x64
    digest=4cb7bb2d4757f21159359588d340a77df31c6055af4948e0891de910474f7f06 ;;
  'Darwin arm64 aarch64-apple-darwin') platform=darwin; arch=arm64
    digest=6de622de10ad1bd66a25d6d5d9cef09aafc9b9985a79e83dfa0d52f0c93be406 ;;
  *) echo 'Unsupported host' >&2; exit 1 ;;
esac
if [[ -n "${1:-}" && "$1" != "$platform-$arch" ]]; then
  echo "Expected $1, running on $platform-$arch" >&2
  exit 1
fi
if [[ $platform == darwin ]]; then export MACOSX_DEPLOYMENT_TARGET=13.5; fi
target_dir="${CARGO_TARGET_DIR:-$PWD/target}"
native=(--locked --release --target "$host" --target-dir "$target_dir")
worker="$target_dir/$host/release/streameast"
# CI reports compilation and package verification separately. Local builds do both.
case "${2:-all}" in
  all|compile)
    export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/build"$'\037'"--remap-path-prefix=$PWD=/src"
    if [[ -n "${CARGO_HOME:-}" ]]; then
      CARGO_ENCODED_RUSTFLAGS+=$'\037'"--remap-path-prefix=$CARGO_HOME=/cargo"
    fi
    cargo build "${native[@]}" --bin streameast
    cargo test "${native[@]}" --lib --bin streameast --test server
    if [[ ${2:-all} == compile ]]; then exit 0; fi ;;
  package) ;;
  *) echo 'Expected compile or package' >&2; exit 1 ;;
esac

version=$("$worker" --version)
version=${version#streameast }
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
package_id=$(cargo pkgid --locked)
if [[ "$version" != "${package_id##*[@#]}" ]]; then
  echo "Worker version $version does not match $package_id" >&2
  exit 1
fi
out="$PWD/target/installer"
mkdir -p "$out"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
runtime="node-v26.15.0-$platform-$arch"
curl -fsSL "https://nodejs.org/dist/v26.15.0/$runtime.tar.gz" -o "$stage/node.tar.gz"
(cd "$stage" && echo "$digest  node.tar.gz" | shasum -a 256 -c -)
tar -xzf "$stage/node.tar.gz" -C "$stage" "$runtime/bin/node" "$runtime/LICENSE"
node="$stage/$runtime/bin/node"
"$node" --permission --allow-net --disallow-code-generation-from-strings --eval 'void 0'
"$node" --check src/native.cjs

install_payload() {
  mkdir -p "$1" "$2"
  install -m 755 "$worker" "$1/streameast"
  install -m 755 "$node" "$1/node"
  install -m 644 "$stage/$runtime/LICENSE" "$2/Node-LICENSE.txt"
}

if [[ $platform == linux ]]; then
  root="$stage/root"
  install_payload "$root/usr/lib/streameast" "$root/usr/share/doc/streameast"
  install -Dm644 installer/streameast.desktop "$root/usr/share/applications/streameast.desktop"
  install -Dm644 installer/streameast.desktop "$root/etc/xdg/autostart/streameast.desktop"
  install -Dm644 installer/streameast.svg "$root/usr/share/icons/hicolor/scalable/apps/streameast.svg"
  mkdir "$root/DEBIAN"
  cat > "$root/DEBIAN/control" <<EOF
Package: streameast
Version: $version
Architecture: $debarch
Maintainer: StreamEast for Stremio <noreply@github.com>
Section: video
Priority: optional
Depends: libc6 (>= 2.35), libgcc-s1, libstdc++6, ca-certificates, zenity, pkexec | policykit-1
Description: Local StreamEast add-on helper for Stremio
 Runs on the viewing device and starts at desktop login.
EOF
  package="$out/StreamEast-Linux-$arch.deb"
  dpkg-deb --build --root-owner-group "$root" "$package"
  [[ $(dpkg-deb -f "$package" Version) == "$version" ]]
  [[ $(dpkg-deb -f "$package" Architecture) == "$debarch" ]]
  dpkg-deb --extract "$package" "$stage/check"
  cmp installer/streameast.desktop "$stage/check/etc/xdg/autostart/streameast.desktop"
  bin="$stage/check/usr/lib/streameast"
else
  image="$stage/image"
  app="$image/StreamEast.app"
  bin="$app/Contents/MacOS"
  resources="$app/Contents/Resources"
  install_payload "$bin" "$resources"
  sed "s/@VERSION@/$version/g" installer/Info.plist > "$app/Contents/Info.plist"
  plutil -lint "$app/Contents/Info.plist"
  sips -s format icns installer/streameast.svg --out "$resources/StreamEast.icns"
  # Default Mac volumes are case insensitive. Never overwrite the Rust worker.
  launcher=$(plutil -extract CFBundleExecutable raw -o - "$app/Contents/Info.plist")
  if [[ -e "$bin/$launcher" ]]; then echo 'Launcher name collides with a helper' >&2; exit 1; fi
  swiftc -O -swift-version 5 installer/MacHelper.swift installer/StreamEast.swift -o "$bin/$launcher"
  cmp "$worker" "$bin/streameast"
  for exe in node streameast "$launcher"; do
    [[ $(lipo -archs "$bin/$exe") == "$(uname -m)" ]]
  done
  # Local code signatures for the preview. No Apple distribution identity is used.
  codesign --force --sign - "$bin/streameast"
  codesign --force --sign - "$app"
  codesign --verify --deep --strict "$app"
  ln -s /Applications "$image/Applications"
  package="$out/StreamEast-macOS-$arch.dmg"
  hdiutil create -quiet -ov -format UDZO -volname StreamEast -srcfolder "$image" "$package"
  hdiutil verify "$package"
  mkdir "$stage/check"
  hdiutil attach "$package" -readonly -nobrowse -mountpoint "$stage/check"
  trap 'hdiutil detach "$stage/check" && rm -rf "$stage"' EXIT
  codesign --verify --deep --strict "$stage/check/StreamEast.app"
  bin="$stage/check/StreamEast.app/Contents/MacOS"
  swiftc -swift-version 5 installer/MacHelper.swift tests/MacHelperTests.swift -o "$stage/test-helper"
  "$stage/test-helper" "$bin/streameast" "$package"
fi
"$bin/node" tests/package.cjs "$version" "$arch"
shasum -a 256 "$package"
