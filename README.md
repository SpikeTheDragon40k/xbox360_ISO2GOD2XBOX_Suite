# xbox360-god-tools


[![Ko-fi](https://img.shields.io/badge/Ko--fi-Support%20me-FF5E5B?logo=kofi&logoColor=white)](https://ko-fi.com/spikethedragon)
[![Buy Me a Coffee](https://img.shields.io/badge/Buy%20Me%20a%20Coffee-Support%20me-FFDD00?logo=buymeacoffee&logoColor=black)](https://buymeacoffee.com/spike_the_dragon)



Bash scripts for Linux that batch-convert Xbox 360 `.iso` images to
**Games on Demand (GOD)** format and upload them to a modded Xbox 360 over FTP.

| File | What it does |
|---|---|
| `iso2god-all.sh` | Converts every `.iso` in a folder with [iso2god-rs](https://github.com/iliazeus/iso2god-rs), deleting each ISO only after a successful conversion. |
| `god2xbox.sh` | Uploads every converted game to the console with `lftp`, with a live progress bar, speed and ETA. |
| `xbox360-tui.sh` | Optional menu that runs the two scripts and edits your settings. |
| `.env.example` | Template for your settings. |
| `gui/` | **Xbox 360 Suite**, a desktop app that does all of the above in one window. Ships as an AppImage. |


## Desktop app: Xbox 360 Suite (AppImage)

One window for the whole job, with nothing else to install: the conversion
is built in (it uses iso2god-rs as a library) and so is the FTP client.

- **Library:** every game in one list, merged by Title ID, with its icon and
  name, and whether it exists as an ISO, as a converted game and on the Xbox.
  **Send everything new to the Xbox** converts and uploads all that's missing.
- **Queue:** conversions and uploads run in the background, one converting
  while another uploads, with progress, speed and ETA. Pause, resume, cancel,
  retry and reorder jobs. Drag `.iso` files or GOD folders onto the window to
  queue them.
- **Resumable uploads:** files already on the console are skipped, partial
  files continue where they stopped, and a dropped connection reconnects
  automatically.
- **Discover:** finds the console's FTP server on your network, so you don't
  have to type its IP address.
- **Xbox files:** browse the console's drives, and rename, delete, download or
  create folders.
- **Icons:** when turned on, downloaded from XboxUnity for the library, and
  optionally embedded in converted games so the dashboard shows them.
- **Aurora art:** reads Aurora's game list from the console and shows each
  game's cover, background, icon and banner. Pick a cover from XboxUnity (or
  the Internet Archive's copy of it when XboxUnity is down), use your own
  picture, or press **Fetch missing art for every game** to fill in every
  missing cover and icon in one go. Pictures are resized to Aurora's sizes and
  written as Aurora `.asset` files straight to the console, so there's no
  Windows tool in the loop. Aurora must be running, with its FTP server on.

- **Title updates:** pick a game to see its updates on XboxUnity, matched to
  your exact release of it (its Media ID, read from the ISO, the converted
  game or the console). **Install** downloads the update and puts it where
  the console looks for it: `TU_…` files in `Hdd1/Cache`, `tu…` files in the
  game's `000B0000` folder. The page shows which update is installed, and
  **Remove** takes it off again.

- **DLC & add-ons:** add DLC, Arcade games, themes, gamer pictures, avatar
  items or demos (files, a folder of them, or drop them on the window). The
  page reads each package and shows what it is, which game it belongs to and
  where it will go (`Content/0000000000000000/<Title ID>/<type>/`), and
  **Check the Xbox** shows which are already there. Nothing is installed
  until you press **Install selected**. Saves, profiles and converted games
  are refused with a note saying why.

- **Saves:** **Scan the Xbox** lists each profile (by gamertag) and the games
  it has saves for. Tick games and press **Back up**: their saves are copied
  to `~/xbox360/saves/<gamertag>/<Title ID> <game>/<date and time>/` (the
  folder can be changed in Settings), so every backup is kept. **Restore**
  puts a backup back on the same profile, after asking, and can back up
  what's on the console first. Saves are tied to their profile, so they are
  only restored to the profile they came from.

- **Storage:** **Scan** shows each console drive (internal disk, USB sticks)
  with what's on it: how much games, title updates and DLC take, and the
  biggest of them. Used and free space need XBDM running on the console
  (Aurora's FTP can't report free space); without it, sizes are still shown.
  **Clean up** finds leftovers: unfinished uploads, title updates whose game
  isn't on the console, and empty folders. Nothing is deleted until you tick
  items and confirm.

- **Drive choice:** when the console has more than one drive, the Library and
  DLC pages show a **to Hdd1 / to Usb0** picker for where uploads and
  installs go; the Library shows which drive each game is on. Before
  uploading, the app checks the drive has room (when XBDM can report it).

Keyboard: `Ctrl+1`–`Ctrl+9` and `Ctrl+0` switch pages, `Ctrl+F` filters the library, `F5`
refreshes the current page.

On first start a short **setup guide** walks you through it: where your ISOs,
converted games and save backups go, finding your Xbox (search the network or
type its IP, then test the connection), and which things the app may do on
its own. Those options start off: uploading after converting, downloading
game icons, putting icons in converted games, deleting converted copies after
uploading and deleting ISOs after converting. Run the guide again from
**Settings → Setup guide…**.

Settings live in `~/.config/xbox360-suite/config.toml` (mode 600). On first
run the app picks up a `.env` from the current folder, and Settings has
**Import .env** for the one the scripts use.

### Run it

Download `Xbox360Suite-<version>-x86_64.AppImage` from the
[Releases](https://github.com/SpikeTheDragon40k/xbox360_ISO2GOD2XBOX_Suite/releases)
page (or the latest *AppImage* workflow run), then:

```bash
chmod +x Xbox360Suite-*-x86_64.AppImage
./Xbox360Suite-*-x86_64.AppImage
```

Releases are built for updating in place: point
[AppImageUpdate](https://github.com/AppImageCommunity/AppImageUpdate) at the
file and it downloads only what changed. Each release also has the scripts as
a tarball and a `SHA256SUMS` file to check your downloads against.

### Build it

```bash
cd gui
cargo run --release                 # run from source
packaging/build-appimage.sh         # build dist/Xbox360Suite-<version>-x86_64.AppImage
```

Building needs Rust 1.99 or newer. The CI builds on Ubuntu 22.04, so the AppImage runs on that release and anything newer.

### Make a release

1. Set the new version in `gui/Cargo.toml`, run `cargo build` in `gui/` so
   `Cargo.lock` follows, and merge that to `main`.
2. In GitHub, go to **Actions → Release → Run workflow**, pick `main` and enter
   the same version (for example `0.3.0`). Or push a tag yourself:
   `git tag v0.3.0 && git push origin v0.3.0`.

The workflow refuses a version that doesn't match `gui/Cargo.toml` or that was
already released. It runs the tests, builds the AppImage, and publishes the
release with the AppImage, its `.zsync` update file, the scripts tarball,
`SHA256SUMS`, and notes generated from the merged pull requests. A version
with a hyphen, such as `0.3.0-beta.1`, is published as a pre-release.

The Aurora art page uses the `.asset` and console crates of
[Aurora Asset Editor](https://github.com/XboxUnity/AuroraAssetEditor)
(public domain).

## Requirements (scripts)

- Linux with Bash 4.3+
- [iso2god-rs](https://github.com/iliazeus/iso2god-rs) on your `PATH` as `iso2god`
- `lftp` (`sudo apt install lftp`, `sudo pacman -S lftp`, `sudo dnf install lftp`, …)
- An Xbox 360 running Aurora or FreeStyle Dash with its FTP server enabled
- For the optional menu only: `whiptail` (Debian/Ubuntu: `whiptail`,
  Arch: `libnewt`, Fedora: `newt`) or `dialog`

## Settings (.env)

Put your settings in a `.env` file next to the scripts once, and you won't
need to pass them on the command line:

```bash
cp .env.example .env
chmod 600 .env        # it holds your FTP password
nano .env
```

```ini
ISO_DIR=~/xbox360/isos
GOD_DIR=~/xbox360/isos/god
ISO2GOD_THREADS=16
KEEP_ISOS=0
XBOX_HOST=192.168.1.50
XBOX_FTP_USER=xboxftp
XBOX_FTP_PASS=xboxftp
XBOX_REMOTE_PATH=/Hdd1/Content/0000000000000000
DELETE_AFTER_UPLOAD=0
```

- **Precedence:** command-line flags, then real environment variables, then
  `.env`, then built-in defaults.
- **Location:** the `.env` next to the scripts is used whatever folder you run
  them from. To use a different file, set `ENV_FILE=/path/to/file`.
- **Safety:** the file is parsed, never executed. Only `KEY=value` lines with
  the keys above are used. Quotes are optional, `~` expands to your home
  folder, and `#` starts a comment. `god2xbox.sh` warns if the file is
  readable by other users.
- `.env` is in `.gitignore`, so it won't be committed.

## Option 1: the menu

```bash
./xbox360-tui.sh
```

From the menu you can:
- **Convert:** preview the ISOs, then convert them and either delete or keep each ISO.
- **Upload:** preview the games, then upload them and either keep or delete the local copies.
- **Convert, then upload:** do both in one go.
- **Settings:** edit your settings. They're saved to `.env` with mode 600.
- **Logs:** open the latest log.

The conversions and uploads run in the normal terminal, so you still see the
full output and the upload progress bar. Set `XBOX_TUI=dialog` to use
`dialog` instead of `whiptail`.

## Option 2: the scripts directly

### 1. Convert ISOs to GOD

```bash
./iso2god-all.sh -n                    # preview, using ISO_DIR from .env
./iso2god-all.sh                       # convert
./iso2god-all.sh -j 16 ~/other/isos    # or give everything on the command line
```

| Option | Meaning |
|---|---|
| `-o DIR` | Output folder (default: `GOD_DIR`, else `<iso_dir>/god`) |
| `-j N` | Threads for iso2god (default: `ISO2GOD_THREADS`, else 16) |
| `-k` | Keep the ISOs instead of deleting them (or `KEEP_ISOS=1`) |
| `-n` | Dry run |

Safety checks: an ISO is deleted only if `iso2god` exits successfully **and**
the output folder actually grew. Games are skipped when there isn't enough free
disk space, and Ctrl+C never deletes the ISO being converted. Each run writes a
log file to the output folder.

### 2. Upload to the Xbox

```bash
./god2xbox.sh -n                          # preview, using GOD_DIR from .env
./god2xbox.sh                             # upload
./god2xbox.sh -H 192.168.1.50 ~/other/god # or give everything on the command line
```

```
[3/12] 4D5307E6  Crackdown 2 (7.0 GB)
  Game  [#################-------------]  58%  4.1 GB / 7.0 GB  10.8 MB/s  ETA 04:35
  Total [######------------------------]  21%  16.4 GB / 78.0 GB  game 3/12  ETA 1:35:02
```

| Option | Meaning |
|---|---|
| `-H HOST` | Console IP, optionally `HOST:PORT` (or `XBOX_HOST`) |
| `-u USER` | FTP user (default `XBOX_FTP_USER`, else `xboxftp`) |
| `-p PASS` | FTP password (default `XBOX_FTP_PASS`, else `xboxftp`) |
| `-r PATH` | Remote Content folder (default `XBOX_REMOTE_PATH`, else `/Hdd1/Content/0000000000000000`) |
| `-d` | Delete each local game folder after a successful upload (or `DELETE_AFTER_UPLOAD=1`) |
| `-n` | Dry run |
| `-q` | No progress bar; show plain lftp output |

Notes:

- The password is passed to lftp through an environment variable, so it never
  appears in the process list. Keep it in `.env` rather than using `-p`, which
  ends up in your shell history.
- An interrupted upload can be resumed by running the script again: `mirror`
  skips files that are already on the console.
- If the drive folder doesn't exist, the script lists the folders at the top of
  the FTP server so you can pick the right one with `-r` (e.g. `/Usb0/...`).
- After uploading, run a content scan in Aurora/FSD so the games show up.

## How the progress bar works

lftp doesn't print usable progress when its output isn't a terminal, so
`god2xbox.sh` runs it in the background and reads how far into each file it
has got from `/proc/<pid>/fdinfo`. lftp reads each local file sequentially
while sending it, so this tracks upload progress closely. This is Linux-only;
on other systems, or when the output isn't a terminal, the script falls back to
plain output.

## Disclaimer

Only use these scripts with games you own. Not affiliated with Microsoft or
with the iso2god-rs project.

## License

[MIT](LICENSE)
