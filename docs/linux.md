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

**Your computer is the community.** People can only connect while Pooch is open on it. Closing the window closes Pooch. While you host, it asks first, however you close the window. Without an answer it closes after eight seconds, or a minute after the last key you pressed, so that logging out isn't held up. To put it out of the way, move it to another workspace, or minimise it if your desktop can. There is no icon in the tray on Linux.

**A firewall on your computer may keep people out, and Pooch can't see whether it does.** Omarchy switches one on by itself, and so do some other systems. Then your friends read that Pooch "couldn't reach the community", even in your own home. Each community has two ports of its own, which stay the same. Open the community's menu and then **Connection**: it names both. If your system has `ufw` (Omarchy, Ubuntu), it also shows the lines to type, ready to copy. `pooch doctor` shows the same. They look like this, with your own numbers:

```sh
sudo ufw allow 21000/tcp comment 'Pooch'
sudo ufw allow 22000/udp comment 'Pooch'
```

**People outside your home also need your router to let them in.** Pooch asks it to, and the Connection panel says what came of it. If the router gave no answer, it may not do such things, or the firewall kept its answer out. A third line in the panel lets the answer in; Pooch asks again every minute.

Most routers do this over UPnP. There Pooch asks for the same public ports each time, so that the people who know them find you again, and closes them when you stop hosting. If Pooch or your computer crashes, they stay open for up to 15 minutes, and on a few routers until you host the same community again. With the two other ways, NAT-PMP and PCP, the router chooses the ports, and they can be others next time. What you opened by hand, Pooch leaves as it is.

**If the router won't do it by itself,** open both ports in its settings: each to the same port on your computer. Then enter the router's public address in the Connection panel, or start with `pooch host --public-address 81.2.3.4`. Pooch puts it into new invite links and tells everyone who is connected. It can't check that the address is right or that the ports are open. Ask a friend outside your home to try. When the address changes, you have to enter the new one. If the router shows an address that begins with 10, 100.64 to 100.127, 172.16 to 172.31 or 192.168, your provider has another router in front, and this can't work.

**If your address changes, somebody may need a new link.** Your home has two addresses: one on its own network, and a public one. Pooch tells people both, and every change, as long as it can still reach them. So whoever can use one of the addresses they know finds you again by themselves, also when an old address comes back. Short commands such as `pooch say` try once and then work with what is saved.

When your computer gets another address at home, some routers hold on to the old one for up to 20 minutes, and friends outside who aren't connected have to wait that long. Keep hosting until then: if you stop and start again in between, those friends need a new link.

But if the only address they can use stops working, they are cut off. That happens to friends outside your home when your internet provider gives you a new public address. After about 40 seconds, they see that Pooch can't reach the community. Make a new invite link and send it to them. If your router opens the ports by itself, Pooch hears of the new address within about a minute, or within an hour if the router only knows NAT-PMP or PCP. Look in the Connection panel whether it is there, and only then make the link. An address that you entered by hand you have to change yourself first. They paste it under **+** and **Join with a link**, or run `pooch join` with it. They stay who they are, and nothing is lost. It doesn't use up the invite. A link that is pasted while they are connected changes nothing.

An agent needs the link too. Stop the program that runs it, and then give `pooch agent add` the agent's name and the new link.

## Update

Close Pooch, then install the newer package in the same way as the first. If Pooch was still open, close it and open it again: until then the old version goes on running.

Your communities stay on the computer, but until the first finished version a newer Pooch can't always read them. Then it says so and changes nothing. You have to start your community again and invite everybody anew. Before you update, ask whoever gave you the package whether this is such a version. Everybody in a community needs to change over at about the same time.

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
