<p align="center"><img src=".github/pogue-arcade.svg" width="128" alt=""></p>

<h1 align="center">pogue-arcade</h1>

<p align="center"><i>Every station of an internet cafe, from one desk.</i></p>

pogue-arcade is the desk's side of [Pogue](https://github.com/geoffwoollams/pogue)'s arcade mode, for internet cafes, clubs and other places where visitors play for a set time. Each computer that visitors use, a station, runs Pogue in arcade mode. This app, on the computer at the desk, shows all of them and gives them time.

![Five stations: one playing, one running out of time, one whose time is up, one free and one locked](.github/screenshot.png)

- **All stations at a glance**: free, playing, running out of time, time up, locked or not reachable, with the game and the time left.
- **Give time** to one station or to several at once: 15, 30 or 60 minutes, or any other number.
- **Add time** when the same visitor goes on: their game and everything they saved stay.
- **New session** for the next visitor: it closes the games and destroys what the last visitor saved. It asks first, and it can't be undone.
- **Lock, unlock, send a message** to a station's screen, or end a session.
- **A sound and a mark** when a station's time is up.
- **A list of sessions**: station, start, minutes given and end. It is kept on the desk's computer only, and can be saved as CSV. It holds no names, prices or payments.
- **A code to open the app**, if you want one.

It is in English, Māori, Chinese, French, Russian, Spanish, Portuguese, German, Japanese, Korean, Italian, Polish, Ukrainian, Turkish and Pirate.

## Getting started

1. Download `pogue-arcade-x86_64` (Intel and AMD) or `pogue-arcade-aarch64` (ARM64, where `uname -m` says `aarch64`) from the [releases](https://github.com/geoffwoollams/pogue-arcade/releases), make it executable and run it. It is one file, needs no installation and runs on any Linux distribution with glibc 2.31 or later.
2. At a station, turn on arcade mode in Pogue's settings and have it show a code.
3. In pogue-arcade choose **Add a station**, pick the station from the list and type the code. A station on another network isn't in the list: type its address instead.

The desk and the stations have to be on the same network, or able to reach each other. A station listens on TCP port 47640, and is found through mDNS (UDP port 5353): if a firewall runs on the station, open these two, and on the desk's computer the second.

## Good to know

- **A station keeps its own time.** With the network cable pulled out or the desk's computer turned off, it goes on counting and locks when its time is up. Changing its clock makes no difference. After a restart it is locked, with the time that was left, less a few seconds.
- **No other computer on the network can give a station time.** Only the desks you added it to can: the code for that works once and for five minutes, and everything a desk and a station say to each other is encrypted. A station's name and address are announced openly on the network.
- **Forgotten the code to open the app?** Start it once with `--reset-code` in a terminal: `./pogue-arcade-x86_64 --reset-code`. Anyone who can use the desk's account on that computer can do the same, so keep that account to yourself.
- **A disk can be copied to several stations.** A copy notices the other computer by its network card, makes itself a new key and has to be added like any other station. So does a station whose network card was replaced.
- **Your data** is in `~/.config/pogue-arcade`. The file `owner.key` in it is what the stations know this desk by: keep it private.
- **Chinese, Japanese and Korean** need a font for them on the computer, such as Noto Sans CJK.

## Licence

pogue-arcade is free software under the [GNU General Public License](LICENSE), version 3 or later. Its protocol library, in `protocol`, is under the [GNU Lesser General Public License](protocol/LICENSE), version 3 or later. Both have an additional term under section 7(b) of the GPL: the notice "Based on pogue-arcade by Geoff Woollams, https://github.com/geoffwoollams/pogue-arcade" must be kept in every copy, modified version and work based on them. See [NOTICE](NOTICE).

The typeface is [Inter](https://rsms.me/inter/), under the [SIL Open Font License](app/fonts/OFL.txt). The licences of everything built into the program are in the `LICENCES.txt` that comes with it.
