<p align="center"><img src=".github/pogue-manager.svg" width="128" alt=""></p>

<h1 align="center">Pogue Manager</h1>

<p align="center"><i>Every station of an internet cafe, from one desk.</i></p>

Pogue Manager is the desk's side of [Pogue](https://github.com/geoffwoollams/pogue)'s arcade mode, for internet cafes, clubs and other places where visitors play for a set time. Each computer that visitors use, a station, runs Pogue in arcade mode. This app, on the computer at the desk, shows all of them and gives them time.

![Five stations: a customer playing, one with little time left, one whose time is up, one free and one without a time limit. Below them is the log, and on the right is what the desk can do with the chosen station](.github/screenshot.png)

- **All stations at a glance**: free, playing, running out of time, time up, locked or not reachable, with the game and the time left.
- **Give time** to one station or to several at once: 15, 30 or 60 minutes, or any other number.
- **Unlimited**: unlock a station without a timer. It goes on until you lock it, end the session or set a time.
- **Customers log in by themselves**, if you allow it: give them credit at the desk, and they play at any station with their email address or username and a PIN. When they log off, the time they haven't used stays theirs.
- **Passes** for an hour, a day, a week or 30 days: they begin at the first login and then run by the calendar, and the customer can log in as often as they like.
- **Guest codes** for people without an account. A code can be for one place at a time, or for many people, each of whom gets the whole amount.
- **In your order**: sort the stations by name, time left, state, player or game, on the phone page too.
- **Add time** when the same visitor goes on: their game and everything they saved stay.
- **New session** for the next visitor: it closes the games and destroys what the last visitor saved. It asks first, and it can't be undone.
- **Lock, unlock, send a message** to a station's screen, or end a session.
- **Force close a game** that hangs, from the desk. What wasn't saved in the game is lost; the session and its time go on.
- **Each station's games and settings** can be changed from the desk, for one station or for all of them.
- **A sound and a mark** when a station's time is up.
- **Sessions close by themselves** three minutes after their time is over, or after as long as you like: the games are closed, and everything the visitor saved is destroyed. Two minutes before, the desk tells you.
- **The paid time begins when everything is ready**, and not a second before.
- **Names for players**: a station asks each visitor for a name, or you type it when you start the session. Others see it when they play together.
- **Notes about each customer**: a page for anything worth remembering, seen only at the desk.
- **Backups** of your customers, their saves and credit, the stations and all settings, by hand or every day.
- **Crash reports**: when a game crashes or doesn't start at a station, the report comes to the desk. It goes to Pogue's developer only if you send it.
- **A code to open the app**, if you want one.

It is in 21 languages, the same as Pogue: English, Māori, Simplified and Traditional Chinese, Hindi, Arabic (laid out from right to left, the page for phones too), French, Russian, Spanish, Brazilian Portuguese, German, Indonesian, Japanese, Korean, Vietnamese, Thai, Italian, Polish, Ukrainian, Turkish and Pirate. It starts in your system's language, or in English when it doesn't have it; you can choose another in **Settings**.

## Getting started

1. Download `pogue-manager-x86_64` (for computers with an Intel or AMD processor) from the [releases](https://github.com/geoffwoollams/pogue-manager/releases), make it executable and run it. It is one file, needs no installation and runs on any Linux distribution with glibc 2.31 or later.
2. At a station with Pogue 0.9.0 or later, turn on arcade mode in Pogue's settings and have it show a code.
3. In Pogue Manager choose **Add a station**, pick the station from the list and type the code. A station on another network isn't in the list: type its address instead.
4. Prepare your games in the Pogue on the desk's computer. If there is none yet, choose **Games**, **Add from Pogue on this computer…** and **Install Pogue**. It is an ordinary Pogue, not a station, and nothing in it is locked: add your games there, set them up and try them, then add them in Pogue Manager and send them to the stations. Leave its arcade mode off.

The desk and the stations have to be on the same network, or able to reach each other. A station listens on TCP port 47640, and is found through mDNS (UDP port 5353): if a firewall runs on the station, open these two, and on the desk's computer the second.

## Accounts and credit

Choose **Credit**, then **Logging in**, and tick **Customers can log in at the stations by themselves**. The stations' lock screen then offers **Log in** and **I have a code**.

- **An account**: open the customer's page under **Customers**, choose **Credit**, and type an email address or username and a PIN of 4 to 12 digits. Customers can also create accounts themselves at a station, if you allow it.
- **Credit and passes** are added on the same page. A pass is used before credit. Credit can expire after a number of months, if you want that.
- **Guest codes** are made under **Credit**, **Guest codes**. A code can be good for a number of days. One for many people can also have a limit to how often it is used, and can be kept to people with an account, once each.
- **Breaks**: a customer who takes a break locks the station while the games go on, and comes back with the PIN or code. A break uses a tenth of the time, and ends with a log-off after an hour. Whoever plays on a code for many people can't take one.
- **Logging off when idle**: a customer who logged in is logged off when nobody has touched anything for 15 minutes. The screen says so a minute before.

Both times can be changed, or set to **Never**. The desk's computer has to be on for customers to log in.

### Payments and websites

A till or a website that takes payments can add credit and passes to your customers' accounts. This is off until you turn it on under **Credit**, **Payments and websites**. Each system gets its own key and can do only what you allow it; none of them can take credit away or see a PIN. The connection is encrypted and uses TCP port 5556, which you can change. If a firewall runs on the desk's computer, open that port. How a system talks to it is in the [wiki](https://github.com/geoffwoollams/pogue-manager/wiki/API-for-payments-and-websites).

## Backups

Choose **Settings**, then **Backups**. A backup has the customers with their saves, credit and notes, the log, the stations and all settings. Games, shaders and downloads aren't in it.

- **By hand**: **Save a backup to a file…** makes one file with everything in it.
- **Every day**: tick **Back up automatically every day** and choose a folder, best on another drive. It is made at 5:00, or at the time you set, while Pogue Manager is open; one that was missed is made soon after the next start. One is also made before Pogue Manager updates itself. A second folder can get the same backups. In these folders, saves that haven't changed are stored only once, in the folder `kept`: when you copy a backup from there, copy `kept` with it.
- **Old backups** are deleted automatically, unless you turn that off. The last one of each of 7 days stays, and one for each of 4 weeks before; both numbers can be changed.
- **Restore…** brings back everything, one customer or a station's settings. Of a customer you choose what: their details, their credit, and the saves of each game. A customer who was deleted comes back too.
- **With a password**, nobody can read a backup without it. If you forget it, the backup can't be opened by anybody. Without one, keep your backups where only you get at them: they have your customers' names, and the key to your stations.

When you restore everything on a new computer, don't use Pogue Manager on the old one again.

## More about it

The [wiki](https://github.com/geoffwoollams/pogue-manager/wiki) has the details.

- **[Updates and files](https://github.com/geoffwoollams/pogue-manager/wiki/Updates-and-files)**: the app looks for new versions once a day, of itself and for the stations; **Settings** has other choices. It updates itself only after you say yes. What the stations need you download once, and all of them get it from the desk. Nobody who plays is interrupted.
- **[Shared shaders](https://github.com/geoffwoollams/pogue-manager/wiki/Shared-shaders)**: what one station's graphics card has prepared for a game goes to all stations with the same card and driver, so the game stutters less for the next visitor. PlayStation 3 games are made ready while nobody plays, so visitors seldom wait for that.
- **[Games and settings](https://github.com/geoffwoollams/pogue-manager/wiki/Games-and-settings)**: take games from the Pogue on the desk's computer, or add `.pogue` bundles, and send them to the stations. In a Pogue that was there before Pogue Manager, choose **Give each its own prefix** before you add Windows games to it.
- **Taking from a station**: under **Games**, **Take from a station…** copies a station's games and everything they run on to the desk, from where the other stations get it. No internet is needed: one station that has everything can fill a new desk, and the desk all the others. The station needs Pogue 0.9.2 or later.
- **[Many stations at once](https://github.com/geoffwoollams/pogue-manager/wiki/Many-stations-at-once)**: save a setup file at the desk, and new computers add themselves with one command.
- **[Customers](https://github.com/geoffwoollams/pogue-manager/wiki/Customers)**: choose **Keep as a customer…** while a visitor plays, and they find their saves at any station the next time.
- **[Names and the log](https://github.com/geoffwoollams/pogue-manager/wiki/Names-and-the-log)**: the log says who played what and when, and stays on the desk's computer. Tell your visitors that it is kept.
- **[Phones](https://github.com/geoffwoollams/pogue-manager/wiki/Phones)**: turn on the page for phones in **Settings**, and look after the stations from anywhere on your network.
- **[Keeping visitors in the games](https://github.com/geoffwoollams/pogue-manager/wiki/Keeping-visitors-in-the-games)**: a desktop has many keys that lead out of a game. Pogue's own login session closes them, so set it up on every station.
- **[Good to know](https://github.com/geoffwoollams/pogue-manager/wiki/Good-to-know)**: what happens when the time is over, a cable is pulled out or the desk is off, and where your data is.

## Licence

Pogue Manager is free software under the [GNU General Public License](LICENSE), version 3 or later. Its protocol library, in `protocol`, is under the [GNU Lesser General Public License](protocol/LICENSE), version 3 or later. Both have an additional term under section 7(b) of the GPL: the notice "Based on pogue-manager by Geoff Woollams, https://github.com/geoffwoollams/pogue-manager" must be kept in every copy, modified version and work based on them. See [NOTICE](NOTICE).

The typeface is [Onest](https://github.com/simpals/onest), © The Onest Project Authors, under the [SIL Open Font License](app/fonts/OFL.txt), with parts of the [Noto](https://github.com/notofonts) fonts for Chinese, Japanese, Korean, Hindi, Thai and Arabic, under the [same licence](app/fonts/noto/OFL.txt). `vendor/epaint` is a changed copy of [epaint](https://github.com/emilk/egui) 0.31.1, © Emil Ernerfeldt, under the [MIT License](vendor/epaint/LICENSE-MIT) or the [Apache License 2.0](vendor/epaint/LICENSE-APACHE). The licences of everything built into the program are in the `LICENCES.txt` that comes with it.
