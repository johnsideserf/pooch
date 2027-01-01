#!/bin/bash
# Builds Pooch's Linux packages, a .deb and one for Arch, in containers:
#
#   packaging/linux/build.sh [FOLDER]
#
# The packages and their checksums go to FOLDER (target/linux-packages if you
# don't name one). It needs git, podman, about 15 GB of disk and 5 GB of
# memory. Nothing is installed on this computer. JOBS=8 uses more of the
# processor; it starts with 2.
#
# It builds the last commit and never what isn't committed, because whoever
# gets a package has to be able to find its source.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(git -C "$here" rev-parse --show-toplevel)
out=$(realpath -m "${1:-$repo/target/linux-packages}")
# To move to a newer image, see the Containerfile.
arch_image=docker.io/library/archlinux:base-devel@sha256:b24d40a3edadc14246e3a45f250e92e4f3b64a2ba56d0ba9af91e22e3f5f9dd8

if [ -n "$(git -C "$repo" status --porcelain)" ]; then
  echo "Some changes aren't committed. They won't be in the package." >&2
fi
commit=$(git -C "$repo" rev-parse HEAD)
time=$(git -C "$repo" show -s --format=%ct HEAD)
stamp=$(date -u -d "@$time" +%Y%m%d.%H%M)
base=$(git -C "$repo" show HEAD:Cargo.toml | sed -n 's/^version = "\(.*\)"$/\1/p')

# Every commit's package is newer than the one before, and the finished
# version is newer than all of them. Debian writes that with a tilde. Arch
# has none, but takes letters after a number for "before that number".
export DEB_VERSION="$base~$stamp"
export ARCH_VERSION="${base}dev$stamp"
export POOCH_BUILD="$base ($stamp, commit ${commit:0:10})"
export SOURCE_DATE_EPOCH=$time
echo "Building Pooch $POOCH_BUILD"

work=$(mktemp -d "${TMPDIR:-/tmp}/pooch-linux.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/src" "$work/out"
# (As if just written, so that cargo builds all of Pooch again.)
git -C "$repo" archive "$commit" | tar -x --touch -C "$work/src"

podman build --tag pooch-linux-builder --file "$work/src/packaging/linux/Containerfile" "$work/src/packaging/linux"
podman run --rm --memory "${MEMORY:-6g}" \
  --volume "$work/src:/src" --volume "$work/out:/out" --volume pooch-linux-cache:/cache \
  --env DEB_VERSION --env POOCH_BUILD --env SOURCE_DATE_EPOCH --env CARGO_BUILD_JOBS="${JOBS:-2}" \
  pooch-linux-builder bash packaging/linux/deb.sh
podman run --rm --network none --memory 2g \
  --volume "$work/src/packaging/linux:/in:ro" --volume "$work/out:/out" \
  --env ARCH_VERSION --env SOURCE_DATE_EPOCH \
  "$arch_image" bash /in/arch.sh

(cd "$work/out" && sha256sum -- *.deb *.pkg.tar.zst >SHA256SUMS)
mkdir -p "$out"
cp "$work/out"/* "$out/"
echo "Done, in $out:"
cat "$work/out/SHA256SUMS"
