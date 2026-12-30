#!/bin/bash
# For the cache of the release workflow, which holds the compiled libraries and nothing of our own.
#   .github/libraries.sh key             what they depend on besides Cargo.lock, for the cache's name
#   .github/libraries.sh only [OPTIONS]  removes our own crates from the target folder, before it is kept
set -euo pipefail
case $1 in
  key)
    {
      rustc -Vv
      cc --version | head -1
      x86_64-w64-mingw32-gcc --version 2> /dev/null | head -1 || true
      # Of the system. FFmpeg and the others are used only by our own crates, which are always compiled.
      if command -v pacman > /dev/null; then
        LC_ALL=C pacman -Si opus sdl3 wayland | grep -E '^(Name|Version)'
      else
        for lib in opus sdl3 wayland-client; do echo "$lib $(pkg-config --modversion "$lib" 2> /dev/null || echo none)"; done
      fi
    } | sha256sum | cut -c1-16
    ;;
  only)
    shift
    # shellcheck disable=SC2046 # one option and one name for each
    cargo clean --release --locked "$@" $(printf -- '-p %s ' $(ls crates))
    ;;
  *) exit 1 ;;
esac
