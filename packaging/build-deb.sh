#!/bin/bash
# Builds target/anypad_<version>_amd64.deb. The program is linked statically, so one package works
# on different Debian and Ubuntu versions.
# Needs: rustup target add x86_64-unknown-linux-musl
set -euo pipefail
cd "$(dirname "$0")/.."

target=x86_64-unknown-linux-musl
# Keeps the home directory of whoever builds this out of the program.
export RUSTFLAGS="--remap-path-prefix=$HOME=/build"
cargo build --locked --release --target "$target"

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
chmod 755 "$root"

install -Dm755 -s "target/$target/release/anypad" "$root/usr/bin/anypad"
install -Dm644 README.md "$root/usr/share/doc/anypad/README.md"
install -Dm644 docs/GUIDE.md "$root/usr/share/doc/anypad/GUIDE.md"
install -Dm644 LICENSE "$root/usr/share/doc/anypad/copyright"
install -Dm755 -t "$root/DEBIAN" packaging/deb/postinst packaging/deb/prerm
cat > "$root/DEBIAN/control" <<CONTROL
Package: anypad
Version: $version
Architecture: amd64
Section: games
Priority: optional
Maintainer: pd-phuc <pd-phuc@users.noreply.github.com>
Homepage: https://github.com/pd-phuc/bluetooth-controller-mapping
Depends: bluez, systemd, udev
Installed-Size: $(du -sk --exclude=DEBIAN "$root" | cut -f1)
Description: use phone-oriented Bluetooth controllers as a standard pad
 AnyPad makes Bluetooth controllers that are made for phones work on a computer
 as a standard Xbox, PlayStation or Switch controller. It fixes the button
 order, avoids connection drops and runs in the background.
CONTROL

output="target/anypad_${version}_amd64.deb"
dpkg-deb --root-owner-group --build "$root" "$output"
