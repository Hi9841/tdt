#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
version=${1:?Usage: check-packages.sh version [directory]}
dist=$(realpath -- "${2:-$root/dist}")
archive=tdt-$version-linux-x86_64.tar.gz
digest=$(sha256sum "$dist/$archive" | cut -d ' ' -f 1)

for image in ubuntu:24.04 debian:13-slim; do
  docker run --rm -e "version=$version" -v "$dist:/packages:ro" "$image" bash -ec '
    apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "/packages/tdt_${version}-1_amd64.deb"
    test "$(tdt --version)" = "TDT $version"
    dpkg -r tdt
    test ! -e /usr/bin/tdt
  '
done

docker run --rm -e "version=$version" -v "$dist:/packages:ro" fedora:44 bash -ec '
  dnf -y --setopt=install_weak_deps=False install "/packages/tdt-$version-1.x86_64.rpm"
  test "$(tdt --version)" = "TDT $version"
  dnf -y remove tdt
  test ! -e /usr/bin/tdt
'

docker run --rm -e "version=$version" -e "archive=$archive" -e "digest=$digest" \
  -v "$dist:/packages" -v "$root/packaging/linux/PKGBUILD:/PKGBUILD:ro" archlinux:base-devel bash -ec '
  useradd -m builder
  cp /PKGBUILD "/packages/$archive" /home/builder/
  chown builder:builder /home/builder/{PKGBUILD,"$archive"}
  cd /home/builder
  export TDT_PACKAGE_VERSION="$version" TDT_ARCHIVE_SHA256="$digest"
  # Use the runtime dependencies declared by the package, including those
  # that the base-devel image no longer installs by default.
  runuser -u builder -- makepkg --printsrcinfo > /tmp/tdt.srcinfo
  mapfile -t deps < <(sed -n "s/^[[:space:]]*depends = //p" /tmp/tdt.srcinfo)
  test "${#deps[@]}" -gt 0
  pacman -Syu --noconfirm --needed "${deps[@]}"
  runuser -u builder -- makepkg --noconfirm
  package="tdt-$version-1-x86_64.pkg.tar.zst"
  pacman -U --noconfirm "$package"
  test "$(tdt --version)" = "TDT $version"
  pacman -R --noconfirm tdt
  test ! -e /usr/bin/tdt
  cp "$package" /packages/
'
