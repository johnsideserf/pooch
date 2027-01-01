#!/bin/bash
# Runs in the Arch container that build.sh starts: makes the package for Arch
# from the .deb in /out, and puts it beside that.
set -euo pipefail

# makepkg refuses to run as root.
useradd --create-home maker
cp /in/PKGBUILD /home/maker/
cp /out/pooch_*.deb /home/maker/pooch.deb
chown -R maker: /home/maker
# Without looking for the dependencies: nothing is compiled here.
runuser -u maker -- env --chdir=/home/maker PKGDEST=/home/maker makepkg --nodeps
cp /home/maker/pooch-*.pkg.tar.zst /out/
