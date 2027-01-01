#!/bin/bash
# Runs in the container that build.sh starts: builds the app and the `pooch`
# command from /src, and puts the .deb into /out.
set -euo pipefail

# Rust's own library is part of the program, and its notices are for one
# version (docs/licences.md).
want=$(node -p 'require("/src/licences/parts.json").others.find((o) => o.name === "Rust standard library").version')
have=$(rustc --version | cut -d" " -f2)
if [ "$want" != "$have" ]; then
  echo "The notices are for Rust $want, and this is $have. See docs/licences.md." >&2
  exit 1
fi

mkdir -p /cache/target
ln -s /cache/target target
pnpm --dir apps/desktop install --frozen-lockfile
# Builds the window, the app and (tauri.linux.conf.json) the command.
rm -rf target/release/bundle
pnpm --dir apps/desktop tauri build --ci -- --locked

# Tauri's package is right but for what follows.
tree=/tmp/pooch
dpkg-deb --raw-extract target/release/bundle/deb/*.deb "$tree"

# 1. The libraries that the programs really need, with their versions.
mkdir -p /tmp/deps/debian
touch /tmp/deps/debian/control
mapfile -t programs < <(find "$tree/usr" -type f -exec file {} + | sed -n 's/: *ELF .*//p')
needs=$(cd /tmp/deps && dpkg-shlibdeps -O "${programs[@]}" | sed -n 's/^shlibs:Depends=//p')
[ -n "$needs" ]

# 2. A version that updates in the right order.
sed -i -e "s/^Version:.*/Version: $DEB_VERSION/" -e "s/^Depends:.*/Depends: $needs/" "$tree/DEBIAN/control"
grep -q "^Version: $DEB_VERSION$" "$tree/DEBIAN/control"
grep -q "^Depends: .*libwebkit2gtk-4.1-0" "$tree/DEBIAN/control"

# 3. Desktops look for a window's name and icon under the name that the window
# gives itself, which is the program's.
mv "$tree/usr/share/applications/Pooch.desktop" "$tree/usr/share/applications/pooch-desktop.desktop"
sed -i 's/Pooch\.desktop/pooch-desktop.desktop/' "$tree/DEBIAN/md5sums"

# 4. The same bytes from the same commit: no times of day, no order of files.
find "$tree" -exec touch --no-dereference --date="@$SOURCE_DATE_EPOCH" {} +
name=pooch_${DEB_VERSION//\~/-}_$(dpkg --print-architecture).deb
dpkg-deb --root-owner-group -Zxz --build "$tree" "/out/$name"

# What it asks of a system. Ubuntu 22.04 has glibc 2.35.
glibc=$(objdump -T "${programs[@]}" | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
echo "Needs $glibc or newer."
if [ "$(printf '%s\n' "$glibc" GLIBC_2.35 | sort -V | tail -1)" != GLIBC_2.35 ]; then
  echo "That is newer than Ubuntu 22.04 has." >&2
  exit 1
fi
