<p align="center"><img src=".github/pogue-manager.svg" width="128" alt=""></p>

<h1 align="center">Pogue Manager</h1>

<p align="center"><i>Every station of an internet cafe, from one desk.</i></p>

Pogue Manager is the desk's side of [Pogue](https://github.com/geoffwoollams/pogue)'s arcade mode, for internet cafes, clubs and other places where visitors play for a set time. Each computer that visitors use, a station, runs Pogue in arcade mode. This app, on the computer at the desk, shows all of them and gives them time.

![Five stations: one playing, one running out of time, one whose time is up, one free and one locked](.github/screenshot.png)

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
- **Customers with saves of their own**: whoever comes back goes on where they left off, at any station. Everybody else starts clean.
- **What was played**: hours, visits and favourite games of each customer and each station.
- **A log of everything that happens**: who started which game, who invited whom, when each session began and ended. It is kept on the desk's computer only, and can be searched and saved as CSV.
- **Updates for every station**: the app looks for new versions of Pogue and of what its games need, downloads each file once and hands it to all stations over your own network. The stations need no internet for these updates.
- **What games run on, for every station**: runtimes for Windows games, a font, pictures and more are downloaded once, to the desk's computer, and every station gets what it lacks from there.
- **Games for every station**: send games from the desk, choose which ones visitors see, and remove them again.
- **Settings for every station**: change one station's settings, and set all others the same.
- **New stations that add themselves**: with one file and one command, a new computer joins the desk and gets its settings, updates and games from it.
- **Crash reports**: when a game crashes or doesn't start at a station, the report comes to the desk. It goes to Pogue's developer only if you send it.
- **A page for phones**: everything the desk does for its stations, from a phone on the same network, if you turn it on.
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

## Files that games run on

Many games need more than Pogue: Microsoft's runtimes, for example, or a font for Chinese, Japanese and Korean. So that not every station downloads the same files, the desk can hand them out. Open **Updates**, then **Files for the stations**. It shows what there is and how large it is, and downloads nothing before you choose **Download**.

- **Everything**, or only the kinds you tick, or **Only what my games need**, which goes by the games in the list at the desk and at the stations.
- **What is on this computer already** isn't downloaded again: if Pogue is used on it, its files are taken from there.
- **A game that needs something else** waits while its station asks the desk for it. The desk downloads it then, if it is a file that it knows.
- **Every file is checked**, at the desk and again at the station, so a damaged one is never used.
- **Many stations at once**: large files and games also go from station to station, so that fifty don't have to wait for one desk. Only stations of the same desk do this, over an encrypted connection, and each checks every piece that it gets. A station where somebody plays takes no part. It can be turned off in the same window.
- **Later**: with **Keep them up to date and give them to every station** the desk looks for new files once a day, and new stations get all of them by themselves.

## Console files

Games of some consoles need files of the console itself, such as its BIOS. Open **Updates**, **Files for the stations**, then **Console files…**, and add your own: choose a file, or take those that Pogue on this computer uses. They go to all stations, or only to those you tick. Each station checks them before it uses them, and the window shows what it recognised.

## Games and settings

If Pogue is on the desk's computer, open **Games**, choose **Add from Pogue on this computer…** and tick the games. The app makes a copy of each for the stations; your saves, names and play time stay out of it. Then tick the games in the list and send them, to all stations or to those you chose.

The copies need room on the desk's disk, and the window says how much before you begin. When a game has changed in Pogue, the app offers to make its copy again.

**Before you add Windows games** to that Pogue, turn on **Each app gets its own prefix** in its settings. Then everything a game's installer put on the computer goes to the stations with the game, and nothing of other games does. It costs a few hundred MB for each game, and it counts only for games that you add afterwards. The list says which games share a prefix: some of those may not start at a station.

Games from another computer come as `.pogue` bundles, one file with everything the game needs. In Pogue there, open the game's menu and choose **Export as a .pogue bundle…**, then choose **Add games…** at the desk. The desk only remembers where these files are, so leave them there.

- **Nobody who plays is interrupted.** A station with a visitor gets the files slowly, and installs the games after the session has ended.
- **A station that is off** gets its games when it is back and this app is open.
- **Not now but tonight**: choose **Send them at** and an hour. The app has to be open then.
- **What visitors see**: click a station and open **Games and settings…**. Visitors see the games that are ticked. Games that came from a desk can be removed there too.
- **Windows games are hidden at first**, because some of them keep what a visitor saved for the next one. Tick them at the station, or choose **Show the Windows games to visitors as soon as they are installed** when you send them.
- **Settings**: the same window has the station's name, its language and look, whether visitors are asked for a name and can play together, what games made for the Xbox network may do, and the texts on the locked screen. **Set all stations like this** gives the others the same, except for the name and the gamertag.
- **One station like another**: open its **Games and settings…**, choose **Set it up like…** and the other station. It gets the same settings, those of the games that are on the desk's computer, the files and the updates. One line on its tile says how far it is.
- **The owner's code**, which opens the owner's menu at a station, can be set there for one station or for all that are connected.

## Many new stations at once

Choose **Add a station**, then **Set up many at once…**.

1. Choose the games that new stations get. For the settings, set up one station the way you like it, open its settings here and choose **Use for new stations**.
2. Choose how long the setup file is good for and for how many stations, and save it.
3. Put Pogue and the file on each new computer, and run this once in the account that visitors use. The app shows the command with your desk's own letters and digits after `--desk`:

```bash
pogue --arcade-setup pogue-setup.json --desk XXXX-XXXX-XXXX-XXXX --name "PC 1"
```

It works in a script, too: it asks nothing, and ends with 0 when it is done, 2 when the file or the desk's letters and digits aren't right, 3 when the station belongs to another desk or already has a code, and 4 when it couldn't save. From the next login on, Pogue opens in arcade mode, locked. The station appears at the desk by itself when both are on the same network, and gets everything from there.

Whoever has the setup file can add a computer to your desk and gets its games, so keep it where visitors can't read it, and delete it from the new computers when they are done. **End it** in the same window makes the file useless. With **Ask me before each station is added**, nothing is added without your click.

## Customers

A visitor's saves are destroyed when their session ends. For people who come back you can keep them: as a customer, they find their saves, name, language, theme and controller settings at any station.

- **Keep a visitor**: while they play, or when their time is up, click the station and choose **Keep as a customer…**. A session doesn't close by itself while that window is open.
- **Give a customer time**: click a free station, type a few letters of their name beside **Customer** and choose them. Their saves are brought to the station first; then the time begins. A customer can play at one station at a time.
- **Customers** lists all of them, with their last visit, the time they played and their favourite game. Click one for their page: what they played in the last twelve weeks, their saves, their own log, a note and a picture.
- **Go back to an earlier save**: the last ten of each game are kept, or at least five when room is short. **Save a copy to a file…** makes a copy that can be taken in again, here or in another Pogue Manager.
- **When a station couldn't be reached** and the customer played elsewhere meanwhile, there can be two different saves of one game. Nothing is thrown away: the **Customers** button turns amber, and you choose which one counts.
- **What isn't saved is lost**: when the time is over, a game is closed as it is. What was played since it last saved is gone, for a customer too.
- **Windows games** bring their saves along if each has a prefix of its own: turn on **Each app gets its own prefix** before you add them, as described above.

**What is stored about a customer**: the name, note and picture you gave them, the settings they chose, their saves, when they were here and at which station, and what they played for how long. It is on the desk's computer only, in the folder `~/.config/pogue-manager/customers`. **Delete this customer…** on their page deletes all of it and takes their name out of the log. Tell your customers what you keep, and delete those who don't come any more.

**To back them up**, close the app and copy the whole folder `~/.config/pogue-manager`.

## Names and the log

A station asks each new visitor for a name, with one filled in already, so nobody has to type. When you start a session at one station you can type the name at the desk instead. **Rename the player…** changes it while the session goes on, and can keep the visitor from changing it again. The name belongs to the session and goes with it.

**Log** shows what happened at all stations, the newest first: games that were started, ended or crashed, invitations and who joined whom, sessions and time, wrong codes, and what was done from the desk. The last four lines are also under the stations; the log's window turns them off.

- **Find something**: choose a station, a player, a game or a kind, type words to search for, or give the days. **Log…** beside a station opens its own.
- **Nothing is missing after the desk was off.** The stations keep what happened, 5,000 things each, and hand it over when the desk is back.
- **Not in it**: what people type or write to each other, files and folders, saves, codes, prices and payments. The names are those that players chose.
- **Where it is**: in the folder `log` in this app's data on the desk's computer, and nowhere else. It holds the last 200,000 lines or so; then the oldest go. **Save as CSV…** saves the lines that are shown.
- **Empty the log…** deletes it, and the stations don't send the old lines again. The list of sessions, in the same window, has a button of its own for that.

Tell visitors that such a log is kept, with a sign for example, and don't keep it for longer than you need it.

## Crash reports

When a game crashes or doesn't start at a station, Pogue writes a report on it and hands it to Pogue Manager. Stations never send one to anybody else. As soon as there are any, a button above the stations says how many: open it and choose a report to read it.

- **Send to Pogue's developer** sends the report you chose over the internet, as you see it, with the log of the game's run. It helps to get the game fixed.
- **Delete** throws it away. Nothing is sent.

If the desk's computer is off, the reports wait at the station, the last 20 of them.

## From a phone

A page on the desk's computer lets phones, tablets and other computers on your network do what the app does: see the stations, give time, send messages, games and updates, change settings and read the log. It is off until you turn it on.

1. Open **Settings**, then **Phones…**. Type a password of at least 8 characters and choose **Turn it on**.
2. Choose **Show a code for a phone** and scan it with the phone's camera. The code is good for one phone and for five minutes.
3. The phone's browser warns that it doesn't know the page. Go on, and type the password.

- **To be rid of the warning**, open **Without the warning** in the same window and install the page's certificate on the phone, as it says there. It is good only for this computer's name and for addresses in local networks. On an iPhone, turn it on afterwards under **Settings**, **General**, **About**, **Certificate Trust Settings**.
- **The password alone opens nothing**: a phone has to be added at the desk first. After twelve hours without use a phone is asked for the password again, and after sixty days it has to be added again.
- **A lost phone**: choose **Sign out** beside it in the same window, or **Sign all of them out**. A new password signs all of them out as well.
- **The app has to run** on the desk's computer. If you closed it with its code, the page goes on working for the phones that were added.
- **Only at the desk**: setup files for new stations, console files, adding games to the list, and this window.
- **A firewall** on the desk's computer has to let TCP port 5555 through, or the one you chose. Don't open it to the internet.

While the page is on, each station's locked screen can show a code of its own that leads to the page, for whoever looks after the stations. It says only which station it is: without a phone that was added, it opens nothing.

## Keeping visitors in the games

Pogue covers the screen while a station is locked, and shows visitors only the games. The rest is up to the computer: a desktop has many keys that lead out of a game, such as the Windows key, Alt+Tab, Windows+L or Ctrl+Alt+F3. These settings close them.

### Best: a login with nothing but Pogue

Pogue can add a session called **Pogue Arcade** to the login screen. There is no desktop in it, so there is nothing to escape to: the Windows key, Alt+Tab, Alt+F4, Alt+F2, Windows+L and Ctrl+Alt with an F key do nothing, and links in games don't open a browser. It works whether your desktop uses Wayland or X11. On each station:

1. Make a user account for visitors, **not** an administrator, with a password that you keep to yourself.
2. Log in to it, set up Pogue and turn on arcade mode.
3. In Pogue choose **Settings**, **Advanced**, **Add it to the login screen…**
4. Log out, choose **Pogue Arcade** on the login screen, and log in to the visitors' account.
5. Turn on automatic login for this account in your system's settings (Users, or Login Screen). The station then goes straight to Pogue when it is turned on.

### On every station

Run these once from an administrator's account, then restart the computer. They need a distribution with systemd, which most have.

Ctrl+Alt with an F key finds no text login, and the power, restart and sleep buttons do nothing (holding the power button still turns the computer off):

```bash
sudo mkdir -p /etc/systemd/logind.conf.d
printf '[Login]\nNAutoVTs=0\nReserveVT=0\nHandlePowerKey=ignore\nHandleRebootKey=ignore\nHandleSuspendKey=ignore\nHandleHibernateKey=ignore\n' | sudo tee /etc/systemd/logind.conf.d/visitors.conf
```

Ctrl+Alt+Del doesn't restart the computer:

```bash
sudo systemctl mask ctrl-alt-del.target
```

The kernel's emergency keys (Alt+Print Screen with a letter), which can end programs or restart the computer, are off:

```bash
echo 'kernel.sysrq = 0' | sudo tee /etc/sysctl.d/90-visitors.conf
```

If the desktop doesn't start one day, there is no text login to repair it from: use SSH, or your distribution's recovery mode. To undo these settings, delete the two `visitors.conf` files and run `sudo systemctl unmask ctrl-alt-del.target`.

In the computer's firmware (BIOS), set a password and turn off starting from USB sticks. Otherwise a visitor can start another system.

### If visitors use a normal desktop

These turn off the keys, but the desktop is still there: beside a game in a window, a visitor can click on it with the mouse. Use the Pogue Arcade login if you can. Run the commands in a terminal **in the visitors' account**, so that your own account stays as it is, then log out and in again.

GNOME:

```bash
for s in org.gnome.desktop.wm.keybindings org.gnome.shell.keybindings org.gnome.mutter.keybindings org.gnome.mutter.wayland.keybindings; do
  for k in $(gsettings list-keys $s); do gsettings set $s $k "[]"; done
done
for k in screensaver logout terminal home www email search help control-center calculator media; do
  gsettings set org.gnome.settings-daemon.plugins.media-keys $k "[]"
done
for k in disable-lock-screen disable-user-switching disable-log-out disable-command-line; do
  gsettings set org.gnome.desktop.lockdown $k true
done
gsettings set org.gnome.mutter overlay-key ""
```

Ubuntu's dock has keys of its own (Windows+1 to 9):

```bash
gsettings set org.gnome.shell.extensions.dash-to-dock hot-keys false
```

KDE Plasma 6 on Wayland:

```bash
mkdir -p ~/.config/systemd/user/plasma-kwin_wayland.service.d
printf '[Service]\nExecStart=\nExecStart=/usr/bin/kwin_wayland_wrapper --xwayland --no-global-shortcuts\n' > ~/.config/systemd/user/plasma-kwin_wayland.service.d/visitors.conf
kwriteconfig6 --file kxkbrc --group Layout --key ResetOldOptions true
kwriteconfig6 --file kxkbrc --group Layout --key Options srvrkeys:none
for a in run_command shell_access action/lock_screen action/start_new_session action/switch_user logout; do
  kwriteconfig6 --file kdeglobals --group "KDE Action Restrictions" --key $a --type bool false
done
```

## Good to know

- **A station keeps its own time.** With the network cable pulled out or the desk's computer turned off, it goes on counting and locks when its time is up. Changing its clock makes no difference. After a restart it is locked, with the time that was left, less a few seconds. A session without a limit is locked after a restart too, and goes on when you unlock it.
- **When the time is over**, the games stop and the station is locked, and nothing is lost yet: more time goes on where it was. The tile counts down until the session is closed. How long that takes is in the app's settings for all stations, and in a station's own settings for that one; 0 means never. A station that you locked with time left isn't closed.
- **Get games ready** brings up to date what games run in, so that no visitor waits for it. Stations do it by themselves after an update. If a session can't be made ready, the tile says why, and you can try again or start anyway.
- **No other computer on the network can give a station time, or update it.** Only the desks you added it to can: the code for that works once and for five minutes, and everything a desk and a station say to each other is encrypted. A station's name and address are announced openly on the network.
- **Forgotten the code to open the app?** Start it once with `--reset-code` in a terminal: `./pogue-manager-x86_64 --reset-code`. Anyone who can use the desk's account on that computer can do the same, so keep that account to yourself.
- **A disk can be copied to several stations.** A copy notices the other computer by its network card, makes itself a new key and has to be added like any other station. So does a station whose network card was replaced.
- **Your data** is in `~/.config/pogue-manager`. The file `owner.key` in it is what the stations know this desk by: keep it private, and the folder `web` with it, if you use the page for phones. The updates for the stations are in the folder `updates`, and are deleted when something newer is out. The files that games run on are in the folder `files`. Games stay where you keep them.
- **Chinese, Japanese and Korean** need a font for them on the computer, such as Noto Sans CJK.

## Licence

Pogue Manager is free software under the [GNU General Public License](LICENSE), version 3 or later. Its protocol library, in `protocol`, is under the [GNU Lesser General Public License](protocol/LICENSE), version 3 or later. Both have an additional term under section 7(b) of the GPL: the notice "Based on pogue-manager by Geoff Woollams, https://github.com/geoffwoollams/pogue-manager" must be kept in every copy, modified version and work based on them. See [NOTICE](NOTICE).

The typeface is [Inter](https://rsms.me/inter/), under the [SIL Open Font License](app/fonts/OFL.txt). The licences of everything built into the program are in the `LICENCES.txt` that comes with it.
