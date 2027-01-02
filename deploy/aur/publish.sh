#!/bin/bash
# Pushes what prepare.sh made to the AUR. Safe to run again: what is there already is left alone.
#   deploy/aur/publish.sh VERSION FOLDER
set -euo pipefail
version=$1 from=$(realpath "$2") aur=${AUR:-ssh://aur@aur.archlinux.org}
work=$(mktemp -d)
for name in deskstream deskstream-bin deskstream-view deskstream-view-bin; do
  git clone -q "$aur/$name.git" "$work/$name"
  cd "$work/$name"
  # Empty for a new package, which the first push creates. That one takes the name of the package before it.
  there=
  if [ -e PKGBUILD ]; then
    there=$(sed -n 's/^pkgver=//p' PKGBUILD)
    who=$(git log -1 --format=%an) mail=$(git log -1 --format=%ae)
  fi
  # Also when this runs again for an older release.
  if [ "$(printf '%s\n' "$there" "$version" | sort -V | tail -1)" != "$version" ]; then
    echo "$name: $there is newer than $version, left alone"
    continue
  fi
  cp "$from/$name/PKGBUILD" "$from/$name/.SRCINFO" .
  git add PKGBUILD .SRCINFO
  if git diff --cached --quiet; then
    echo "$name: $version is there already"
    continue
  fi
  # As whoever published it before.
  git config user.name "$who"
  git config user.email "$mail"
  git commit -q -m "Update to $version"
  git push -q origin HEAD:master
  echo "$name: updated from ${there:-nothing} to $version"
done
