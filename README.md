# Dual Pal

A fast, cross-platform dual-pane file manager for **macOS and Windows** (Linux works too), built with [Tauri 2](https://tauri.app): a Rust core and a Svelte web UI.

> Status: early development. All four roadmap steps are in place: two-pane browsing with background operations, SFTP, FTP/FTPS, WebDAV and S3 servers, and folder compare and sync with the power tools below.

![Dual Pal with a folder list on the left, photo thumbnails on the right and an image preview in the Info panel](docs/images/main-window.png)

<details>
<summary>Compare &amp; Sync</summary>

![Compare and Sync showing the differences between Documents and its backup, with an action for each file](docs/images/compare-sync.png)

</details>

## Layout

```
crates/dualpal-core   Platform-independent Rust core (no Tauri dependency)
  src/vfs/            Virtual file system: FileSystem trait, registry, local disk, servers, archives
  src/ops/            Operation queue: copy, move, delete, rename, create folder
  src/activity.rs     Persistent activity log (JSON lines) and insights
  src/compare.rs      Folder comparison on any two file systems
  src/checksum.rs     MD5, SHA-1, SHA-256 and XXH128 checksums; checksum files and verification
  src/sync.rs         One-way and two-way sync with per-pair history
  src/rename.rs       Multi Rename rules and presets
  src/diff.rs         Built-in file compare: line diff, copying changes, saving
  src/difftools.rs    External file compare apps
  src/viewer.rs       File viewer: encodings, streamed search, open files (pages via vfs/range.rs)
  src/session.rs      The last session's tabs, folders and layout
src-tauri/            Tauri shell: commands + progress events wiring the core to the UI
ui/                   Svelte 5 + TypeScript front end (built with Vite)
```

### Core concepts

- **`FileSystem`** — every browsable place (local disk, SFTP, FTP and WebDAV servers, S3 buckets) implements this async trait. A **`Location`** is `{ fs, path }`, so the UI, the operation queue and the compare/sync engine work the same across local and remote storage. Copies between different file systems stream through the core.
- **`OperationQueue`** — operations run in the background (two at a time by default), report progress (items, bytes, current file) as events, can be paused, resumed or cancelled, and clean up partial files. Conflicts are handled per operation: `fail` (default), `skip` or `overwrite`. Unfinished copies and moves are kept in `queue.json` in the app data folder (see [Operations](#operations)).
- **`ActivityLog`** — every finished operation is recorded and kept across restarts (`activity.jsonl` in the app data folder).

## Development

Prerequisites: [Rust](https://rustup.rs) (stable), Node.js 22, and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your OS (Xcode Command Line Tools on macOS; WebView2 + MSVC build tools on Windows).

```sh
npm install
npm run tauri dev        # run the app with hot reload
npm run tauri build      # build an installer (.dmg/.app on macOS, .msi/.exe on Windows)
cargo test --workspace   # core tests
npm run check            # UI type-check
npm run test:unit        # UI unit + component tests (Vitest, with coverage)
```

After adding or updating a dependency, regenerate the third-party license notices that the installers ship and the About window shows (needs `cargo install cargo-about --locked --features cli`; release builds regenerate them too):

```sh
node scripts/licenses/generate.mjs
```

A crate under a license not yet listed in `scripts/licenses/about.toml` stops the script, so new licenses get a look before they ship.

The automated test suite is documented in `docs/testing/AUTOMATION_TEST_PLAN.md`. Key commands:

```sh
cargo nextest run --workspace -E 'not (binary(remote) | binary(contract_remote) | binary(remote_extra))'   # L1 + L2 (+ L4)
eval "$(scripts/ci/remote-env.sh --export)"   # then: cargo nextest run -p dualpal-core -E 'binary(remote) | binary(contract_remote) | binary(remote_extra)'   # L3 (needs docker test servers)
cargo nextest run -p dualpal         # L4 command tests (needs WebView2 on Windows)
npm run test:unit                    # L5 UI unit/component tests
```

## Mouse

- **Click** an item to put the cursor on it; **Ctrl/⌘-click** marks several, **Shift-click** marks a range. Operations act on all marked items, or on the item under the cursor when none are marked.
- **Double-click** a folder or an archive (zip, tar, 7z, rar…) to open it in the pane; double-click a file to open it in its default app.
- **Right-click** an item for its menu: open, edit, copy or move to the other pane, rename, compress, copy path, compare, checksums, trash or delete. Archives also have *Open in Default App*, *Extract Here* and *Extract to* the other pane. With several items marked, the menu acts on all of them. Right-click empty space for new folder, refresh, select and more.
- **Drag** items to the other pane, or onto a folder in either pane, to copy them there. Hold **Shift** when you let go to move instead; **Esc** cancels. Files dragged in from Explorer or Finder are copied to the folder they are dropped on.
- **Side buttons** on a mouse go back and forward in the pane under the pointer. Each pane remembers the folders it has shown (up to 100, servers included); a folder that is gone, or on a server that is no longer connected, is skipped with a notice.
- **Drag the divider** between the panes to make one wider. Double-click it to make them equal again; the width is remembered. With the divider focused, the arrow keys move it (Shift for bigger steps).

## Keyboard

| Key | Action |
| --- | --- |
| Tab | Switch pane |
| ↑ ↓ / Page Up / Page Down / Home / End | Move cursor |
| Enter | Open folder or archive, or open file in its default app |
| Backspace, Ctrl/⌘ ↑ | Enclosing folder (at the top of an archive: the folder holding it) |
| Alt ← / Alt →, ⌘[ / ⌘] on macOS | Back / forward in the active pane (also Go Back / Go Forward in the command palette) |
| Space / Insert | Mark item |
| Space on a folder | Mark it and calculate its size (shown in the Size column and the Info panel) |
| Alt Shift Enter | Calculate the sizes of all folders in the pane |
| Shift ↑ / Shift ↓ | Mark the items the cursor passes |
| Ctrl/⌘ A | Mark all |
| Menu key / Shift F10 | Menu for the item under the cursor |
| F2 | Rename |
| Shift F2 | Multi Rename the marked items |
| F3 | View the file under the cursor as text, hex or image (see *Viewing files*); Esc or F3 closes it |
| 1 / 2 / 3, Ctrl/⌘ F, F3 / Shift F3 (in the viewer) | Text / hex / image or media view; find in the file; next / previous match (also Enter / Shift Enter) |
| F4 | Edit in your preferred editor (files on servers upload again when saved) |
| F5 / F6 | Copy / move to the other pane |
| F7 | New folder |
| F8 / Delete | Move to Trash |
| Shift F8 / Shift Delete | Delete permanently (asks first) |
| + / − | Select / deselect by name pattern (e.g. `*.jpg; *.png`) |
| Ctrl/⌘ F | Filter the list by name (`*` and `?` as wildcards); Enter moves to the list, Esc clears |
| Ctrl/⌘ Shift F | Find files and folders below the current folder by name, text inside, size or date; matches appear as they are found (see [Find](#find)) |
| Ctrl/⌘ Enter (in Find) | Show the matches in the active pane as a flat list; Backspace returns to the folder |
| Ctrl/⌘ 1 / Ctrl/⌘ 2 | List / icon view |
| Ctrl/⌘ T, Ctrl/⌘ W | New tab / close tab |
| Ctrl Tab, Ctrl Shift Tab | Next / previous tab |
| Ctrl/⌘ I | Show / hide the preview and info panel |
| Ctrl/⌘ S (in the editor) | Save the file being quick-edited |
| Ctrl/⌘ R | Refresh |
| Ctrl/⌘ Shift . | Show hidden files |
| Ctrl/⌘ Shift P | Command palette: find any command, server, favorite or sync (also the ⌘-shaped toolbar button) |
| Ctrl/⌘ Shift T | Open a terminal in the current local folder (Windows Terminal, else PowerShell; Terminal on macOS; `$TERMINAL` or a common terminal on Linux) |
| Ctrl/⌘ Shift Y | Compare & Sync the folders of both panes |
| Ctrl/⌘ Shift D | Compare two files side by side: the two marked files, or the file under the cursor in each pane (see *Comparing files*) |
| Alt ↓ / Alt ↑, F7 / Shift F7, Alt → / Alt ← (in file compare) | Next / previous change; copy the current change to the right / left |
| Ctrl/⌘ Shift L | Synchronized browsing on / off |
| Ctrl/⌘ , | Settings (also in the command palette, and in the app menu on macOS) |

These are the default keys. Any command in the command palette can get its own keys under **Settings → Keyboard**; the palette shows the keys in use.

## Settings

Open **Settings** with Ctrl/⌘ , (comma), the gear button in the toolbar, *Settings…* in the command palette, or *Dual Pal → Settings…* on macOS. Changes apply at once and are kept in `settings.json` in the app data folder.

- **Appearance**: theme (follow the system, light or dark), text size (small, normal, large) and the height of the rows in the file lists (normal or compact).
- **Panes**: show hidden files in every pane, which list view columns to show (Size, Date Modified), and what each pane opens at start: where it was last time, with its tabs (the default, see Last session), the home folder, or a folder you choose. A pane starts in the home folder when its folder is gone.
- **Apps**: the editor used by Edit (F4), the compare app used by Compare Files, and whether to check for updates automatically. *Choose Editor…*, *Choose Compare App…* and the About window still work too.
- **Keyboard**: every command of the command palette with its keys. Click a key, or **+** to add one, then press the new keys (Esc stops). A key another command already has asks before it moves over. **Reset** puts one command back on its default keys, **Reset All** all of them. The keys that move the cursor and mark items (arrows, Page Up/Down, Home, End, Enter, Space, Insert, Esc, the Menu key and Shift F10) cannot be changed.

## Viewing files

**F3** (or *View* in the item menu or the command palette) opens the file under the cursor in the viewer, from this computer or any server or bucket. Big files open at once: only the part on screen is read, so a 1 GB log scrolls as easily as a small one.

- **Text** (1) shows the file in a monospace font with line numbers, optionally wrapping long lines. The encoding is detected (UTF-8, UTF-16 with or without a byte order mark, otherwise Windows-1252) and can be changed in the toolbar, also to Latin-1.
- **Hex** (2) shows the offset, 16 bytes per row and the same bytes as ASCII. Files that are not text open here.
- **Image**, **PDF**, **Video** or **Audio** (3) shows the file as in the preview panel. Files on servers are downloaded for this, up to 64 MB.
- **Find** (Ctrl/⌘ F) searches the whole file, not just the part on screen, from the top of the screen down. Enter or F3 goes to the next match, Shift Enter or Shift F3 to the previous one; *Ignore case* applies to Latin letters. In hex view, a search like `4F 4B` finds those bytes. A long search on a big file can be stopped.
- The scroll bar on the right moves through the whole file; Home and End go to its start and end. Line numbers after a jump are counted for files on this computer; on servers they show again from the start of the file.

## Find

**Ctrl/⌘ Shift F** searches the current folder and everything below it, on this computer or on a server. Matches appear as they are found, shallowest first, and the search can be stopped at any time.

- **Name**: part of a name (`report`), or masks such as `*.rs;*.toml` (a mask with `*` or `?` matches the whole name). Leave it empty to search by text, size or date alone.
- **Containing text**: finds files with that text in them and shows the first matching line. Files are read in pieces, so big files are fine. Files that look binary (a NUL byte in the first 8 KB) are skipped unless *Search binary files* is on. On servers each file has to be downloaded, so files over 10 MB are not searched for text (the status line says how many were left out).
- **Options**: *Ignore case*, *Regex in name* and *Regex in text* (regular expressions; text is matched one line at a time), *Files only* or *Folders only*, *Hidden items* (on when the pane shows hidden files), a size range (`500 KB` to `2 MB`), and the modified date (today, the last 7 or 30 days, or on/after or before a day). `.git`, `node_modules` and similar tool folders are not searched inside.
- **Show in pane** (or **Ctrl/⌘ Enter**) puts the matches into the active pane as a flat list, each with its path below the folder searched. Copy, move, delete, view and open them as usual; *Show in Folder* in the right-click menu opens the folder of a match. While the search is still running, new matches join the list and a bar at the top shows its progress with *Stop*. Backspace, Back or opening a folder goes back to browsing. Closing the dialog does not stop the search: open it again to see where it is.

## Operations

The *Operations* panel at the bottom shows every copy, move, delete and other operation with its progress.

- **Pause / Resume** a copy or move: it finishes the piece it is writing, then waits, and lets the next operation in the queue run meanwhile. *Pause all* holds every operation; *Resume all* lets them go on. Resuming carries on in the same file.
- **Kept across restarts**: copies and moves that had not finished when Dual Pal closed come back paused, marked *Not finished when Dual Pal closed*, with *Resume* and *Discard*. They never start by themselves. One that needs a server that is not connected shows *Waiting for* that server and starts once you connect it. Partly copied files stay under their hidden temporary name and are picked up where they stopped on disks and SFTP/FTP servers (WebDAV and S3 start that file again); *Discard* removes them.
- **Limit** caps the bandwidth of all copies together, in KB/s or MB/s (empty for no limit; remembered). *Limit…* on a running copy gives it its own limit, or 0 for none.
- **Verify copies** checks each copied file against the original after writing it, by SHA-256 checksum, or by size on S3 and WebDAV where reading it back means downloading it again. A file that does not match fails; the old file at the target is left alone (on S3, where an upload replaces it at once, the bad copy is removed).
- **Don't stop on errors**: items that fail are skipped and the rest is copied. The operation then shows *Done with N errors*; *Show errors* lists each path and reason, which you can copy, save as a text file in the current folder, or *Retry failed* as a new operation.
- *Verify copies* and *Don't stop on errors* are remembered and apply to copies and moves started after you set them. Without them, an operation stops at the first error, as before.
- Every copy writes to a hidden temporary name and renames it when complete, and gives the copy the original's modified time.

## Archives

Zip, tar, tar.gz/.tgz, tar.bz2, tar.xz, tar.zst, 7z and RAR files open like folders, and so do single compressed files (.gz, .bz2, .xz, .zst), which show the one file inside: press **Enter** or double-click one, and **Backspace** at its top goes back to the folder holding it, with the cursor on the archive. The path bar shows where the archive is, then the folders inside it.

- Archives are read-only. Copy (**F5**) or drag items to the other pane to extract them; copies go through the operation queue with progress and can be cancelled. *Extract Here* and *Extract to* in an archive's menu copy everything into a new folder named after it.
- Preview, folder sizes, find and folder compare work inside archives too, and archives inside archives open the same way.
- An archive on a server is downloaded to a temporary file first (with progress and *Cancel*); a compressed tar is unpacked once so its files can be read in any order. The temporary files are removed when no pane shows the archive any more, and when Dual Pal quits.
- Entry names that would point outside the archive (`../x`, `/etc/x`) stay inside it, a file never unpacks to more than the archive says, zip files whose entries overlap (a common zip bomb) are refused, and so is anything that unpacks to over 1 GiB at more than 1000 times its size.
- Password-protected zip, 7z and RAR archives, and multi-volume RAR sets, are not supported yet; Dual Pal says so instead of opening them.
- RAR archives are read with the official UnRAR library by Alexander Roshal, under its own license: it may be used and shipped freely, but not to make a RAR-compatible archiver. Dual Pal only reads RAR. Every other format is read by pure-Rust libraries under MIT or Apache-2.0 licenses.

## Servers (SFTP, FTP, WebDAV and S3)

Add servers with **+** next to *Servers* in the sidebar. Double-click a server (or select it and press Enter) to connect; it opens in the active pane, and shows a spinner while it connects.

- **SFTP / SSH** signs in with a password, a private key file (with or without a passphrase), or the running SSH agent plus your default keys in `~/.ssh`. Hosts from `~/.ssh/config` can be picked in the dialog. Host keys are checked against `~/.ssh/known_hosts` like the `ssh` command; a new server asks you to confirm its key fingerprint first, and a changed key is refused.
- **FTP / FTPS** connects with FTPS over TLS by default, either *explicit* (port 21, the usual kind) or *implicit* (port 990); plain unencrypted FTP is there for old devices on a trusted network. Leave the user empty to sign in anonymously. Certificates signed by an authority your computer trusts are accepted as they are; a self-signed one (common on routers and NAS boxes) asks you to confirm its fingerprint once, and Dual Pal remembers it for that server.
- **WebDAV** works with Nextcloud, ownCloud, NAS boxes and other WebDAV servers. Give the full address of the folder, e.g. `https://cloud.example.com/remote.php/dav/files/me` for Nextcloud, and your user name and password (or an app password).
- **S3** works with Amazon S3 and S3-compatible services (MinIO, Cloudflare R2, Wasabi, Backblaze B2…). Give the bucket, region, access key and, for non-Amazon services, the endpoint URL; most self-hosted services also need *path-style addresses*.
- Passwords, passphrases and secret keys are stored in the macOS Keychain, the Windows Credential Manager or the Linux Secret Service (GNOME Keyring, KWallet), never in Dual Pal's own files.
- **Master password** (optional): *Protect saved passwords with a master password* in the server dialog (or the same command in the command palette) moves saved passwords, key passphrases and S3 secret keys out of the system store into `secrets.vault`, encrypted with AES-256-GCM under a key derived from your master password with Argon2id. Dual Pal asks for it the first time a server needs a saved password after starting; *Lock Saved Passwords* asks again. The master password cannot be recovered: *Reset Forgotten Master Password…* deletes the protected passwords and keeps your servers. You can change it, or stop using one and move the passwords back.
- **Import from other apps**: in the server dialog, *Import from WinSCP, FileZilla or Cyberduck…* reads a WinSCP `.ini` export, FileZilla's `sitemanager.xml` or a Cyberduck `.duck` bookmark file. You see the servers found and why any were skipped, then tick the ones to add. Passwords are kept in the system keychain only when the export holds one that can be read; otherwise the server is added without one. Dual Pal never reads or changes the other app's files.
- Press ★ while browsing a server to add that folder to the server's own favorites, shown under it in the sidebar.
- Copy and move work between any two panes: local ↔ server, server ↔ server.
- **Edit** (F4) or double-click opens a server file in an app; each save is uploaded back. Set the app with **Editor…** in the toolbar. The *Editing* bar shows the files being watched. If the file changed on the server since you opened it, a save is not uploaded: the bar shows the conflict and lets you *Overwrite server copy* or *Skip this save* (your local copy keeps its edits either way).
- Copies to and from servers write each file under a hidden temporary name and rename it when it is complete, so a target never holds half a file. Several files copy at once (two on FTP servers, which often limit connections), and a copy cut off by a dropped connection reconnects and carries on where it stopped (on WebDAV and S3 it starts that file again).

Integration tests against real servers run when `DUALPAL_TEST_SFTP`, `DUALPAL_TEST_FTP`, `DUALPAL_TEST_FTPS`, `DUALPAL_TEST_WEBDAV` or `DUALPAL_TEST_S3` are set. [docker/test-servers](docker/test-servers/README.md) has an SSH server, FTP/FTPS and WebDAV servers and an S3 emulator to run them against, which Linux CI starts:

```sh
docker compose -f docker/test-servers/compose.yaml up -d --build
```

## Auto-sync

The three arrow buttons in the toolbar keep the two panes' folders in sync while they are on. Each asks for confirmation, naming both folders, before it starts:

- **→** copies new and changed files from the left pane to the right, and **←** from the right pane to the left. Neither deletes anything.
- **⇄** copies changes in either pane to the other and passes on deletions made since the last sync. Items changed on both sides are left alone.

Folders on this computer are watched, so a change is synced within a couple of seconds. Servers, buckets and Windows network or WSL folders send no change notifications, so they are checked every 10 seconds. While auto-sync runs, the panes are locked and a bar shows what it is doing; click the lit button again, or *Stop*, to end it. Each sync appears under *Operations*.

## Comparing files

**Compare Files** compares the two marked files in a pane, or the file under the cursor in each pane (a file of the same name in the other pane wins). The files can be on this computer or any server or bucket; they are read directly, not downloaded first.

- **Side by side** (the default) or **Inline** (removed lines, then added ones). Both sides scroll together. Changed lines are tinted, and the words that changed in them are marked more strongly. The bar on the right shows where the changes are; click it to go there.
- **Next / Previous** (Alt ↓ / Alt ↑, or F7 / Shift F7) go from change to change; the toolbar counts them ("3 changes", "Change 2 of 3").
- **Ignore whitespace**, **Ignore case** and **Ignore line endings** (CRLF, LF and a missing line feed at the end) compare again at once.
- **→** and **←** next to a change copy it to the right or left side (Alt → / Alt ← for the current change). **Save** writes each side back to its file (an upload for files on servers), in its own encoding; closing with unsaved changes asks first. Other editing is not offered.
- The encoding of each side is detected like in the viewer and can be changed in its header. Files that are not text are compared byte by byte ("Binary files differ"). Text files over 20 MB or 500,000 lines are not compared here; open them in your compare app.

## Last session

Dual Pal opens the way you left it. While it runs, it keeps `session.json` in the app data folder up to date with:

- the tabs open on each side, the folder each one shows and which tab was in front;
- each tab's view (list or icons), sort order and whether hidden files are shown;
- the width of the two panes, whether the Info panel is shown and which pane had the focus.

The window's size, position and maximized state are kept as well. At the next launch the tabs come back in place. A local folder that has since been deleted opens the nearest folder above it that still exists. Tabs on servers that are not connected yet, or on drives that are gone, are left out, and a side left with no tabs opens your home folder. A missing or damaged `session.json` simply starts with one tab per side in your home folder.

## Compare, sync and power tools

- **Compare & Sync** compares the folders in the two panes (local or on any server) by size and date (size first, then the modified time), or by content. Choose *Update →* (copy new and changed items to the right), *Mirror →* (make the right an exact copy) or *Two-way ⇄*. Every planned step can be changed before you press *Synchronize*, and deletions are confirmed first.
- Two-way sync remembers each folder pair after it syncs, so it can tell a file deleted on one side from a new file on the other, and an edit on one side from an edit on both (a conflict, which is left for you to decide). The first sync of a pair never deletes. Names that differ only in case (`Case.txt` and `case.txt`) are left as conflicts in every mode, so neither overwrites the other on a case-insensitive disk. Servers that stamp uploads with their own time (S3) do not cause copies back and forth.
- **Save as Favorite** keeps the pair, mode and options under *Syncs* in the sidebar and in the command palette; servers are connected when you open one.
- **Linked** (synchronized browsing): going into a folder, or up, in one pane does the same in the other.
- **Compare Files** (Ctrl/⌘ Shift D) shows two files side by side, from this computer or any server (see *Comparing files* below). In Compare & Sync, double-click a changed file. *Open in external app…* hands the same files to your compare app (FileMerge, Beyond Compare, Kaleidoscope, VS Code, BBEdit, WinMerge, Meld, P4Merge…, found automatically; choose with *Choose Compare App…* in the command palette; server files are downloaded first). *Use External Compare App* in the palette makes Ctrl/⌘ Shift D open it directly.
- **Multi Rename** renames the marked items with rules (replace text or a regular expression, change case, insert text with `{name}` `{ext}` `{parent}` `{date}` `{n}` tokens, numbering, remove characters, change extension) and shows every new name before it renames. Rule sets can be saved as presets; a few come built in. Swapping names between items works.
- **Checksums** hash the marked items, or the one under the cursor, folders included, with MD5, SHA-1, SHA-256 or XXH128 (*Calculate Checksums…* in the menu or the command palette). Copy the list, or save it as a checksum file next to the files (`.md5`, `.sha1`, `.sha256` or `.xxh128`) in the standard `md5sum` layout. *Verify Checksums* on such a file lists each file it names as OK, FAILED (different) or MISSING, failures first. Files are read in pieces, so this works on servers and buckets too.
- **Activity insights** (from the Activity tab or the palette) shows what was done per day, by kind and by place, transfer speed, the largest transfers and recent failures.

## Roadmap

1. **Foundation** — Tauri app, VFS layer, operation queue, activity log. ✅
2. **Dual-pane browser** — tabs, list/icon views, sidebar (devices, favorites), select by pattern or tag, compress, preview panel (audio/video, images, PDF, quick text edit), F3 viewer for files of any size (text, hex, image), Move to Trash. ✅
3. **Remote connections** — SFTP over SSH, FTP/FTPS, WebDAV and S3, each with nested favorites; edit remote files in your preferred editor with automatic upload on save. ✅
4. **Compare & power tools** — folder compare and one/two-way sync (saved as favorites), synchronized browsing, external file compare tools, multi-rename presets, command palette, activity insights. ✅

## Installing

Installers for each version are on the [Releases](https://github.com/hoangtuanbs/DualPal/releases) page:

- **Windows** — `Dual.Pal_<version>_x64-setup.exe` (installs for the current user, no admin needed) or `Dual.Pal_<version>_x64_en-US.msi` (for managed installs). SmartScreen may warn about an unknown publisher; choose *More info → Run anyway*.
- **Linux** — `.deb` for Debian and Ubuntu (`sudo apt install ./Dual.Pal_<version>_amd64.deb`), `.rpm` for Fedora and openSUSE (`sudo dnf install ./Dual.Pal-<version>-1.x86_64.rpm`), or the `.AppImage`, which runs on most distributions after `chmod +x`. They need Ubuntu 22.04, Debian 12, Fedora 36 or newer. The AppImage also needs FUSE 2 (`sudo apt install libfuse2` on Ubuntu 22.04, `libfuse2t64` on 24.04). Saved server passwords go to the system keyring (GNOME Keyring or KWallet); without one they are kept until the app closes.
- **macOS** — the `.dmg` runs on Apple Silicon and Intel. The app is not notarized yet, so after dragging it to Applications run `xattr -cr "/Applications/Dual Pal.app"` once.

To publish a release, set `version` in `src-tauri/tauri.conf.json` and the root `Cargo.toml`, merge to `main`, then push a matching tag: `git tag v0.2.0 && git push origin v0.2.0`. The **Build installers** workflow builds all platforms and creates the release.

## Updates

Dual Pal looks for a new release at most once a day, a few seconds after it starts (and again while it stays open), and shows a small bar when one is available. It asks the GitHub API for the newest published release (drafts and pre-releases are ignored) and compares its version with the running one. You can also choose **Check for Updates…** in the command palette (⇧⌘P) or the **About** window. A failed automatic check is silent.

- **Install and restart** upgrades in place. When the release has signed updater files, the Tauri updater downloads, verifies and installs it. Otherwise Dual Pal downloads the installer that matches how it was installed, checks it against the SHA-256 digest GitHub publishes for the file, and runs it:
  - Windows: the `-setup.exe` (or the `.msi`, for copies installed from the MSI) runs in passive mode, then Dual Pal starts again.
  - macOS: the app is replaced with the one in the `.dmg`, then restarts. If the app's folder is not writable, the `.dmg` is opened instead.
  - Linux: an `.AppImage` is replaced in place. A `.deb` or `.rpm` install asks for your password (`pkexec`) to install the new package.
  Installs wait while file operations are running.
- When neither is possible (no installer for this platform, or an install Dual Pal does not recognise), the bar offers **Download…**, which opens the release page.
- **Skip this version** stops the automatic check from announcing that release; a newer one is announced as usual, and a manual check still shows it. **Later** hides the bar until the next check.
- To turn the automatic check off, untick **Check for updates automatically** in **Settings → Apps** or the **About** window, or choose **Stop Checking for Updates Automatically** in the command palette.

Signed updates are read from `latest.json` on the newest GitHub release and verified against the public key built into the app, so only releases signed with the maintainer's key are installed that way. Set up signing (below) to use it; installer upgrades rely on GitHub's HTTPS and published digest instead.

### Release signing setup

For the maintainer, once per signing key:

1. Generate a key pair on your computer: `npx tauri signer generate -w ~/.tauri/dualpal.key`. Enter a password when asked. Keep the private key file and the password safe; losing them means existing installs can no longer be updated with a new key.
2. In the GitHub repository settings, add these **secrets** (Settings → Secrets and variables → Actions → Secrets):
   - `TAURI_SIGNING_PRIVATE_KEY`: the full contents of the private key file, or its path on your computer if you run the build locally.
   - `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`: the password you entered.
3. Add this **variable** (the same page, Variables tab): `TAURI_UPDATER_PUBKEY`, set to the contents of the public key file (`~/.tauri/dualpal.key.pub`).

Until the secret and the variable are set, the **Build installers** workflow builds without updater files and publishes no `latest.json`, so releases still publish normally and installed copies upgrade with the release's installers instead. Once they are set, push a version tag as usual: the build then signs the installers, and the release gets the `.sig` files and `latest.json`. Versions installed before the updater existed have no update check, so they are updated once by hand.

## Test builds

Every push to `main` and every pull request runs the **Build installers** workflow (it can also be started by hand from the Actions tab). Download the installer from the run's **Artifacts** section:

- **macOS** — `DualPal-macOS` contains a `.dmg` that runs on Apple Silicon and Intel. The app is not notarized yet, so after dragging it to Applications run `xattr -cr "/Applications/Dual Pal.app"` once (or right-click → Open) to get past Gatekeeper.
- **Windows** — `DualPal-Windows` contains an `.msi` and a setup `.exe`. SmartScreen may warn about an unknown publisher; choose *More info → Run anyway*.
- **Linux** — `DualPal-Linux` contains an `.AppImage`, a `.deb` and an `.rpm`.

## Help

Click the **?** button at the right end of the toolbar and choose **Email Us…**, or write to [hoangtuanbs@proton.me](mailto:hoangtuanbs@proton.me).
Bugs and ideas are also welcome as [GitHub issues](https://github.com/hoangtuanbs/DualPal/issues).

## Support the project

Dual Pal is free. If it saves you time, you can donate in Ethereum (also in the app with the ♥ button in the toolbar):

<img src="docs/images/donate-qr.png" width="180" alt="QR code for the Ethereum donation address">

`0xF8352b493e7750C03bde4bdA94A203B010933735`

Ethereum (ETH) address. Please double-check the address in your wallet before sending.
