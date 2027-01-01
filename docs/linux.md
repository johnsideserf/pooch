# Pooch on Linux

There is nothing to download yet. This page is for people who got a package from somebody who built one, or who build one themselves (see the end). Please read [what doesn't work yet](../README.md#what-doesnt-work-yet) first: a new version may still mean starting your community again.

One package holds the app and the `pooch` command.

| Your system | Package |
|---|---|
| Ubuntu 22.04 or newer, Debian 12 or newer, and what is built on them, such as Mint 21 | the file ending in `.deb` |
| Arch, and what is built on it, such as Omarchy | the file ending in `.pkg.tar.zst` |

It needs an ordinary PC (64-bit Intel or AMD). There is no package for ARM yet.

## Install

Open a terminal in the folder with the files. If you also got `SHA256SUMS`, check first that nothing was damaged on the way:

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

That doesn't tell you who made the package. Only take one from somebody you trust: installing it gives it full rights over your computer.

On Ubuntu and Debian (the `./` matters):

```sh
sudo apt install ./pooch_*.deb
```

On Arch, with everything up to date (`sudo pacman -Syu`):

```sh
sudo pacman -U pooch-*.pkg.tar.zst
```

Pooch is now in your menu. In a terminal, `pooch --help` shows what the command can do, and `pooch doctor` looks for problems.

## If you host a community

**Your computer is the community.** People can only connect while Pooch is open on it. Closing the window closes Pooch, and it doesn't ask first, whether you use the X or a key of your window manager. To put it out of the way, minimise it or move it to another workspace. There is no icon in the tray on Linux.

**A firewall keeps people out, and Pooch can't see that.** Omarchy switches one on by itself, and so do some other systems. Then your friends read that Pooch "couldn't reach the community", even in your own home. Each community has two ports of its own, which stay the same. This shows them:

```sh
grep -oE '"(relay|quic)_port": *[0-9]+' ~/.local/share/pooch/communities/*/host/profile.json
```

With `ufw` (Omarchy, Ubuntu), let both in. Put your own numbers in place of these:

```sh
sudo ufw allow 21000/tcp comment 'Pooch relay_port'
sudo ufw allow 22000/udp comment 'Pooch quic_port'
```

People outside your home also need your router to let them in. Pooch asks it to, and the Connection panel says what came of it. With `ufw` on, the router's answer may not get through. This lets it in, with your router's address (`ip route` shows it after "default via"), and then switch hosting off and on:

```sh
sudo ufw allow proto udp from 192.168.1.1 port 1900 comment 'Pooch asks the router'
```

**If your address changes, people lose the way.** Many internet providers give a home a new address now and then, and your router may give your computer a new one at home. Whoever has already joined then can't find your community any more, and a new invite link doesn't help them yet.

## Update

Close Pooch, then install the newer package in the same way as the first. Your communities stay. If Pooch was still open, close it and open it again: until then the old version goes on running.

Nothing tells you about new versions yet.

## Remove

```sh
sudo apt remove pooch       # Ubuntu, Debian
sudo pacman -Rs pooch       # Arch
```

Your communities, messages and keys stay on the computer, so that you can install Pooch again and go on. They are in two folders in your home folder:

| Folder | What is in it |
|---|---|
| `~/.local/share/pooch` | your communities, messages, files and secret keys |
| `~/.local/share/chat.pooch.desktop` and `~/.cache/chat.pooch.desktop` | what the window keeps for itself; the second isn't always there |

To delete them too:

```sh
rm -r ~/.local/share/pooch
rm -rf ~/.local/share/chat.pooch.desktop ~/.cache/chat.pooch.desktop
```

**This can't be undone.** Without your recovery code you can't get back into a community as yourself. If you host a community, it is gone for everybody, and the code doesn't bring it back. Files that you saved are in your Downloads folder and stay. If you opened ports in your firewall, close them: `sudo ufw delete allow 21000/tcp`, with your numbers.

## If something is wrong

- **The window stays empty or flickers.** That is mostly the graphics driver, often Nvidia's. Close Pooch and start it from a terminal with `WEBKIT_DISABLE_DMABUF_RENDERER=1 pooch-desktop`. If that helps, please say so in a report, with your graphics card.
- **Anything else:** `pooch doctor` says what it finds and what to do. `pooch --version` shows which build you have.

## Build the packages yourself

You need git, podman, about 15 GB of disk and some patience. Nothing is installed on your computer.

```sh
packaging/linux/build.sh
```

The packages and their checksums are then in `target/linux-packages`. They are built in a container of Ubuntu 22.04, always with the same versions of everything, from the last commit. Two runs on the same commit give the same files. Each commit's package counts as newer than the one before, and the finished version as newer than all of them.

Before you give a package to others, read [the page on licences](licences.md). An AppImage isn't built on purpose, and the reason is there.
