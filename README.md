<p align="center"><img src=".github/pogue-manager.svg" width="128" alt=""></p>

<h1 align="center">Pogue Manager</h1>

<p align="center"><i>Every station of an internet cafe, from one desk.</i></p>

Pogue Manager is the desk's side of [Pogue](https://github.com/geoffwoollams/pogue)'s arcade mode, for internet cafes, clubs and other places where visitors play for a set time. Each computer that visitors use, a station, runs Pogue in arcade mode. This app, on the computer at the desk, shows all of them and gives them time.

![Five stations: one playing, one running out of time, one whose time is up, one free and one locked](.github/screenshot.png)

- **All stations at a glance**: free, playing, running out of time, time up, locked or not reachable, with the game and the time left.
- **Give time** to one station or to several at once: 15, 30 or 60 minutes, or any other number.
- **Add time** when the same visitor goes on: their game and everything they saved stay.
- **New session** for the next visitor: it closes the games and destroys what the last visitor saved. It asks first, and it can't be undone.
- **Lock, unlock, send a message** to a station's screen, or end a session.
- **A sound and a mark** when a station's time is up.
- **A list of sessions**: station, start, minutes given and end. It is kept on the desk's computer only, and can be saved as CSV. It holds no names, prices or payments.
- **Updates for every station**: the app looks for new versions of Pogue and of what its games need, downloads each file once and hands it to all stations over your own network. The stations need no internet for these updates.
- **A code to open the app**, if you want one.

It is in English, Māori, Chinese, French, Russian, Spanish, Portuguese, German, Japanese, Korean, Italian, Polish, Ukrainian, Turkish and Pirate.

## Getting started

1. Download `pogue-manager-x86_64` (for computers with an Intel or AMD processor) from the [releases](https://github.com/geoffwoollams/pogue-manager/releases), make it executable and run it. It is one file, needs no installation and runs on any Linux distribution with glibc 2.31 or later.
2. At a station, turn on arcade mode in Pogue's settings and have it show a code.
3. In Pogue Manager choose **Add a station**, pick the station from the list and type the code. A station on another network isn't in the list: type its address instead.

The desk and the stations have to be on the same network, or able to reach each other. A station listens on TCP port 47640, and is found through mDNS (UDP port 5353): if a firewall runs on the station, open these two, and on the desk's computer the second.

## Updates

A station in arcade mode doesn't look for updates itself. Pogue Manager does, when it starts and once a day, on GitHub. When something is new, the **Updates** button turns blue: open it, choose **Download**, then **Update all**. To update only some stations, choose them and click **Update**.

- **Nobody who plays is interrupted.** A station with a visitor gets the files slowly in the background, and installs them after the session has ended. While it installs, it can't be given time.
- **Install later**: turn off **Install as soon as a station is free**, and the stations only receive the files. Turn it on again when it suits you, after closing time for example.
- **A cable pulled out or a computer turned off** while the files are sent: the rest is sent when both are back.
- **If a new version doesn't start**, the station goes back to the old one and the app tells you.
- **"Update Pogue there by hand first"** means that the Pogue on this station is too old to be updated from the desk. Update it once at the station itself, in Pogue's settings.

## Good to know

- **A station keeps its own time.** With the network cable pulled out or the desk's computer turned off, it goes on counting and locks when its time is up. Changing its clock makes no difference. After a restart it is locked, with the time that was left, less a few seconds.
- **No other computer on the network can give a station time, or update it.** Only the desks you added it to can: the code for that works once and for five minutes, and everything a desk and a station say to each other is encrypted. A station's name and address are announced openly on the network.
- **Forgotten the code to open the app?** Start it once with `--reset-code` in a terminal: `./pogue-manager-x86_64 --reset-code`. Anyone who can use the desk's account on that computer can do the same, so keep that account to yourself.
- **A disk can be copied to several stations.** A copy notices the other computer by its network card, makes itself a new key and has to be added like any other station. So does a station whose network card was replaced.
- **Your data** is in `~/.config/pogue-manager`. The file `owner.key` in it is what the stations know this desk by: keep it private. The files for the stations are in the folder `updates`, and are deleted when something newer is out.
- **Chinese, Japanese and Korean** need a font for them on the computer, such as Noto Sans CJK.

## Licence

Pogue Manager is free software under the [GNU General Public License](LICENSE), version 3 or later. Its protocol library, in `protocol`, is under the [GNU Lesser General Public License](protocol/LICENSE), version 3 or later. Both have an additional term under section 7(b) of the GPL: the notice "Based on pogue-manager by Geoff Woollams, https://github.com/geoffwoollams/pogue-manager" must be kept in every copy, modified version and work based on them. See [NOTICE](NOTICE).

The typeface is [Inter](https://rsms.me/inter/), under the [SIL Open Font License](app/fonts/OFL.txt). The licences of everything built into the program are in the `LICENCES.txt` that comes with it.
