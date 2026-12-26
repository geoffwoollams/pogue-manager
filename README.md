<p align="center"><img src=".github/pogue-manager.svg" width="128" alt=""></p>

<h1 align="center">Pogue Manager</h1>

<p align="center"><i>Every station of an internet cafe, from one desk.</i></p>

Pogue Manager is the desk's side of [Pogue](https://github.com/geoffwoollams/pogue)'s arcade mode, for internet cafes, clubs and other places where visitors play for a set time. Each computer that visitors use, a station, runs Pogue in arcade mode. This app, on the computer at the desk, shows all of them and gives them time.

![Five stations: a customer playing, one with little time left, one whose time is up, one free and one without a time limit. Below them is the log, and on the right is what the desk can do with the chosen station](.github/screenshot.png)

- **All stations at a glance**: free, playing, running out of time, time up, locked or not reachable, with the game and the time left.
- **Give time** to one station or to several at once: 15, 30 or 60 minutes, or any other number.
- **Unlimited**: unlock a station without a timer. It goes on until you lock it, end the session or set a time.
- **In your order**: sort the stations by name, time left, state, player or game, on the phone page too.
- **Add time** when the same visitor goes on: their game and everything they saved stay.
- **New session** for the next visitor: it closes the games and destroys what the last visitor saved. It asks first, and it can't be undone.
- **Lock, unlock, send a message** to a station's screen, or end a session.
- **A sound and a mark** when a station's time is up.
- **Sessions close by themselves** three minutes after their time is over, or after as long as you like: the games are closed, and everything the visitor saved is destroyed. Two minutes before, the desk tells you.
- **The paid time begins when everything is ready**, and not a second before.
- **Names for players**: a station asks each visitor for a name, or you type it when you start the session. Others see it when they play together.
- **Crash reports**: when a game crashes or doesn't start at a station, the report comes to the desk. It goes to Pogue's developer only if you send it.
- **A code to open the app**, if you want one.

It is in 21 languages, the same as Pogue: English, Māori, Simplified and Traditional Chinese, Hindi, Arabic (laid out from right to left, the page for phones too), French, Russian, Spanish, Brazilian Portuguese, German, Indonesian, Japanese, Korean, Vietnamese, Thai, Italian, Polish, Ukrainian, Turkish and Pirate. It starts in your system's language, or in English when it doesn't have it; you can choose another in **Settings**.

## Getting started

1. Download `pogue-manager-x86_64` (for computers with an Intel or AMD processor) from the [releases](https://github.com/geoffwoollams/pogue-manager/releases), make it executable and run it. It is one file, needs no installation and runs on any Linux distribution with glibc 2.31 or later.
2. At a station with Pogue 0.9.0 or later, turn on arcade mode in Pogue's settings and have it show a code.
3. In Pogue Manager choose **Add a station**, pick the station from the list and type the code. A station on another network isn't in the list: type its address instead.

The desk and the stations have to be on the same network, or able to reach each other. A station listens on TCP port 47640, and is found through mDNS (UDP port 5353): if a firewall runs on the station, open these two, and on the desk's computer the second.

## More about it

The [wiki](https://github.com/geoffwoollams/pogue-manager/wiki) has the details.

- **[Updates and files](https://github.com/geoffwoollams/pogue-manager/wiki/Updates-and-files)**: the app looks for new versions once a day, of itself and for the stations; **Settings** has other choices. It updates itself only after you say yes. What the stations need you download once, and all of them get it from the desk. Nobody who plays is interrupted.
- **[Games and settings](https://github.com/geoffwoollams/pogue-manager/wiki/Games-and-settings)**: take games from the Pogue on the desk's computer, or add `.pogue` bundles, and send them to the stations. Turn on **Each app gets its own prefix** in that Pogue before you add Windows games to it.
- **[Many stations at once](https://github.com/geoffwoollams/pogue-manager/wiki/Many-stations-at-once)**: save a setup file at the desk, and new computers add themselves with one command.
- **[Customers](https://github.com/geoffwoollams/pogue-manager/wiki/Customers)**: choose **Keep as a customer…** while a visitor plays, and they find their saves at any station the next time.
- **[Names and the log](https://github.com/geoffwoollams/pogue-manager/wiki/Names-and-the-log)**: the log says who played what and when, and stays on the desk's computer. Tell your visitors that it is kept.
- **[Phones](https://github.com/geoffwoollams/pogue-manager/wiki/Phones)**: turn on the page for phones in **Settings**, and look after the stations from anywhere on your network.
- **[Keeping visitors in the games](https://github.com/geoffwoollams/pogue-manager/wiki/Keeping-visitors-in-the-games)**: a desktop has many keys that lead out of a game. Pogue's own login session closes them, so set it up on every station.
- **[Good to know](https://github.com/geoffwoollams/pogue-manager/wiki/Good-to-know)**: what happens when the time is over, a cable is pulled out or the desk is off, and where your data is.

## Licence

Pogue Manager is free software under the [GNU General Public License](LICENSE), version 3 or later. Its protocol library, in `protocol`, is under the [GNU Lesser General Public License](protocol/LICENSE), version 3 or later. Both have an additional term under section 7(b) of the GPL: the notice "Based on pogue-manager by Geoff Woollams, https://github.com/geoffwoollams/pogue-manager" must be kept in every copy, modified version and work based on them. See [NOTICE](NOTICE).

The typeface is [Inter](https://rsms.me/inter/), under the [SIL Open Font License](app/fonts/OFL.txt), with parts of the [Noto](https://github.com/notofonts) fonts for Chinese, Japanese, Korean, Hindi, Thai and Arabic, under the [same licence](app/fonts/noto/OFL.txt). `vendor/epaint` is a changed copy of [epaint](https://github.com/emilk/egui) 0.31.1, © Emil Ernerfeldt, under the [MIT License](vendor/epaint/LICENSE-MIT) or the [Apache License 2.0](vendor/epaint/LICENSE-APACHE). The licences of everything built into the program are in the `LICENCES.txt` that comes with it.
