#!/bin/bash
# Makes both AUR packages for a published release, and builds and starts each one.
# On Arch, as a normal user with sudo:  deploy/aur/prepare.sh 0.1.2 OUT_FOLDER
# LIBRARIES may name a folder that keeps the compiled libraries, and nothing else, for the next time.
set -euo pipefail
version=$1 out=$(realpath -m "$2") here=$(dirname "$(realpath "$0")")
for name in deskstream deskstream-bin; do
  mkdir -p "$out/$name"
  work=$(mktemp -d)
  sed "s/^pkgver=.*/pkgver=$version/; s/^pkgrel=.*/pkgrel=1/" "$here/$name/PKGBUILD" > "$work/PKGBUILD"
  cd "$work"
  updpkgsums
  # The release was tested before it was published.
  if [ -n "${LIBRARIES:-}" ] && [ "$name" = deskstream ]; then
    makepkg --syncdeps --noconfirm --nobuild
    mv "$LIBRARIES" "src/Deskstream-$version/target"
    makepkg --noconfirm --nocheck --noextract
    (cd "src/Deskstream-$version" && CARGO_TARGET_DIR=target "$here/../../.github/libraries.sh" only)
    mv "src/Deskstream-$version/target" "$LIBRARIES"
  else
    makepkg --syncdeps --noconfirm --nocheck
  fi
  # Replaces the one before, as the two cannot be installed together.
  pacman -Qq deskstream > /dev/null 2>&1 && sudo pacman -R --noconfirm deskstream
  sudo pacman -U --noconfirm "$name-$version-1-x86_64.pkg.tar.zst"
  /usr/bin/deskstream help > /dev/null
  /usr/bin/deskstream-ui help > /dev/null
  makepkg --printsrcinfo > .SRCINFO
  cp PKGBUILD .SRCINFO "$out/$name/"
done
