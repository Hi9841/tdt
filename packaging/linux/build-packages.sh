#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
binary=$(realpath -- "${1:?Usage: build-packages.sh path/to/TDT version [output-directory]}")
version=${2:?Supply the version from desktop/Cargo.toml}
dist=$(realpath -m -- "${3:-$root/dist}")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Invalid version: $version" >&2; exit 1; }
[[ $(uname -m) == x86_64 ]] || { echo 'Only x86_64 is supported by this build.' >&2; exit 1; }
[[ $("$binary" --version) == "TDT $version" ]] || { echo 'Binary version does not match the package.' >&2; exit 1; }

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
stage=$scratch/root
mkdir -p -- "$dist"
install -Dm755 -- "$binary" "$stage/usr/bin/tdt"
install -Dm644 -- "$root/packaging/linux/io.github.Hi9841.TDT.desktop" "$stage/usr/share/applications/io.github.Hi9841.TDT.desktop"
install -Dm644 -- "$root/branding/tdt-app-icon.png" "$stage/usr/share/pixmaps/io.github.Hi9841.TDT.png"
for name in LICENSE NOTICE THIRD_PARTY_NOTICES.md; do
  install -Dm644 -- "$root/$name" "$stage/usr/share/doc/tdt/$name"
done
desktop-file-validate "$stage/usr/share/applications/io.github.Hi9841.TDT.desktop"
archive=$dist/tdt-$version-linux-x86_64.tar.gz
tar --owner=0 --group=0 --numeric-owner -czf "$archive" -C "$stage" usr

mkdir -p "$stage/DEBIAN"
cat > "$stage/DEBIAN/control" <<EOF
Package: tdt
Version: $version-1
Section: utils
Priority: optional
Architecture: amd64
Maintainer: TDT <Hi9841@users.noreply.github.com>
Homepage: https://github.com/Hi9841/tdt
Depends: libc6 (>= 2.39), libgcc-s1, libasound2t64, libfontconfig1, libfreetype6, libxcb1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libvulkan1, xdg-utils
Recommends: mesa-vulkan-drivers
Description: Offline speech-to-text dictation
 Transcribes speech locally and copies the text to the clipboard.
EOF
dpkg-deb --root-owner-group --build "$stage" "$dist/tdt_${version}-1_amd64.deb"

mkdir -p "$scratch/rpm/SOURCES"
cp -- "$archive" "$scratch/rpm/SOURCES/tdt.tar.gz"
cat > "$scratch/tdt.spec" <<EOF
Name: tdt
Version: $version
Release: 1
Summary: Offline speech-to-text dictation
License: PolyForm-Noncommercial-1.0.0
URL: https://github.com/Hi9841/tdt
Source0: tdt.tar.gz
ExclusiveArch: x86_64
Requires: fontconfig, freetype, libwayland-client.so.0()(64bit), vulkan-loader, xdg-utils
Recommends: mesa-vulkan-drivers
%description
Transcribes speech locally and copies the text to the clipboard.
%install
mkdir -p %{buildroot}
tar -xzf %{SOURCE0} -C %{buildroot}
%files
/usr/bin/tdt
/usr/share/applications/io.github.Hi9841.TDT.desktop
/usr/share/pixmaps/io.github.Hi9841.TDT.png
%dir /usr/share/doc/tdt
%license /usr/share/doc/tdt/LICENSE
%doc /usr/share/doc/tdt/NOTICE
%doc /usr/share/doc/tdt/THIRD_PARTY_NOTICES.md
EOF
rpmbuild -bb --define "_topdir $scratch/rpm" --define 'debug_package %{nil}' "$scratch/tdt.spec"
cp -- "$scratch/rpm/RPMS/x86_64/tdt-$version-1.x86_64.rpm" "$dist/"
