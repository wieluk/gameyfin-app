# Library, downloads and installing

## Library

The **Library** page shows every game on your server.

- **Search** by title or genre.
- **Filters** opens a row with more ways to narrow the list, and its number says how many are
  on: genre, series, developer, publisher, theme, feature, perspective, keyword,
  platform and rating. Series needs Gameyfin 2.8 or newer. Tags on a game's page are
  clickable and filter by that value.
- **Sort** by title, date added, last updated, release date, rating, last played, playtime or
  size.
- **Library**, **Installed only** and **cover size** (small, medium or large) sit in the same
  bar. In a small window they move behind **Filters**.

Click a game for its details: description, playtime, release, developer, photos and
trailers. A note your server's admin added to the game, often how to install it, shows above
the description.

### Favorites, collections and recent games

**Continue playing** starts one of the last four games played on this PC that are ready
to launch. Select its heading to fold it away. To see the full history, sort the library by
**Last played**.

Select the heart on a cover to mark a favorite. Open the game and choose **Collections**
to add it to a list or create one. Use **Favorites** or the collection menu to filter
the library. Deleting a local collection keeps its games.

Local lists belong to the current account on this PC. With a compatible server session,
favorites sync and you can create private collections on the server. With an API key,
server lists are read-only and favorites stay on this PC.

## Downloads

Press **Download** on a game. With more than one games folder, you choose where it goes and
see the free space on each.

The queue remembers waiting games and their destinations after you quit. Drag a waiting
game by its handle or use **Move** to send it up, down, to the front or to the end. Use
**Remove** to take it out of the queue. The estimate for active and waiting downloads
uses the current speed and assumes waiting games still need their whole download.

Open **Transfer settings** to choose a provider when several are available, set a speed
limit per download or allow one to four simultaneous downloads. **Pause all** holds the
whole queue. **Resume all** also resumes individually paused downloads. When some games
are still downloading, look under **⋯** for **Resume all**.

Search by title or choose a status to narrow the list. When searching, use **Move to
front** for a waiting game. Select a game's title or arrow for folder and cleanup actions.

In **⋯**, **Remove stopped** lists the visible paused and failed downloads before deleting
what arrived of them. While the queue is paused it also takes the visible waiting games.
Finished downloads stay.

- Zip and tar downloads are unpacked while they arrive, so a game needs only its own size in
  free space. 7z, rar, disc images and other archives are unpacked as soon as the download
  finishes. With **Delete the archive after extracting** off, every archive is saved first and
  kept, which needs space for both.
- **Pause** keeps what has arrived and **Resume** carries on from there, also after quitting
  the app. A failed download resumes the same way with **Retry**. This needs
  Gameyfin 2.6.1 or newer and a game stored as a single file. Anything else starts over.
- A setup program is saved as it is and waits for **Install**.
- The speed limit is off by default.
- **Cancel** stops a download and deletes what has arrived; **Delete** removes a
  finished one.
- Progress shows on the taskbar or dock icon, and a notification tells you when a game is
  ready.

**Settings, Library, Automation**:

- **Extract automatically** (on by default): unpack archives as soon as they download.
  - **Delete the archive after extracting** (on by default).
  - **Archive password**: tried on encrypted archives.
- **Install automatically when a download finishes**: Inno Setup and NSIS installers run
  silently. A game with patches or DLC installs the game, then the patches, then the DLC.
  It waits for you when no setup is clearly the game, or the game's setup has no silent mode.
  Setups without a silent mode are left for you in **Installed**.
- **Mute installers** (Linux, off by default): Windows installers run without sound, so a
  repack's music stays quiet. Only the installer is muted; the game keeps its sound. Also
  applies to installs started by hand.
- **Delete the download after installing**: the starting choice in the install dialog, off
  while a setup program is left out.
- **Inno Setup options** (default `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART`) and
  **NSIS options** (default `/S`), used by automatic installs and by **Install silently**.
  Empty restores the default.
- **Never offer these executables**.

## Installing

Gameyfin looks at what was downloaded and handles it:

| Download | What happens |
| --- | --- |
| **Archive** (zip, 7z, rar, tar) or **disc image** (iso, udf) | Unpacked into `Gameyfin/Installations`. Encrypted archives use the password from **Settings, Library, Automation**. On Linux outside the Flatpak, rar needs `unar` and disc images need 7-Zip. Windows mounts a disc image to copy its files. |
| **Mac app, disk image or package** (app, dmg, pkg) | On a Mac, the app is taken out and put into `Gameyfin/Installations`. A package's own installer is not run, so it never asks for your password. |
| **Setup program** | Run for you, on Linux inside the game's prefix. Common installer types are told where to install, so the game ends up where Gameyfin can find it. The row shows how much it has written. |
| **Game files** | Moved into place as they are. |

On a Mac only Mac games can be installed. When a download holds a Windows version, Gameyfin says
so. If a disk image asks you to accept a licence, open it yourself, drag the game out and pick it
with **Installed it yourself**.

When you install by hand, the dialog shows each way to install as its own card with its own
button, such as running the setup programs or moving the files into place. They are
alternatives, so pick one. **Recommended** marks the one to choose when unsure.

**Setup options** are flags passed to the setup program and remembered for the game.
A silent flag such as `/VERYSILENT` lets it install without asking questions.

### Games with patches and DLC

A download can hold several setup programs. Gameyfin sorts them by name into **Game**,
**Patch** and **DLC**, and runs the ones you tick one after another in that order.

- Update programs count too, such as `PATCH.exe` or `Game.Update.v1.2.exe`, in any subfolder
  of the download.
- Patches run oldest first, by the version in their file or folder name. One the game
  installer already includes is marked and unticked.
- A disc menu such as `autorun.exe` shows as **Other** and is not ticked.
- **Other programs in the download** lists every other `.exe` and `.msi`, folded away and
  unticked. A ticked one joins the list above, where it can be moved into place.
- Drag a row by its handle, or use its arrows, to change the order they run in.
- **Install silently** passes the silent flags, so no wizard asks where to install.
- A failed patch or DLC does not stop the rest. A failed game setup does.
- A patch or DLC that finishes without changing anything in the game's folder is reported as
  not applied, with whatever it printed.
- A 32-bit setup program that closes before its window opens, for want of a 32-bit graphics
  driver, is run again with WOW64. The game's own options, such as WOW64, apply to its setup
  programs too.

Setups you skipped stay in the game's options in **Installed**, under **Setup programs**,
marked installed or not.

### Choosing the executable

Gameyfin picks the file to launch and asks when it is not sure. It looks through the game's
folder and up to eight levels of subfolders, preferring files near the top and named after the
game. You can change it any time
under **Launch executable**, on the game's page in **Library** or in its options in
**Installed**. **Browse** picks any file in the game's folder.

Crash handlers, redistributables and uninstallers are never offered. Edit that list in
**Settings, Library, Automation, Never offer these executables**.

## Installed games

Search **Installed** by title or filter for games that are running, need setup or are
local only. Sort by title, last played, playtime or size. Choosing **Size** measures game
files on disk. **Set up** takes you to the launch file or setup program a game needs.

Select a game's title or arrow to see its installation folder, move the game or manage
leftover downloads. **Advanced launch settings** holds launch arguments and compatibility
options. Open **Shortcuts** to add the game to other launchers. See [Playing games](playing.md).

**Uninstall** looks for the game's own uninstaller and runs it, or lets you choose one.
If it fails or leaves the game program in place, Gameyfin stops. Choose **Delete files only**
to remove the remaining game folder yourself. Without an uninstaller, only the game's files
are removed. Uninstalling does not delete your stored saves.

On Linux, a Windows game's [prefix](playing.md#prefixes) is kept unless you tick **Also delete
the compatibility prefix**. Saves the game kept inside it go too, unless they were backed up.

If a game disappears from the server, its installation stays in **Installed**. Expand its
options and choose **Link to a server game** to assign its files to a replacement listing.
Until then, Gameyfin still backs up its saves after you play. With saves stored on the
Gameyfin server, those backups stay on this PC, since the server refuses them.
Linking renames only the installation folder. Save backups, prefixes and play history stay
with the original game ID.

## Storage

**Settings, Storage** shows how full each drive is and what Gameyfin keeps on it: games,
downloads, prefixes and local save backups. **Measure again** updates the sizes.

- **Can be deleted** lists what no installed game needs: downloads of games that are already
  installed, and [prefixes](playing.md#prefixes) of games that are not. Delete them one by one
  or with **Delete all**. A prefix can hold save files, which go with it.
- **Games by size** adds up everything a game keeps, largest first. Select a game to see each
  folder, and to move it, uninstall it or delete its download.

When a drive is too full for a download, **Free up space** opens this page.

Choose **Move** here or in the game's options under **Installed**. Select a second games
folder with room for a full copy. Gameyfin copies the installation, compatibility prefix
and local save backups, records the new location and then removes the originals. Downloads
and saves outside those folders stay where they are. Third-party launchers and installers
may need their paths updated. Only installations in managed games folders can move.

## Games folders

**Settings, Storage, Games folders** lists every folder Gameyfin uses, with free space.
Add one on another drive, pick the default, or stop using one. A missing folder, such as an
unplugged drive, is flagged and its games return once it is back.

**Rescan folders** finds games already in a games folder, for example after reinstalling
Gameyfin.

Each server and account has separate games folders, downloads and save settings. The
first account keeps the existing library. When switching accounts, choose a separate
games folder and wait for active games and transfers to finish before signing out.

If your server's address changes, sign in at the new one and choose **Keep the library from**
the old address. Both addresses then open the same library, which also suits a server you
reach under one address at home and another outside.

Folders Gameyfin does not manage, such as a game copied in by hand, are listed
at the bottom of **Installed** and **Downloads** under **Not linked to a game**.
When there are any, a button at the top says how many and jumps to the list.
**Assign to a game** renames the folder after a game and adopts it. **Delete** removes it.
