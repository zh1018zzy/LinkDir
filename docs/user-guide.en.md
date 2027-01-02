# Lount User Guide

Lount shares a folder from one device. Another computer can mount it as a drive letter or a local folder, and a phone can open it in the app. Files stay on the sharing device and are read on demand. They are not copied over first.

This guide is for everyday use. To build from source, see [README](../README.md).

## What it is for

Use Lount when you want to:

- Open a folder that lives on another computer at home or in the office
- Move between Windows and Linux / macOS without copying everything first
- Work with large files without uploading them to a cloud drive

It currently does not:

- Act as a cloud drive, create web share links, or keep a copy in the cloud
- Sync a full copy of the files onto every computer
- Work after the sharing computer sleeps, goes offline, or stops sharing

## Before you start

Install Lount on both devices. Sharing alone does not need a mount driver. Mounting a remote folder does.

| System | Share a folder | Mount on this computer | Extra requirement |
| --- | --- | --- | --- |
| Windows | Yes | Mount as a drive letter, such as `M:` | Mounting needs [WinFsp](https://winfsp.dev/). The official installer tries to install it |
| Linux | Yes | Mount to a folder | Mounting needs FUSE, usually the `fuse3` package |
| macOS | Yes | Mount to a folder | Mounting needs [macFUSE](https://macfuse.github.io/) |
| Android | Yes | Browse in the app; no drive letter | Sharing needs all-files access and the sharing notification |

Also note:

- Use the same version on both sides. An older share code may not connect to a newer release
- The desktop app and Android check for a new version after opening. You can install it in the app, or skip that version
- On the same network, allow Lount through the firewall on the sharing computer. The Windows installer opens the ports it needs
- On different networks, both sides need internet access. Some office networks block this kind of connection, so it may be slow or fail

Current packages are not code-signed for Windows or macOS (the Windows build is applying for free signing from SignPath Foundation). Windows may show a SmartScreen prompt. On macOS, allow the app in Privacy & Security.

## Install

Download the files for your system from [GitHub Releases](https://github.com/zh1018zzy/Lount/releases) (recommended outside China; all files, including the CLI and Linux packages) or [Gitee Releases](https://gitee.com/hpclib/Lount/releases) (recommended in China; Windows / Android / macOS installers). Each desktop system has both a desktop package and a separate command-line program. The desktop package installs the app only. Listing, restoring, and emptying the trash currently need the command-line program.

| System | Desktop package | CLI binary |
| --- | --- | --- |
| Windows | `Lount_<version>_x64-setup.exe` | `lount-windows-x86_64.exe` |
| Linux | `Lount_<version>_amd64.deb`, `Lount-<version>-1.x86_64.rpm`, or `Lount_<version>_amd64.AppImage` | `lount-linux-x86_64` |
| macOS Apple Silicon | `Lount_<version>_aarch64.dmg` | `lount-macos-aarch64` |
| macOS Intel | `Lount_<version>_x64.dmg` | `lount-macos-x86_64` |

`<version>` is the release number, such as `0.1.6`. The same release page also has the Android `Lount_<version>_android.apk` and the unsigned iOS `Lount.ipa`. Installing the iOS package on a normal iPhone needs Apple developer signing.

If a previous version is already installed, uninstall that version under its old name, then install this one. The previous release of this version is LinkDir. If 连盘 or LinkDisk is still installed, uninstall that first too.

- Windows: run the desktop installer. If WinFsp is missing, setup tries to install it silently. You can run the CLI binary as downloaded, or rename it to `lount.exe` and put it on PATH
- Linux: install the `.deb` on Debian / Ubuntu, the `.rpm` on Fedora / RHEL / openSUSE, or mark the AppImage / CLI binary executable. Install FUSE before mounting. On Debian / Ubuntu:

```bash
sudo apt-get install fuse3
```

On Fedora / RHEL:

```bash
sudo dnf install fuse3
```

- macOS: open the `.dmg` and move the app to Applications. Install macFUSE before mounting and allow the system extension if prompted. Make the CLI binary executable with `chmod +x`

- Android: download `Lount_<version>_android.apk`, allow installs from unknown sources, then open it. If a previous version is already installed, uninstall it first

Later commands in this guide use `lount`. On Windows, if you did not rename the file, replace `lount` with `lount-windows-x86_64.exe`.

## Updates

The desktop app, Android, and iPhone check for the latest version after opening: Chinese interfaces try Gitee first, other languages try GitHub first, and the other host is used automatically if the first one is unreachable. The current version is shown at the bottom of the window, and you can tap Check for updates.

- Windows, macOS, and the Linux AppImage: after you confirm, the app downloads, installs, and reopens
- Linux installed from a `.deb` or `.rpm`: the app downloads the matching new package and opens it
- Android: after you confirm, the app downloads the package and hands it to the system installer. The first time, you may need to allow Lount to install apps
- iPhone: the app can only open the release page. Install the new package the same way as before
- If a share, mount, or connection is active, the app asks first. Updating disconnects it
- You can choose Later, or Skip this version. A skipped version will not pop up again, but you can still check manually

The command-line program does not replace itself. Run `lount update`, then download the new file if a newer version is available.

An installed 0.1.3 build does not check for updates yet. Install the next release once by hand; later versions can update from inside the app.

## Desktop app: two computers

This is the usual path.

### On the sharing computer

1. Open Lount and click **Share**
2. Choose the folder to share
3. Under **Access**, choose **Can edit** or **Read only**
4. Click **Start sharing**
5. Copy the share code under **Send this** and send it to the other device

On the same network, open **Other same-network addresses** and pick one the other computer can reach.

When someone connects, the window shows the device name and where it connected from. A file being edited is shown. **Disconnect** drops one device. That device needs to connect again; the same share code still works.

Closing the window does not stop sharing. The app stays in the tray. Stop sharing from the window or the tray menu. If devices are still connected, the app asks for confirmation first. To quit completely, choose **Quit** in the tray.

### On the other computer

1. Open Lount and click **Connect**
2. Paste the share code
3. Choose a mount location:
   - Windows: pick a free drive letter
   - Linux / macOS: pick an empty folder
4. Mount it, then open the drive or folder

When finished, close programs that are using those files, then unmount. Do not force-quit the process while a drive is still mounted.

The desktop app can share one folder and mount one location at a time. Stop the current share or unmount before switching.

Use the language switch in the top-right corner to switch between 中文 and English.

## Phone

Android can share a folder on the phone and open a folder shared by someone else. iPhone can only open a folder shared by someone else. The files stay on the sharing device.

### Share from Android

1. Open Lount and tap **Share**
2. Allow all-files access when asked
3. Choose the folder, then under **Access** choose **Can edit** or **Read only**
4. Tap **Start sharing**
5. Copy the share code and send it

While sharing, the notification shade shows that Lount is sharing. Do not force-stop the app, or the other side will disconnect. Tap **Stop sharing** when you are done.

Share an ordinary folder on internal storage. Do not share the whole phone storage.

### Open a shared folder

1. The other side starts sharing and copies the share code
2. Open Lount on the phone. On Android, tap **Connect**. On iPhone, the open page is already shown
3. Paste the share code and tap **Connect**
4. Open folders and files from the list
5. You can also find Lount in the system Files app

Keep the sharing device awake and keep Lount sharing. Tap **Disconnect** on the phone when you are done.

## Command line: two computers

Download the CLI binary for your system first, as described in Install.

On the sharing computer:

```bash
lount share ./demo-share
```

Leave that process running. The terminal refreshes the device list when someone connects or leaves. Type `sessions` to print it again, or `kick <id>` to disconnect one device. Press `Ctrl+C` to stop sharing.

To share read only, so the other side can view files but not change them, add `--read-only`:

```bash
lount share ./demo-share --read-only
```

### Run sharing as a service on a Linux server

On a server without a desktop, install sharing as a systemd service with the `service` subcommand:

```bash
sudo lount service install /srv/share
```

- Running as root installs a system service; an ordinary user gets a per-user service. Use `--user` / `--system` to choose explicitly; `--port`, `--read-only`, and `--name` are also available.
- A fixed token is generated and stored at `/etc/lount/lount-share.token` (or `~/.config/lount/lount-share.token` for a user service, mode 600). Together with the certificate identity kept in the share folder's `.lount-meta`, LAN share codes stay valid across restarts.
- View share codes with `lount service invites` (add `--user` for a user service): codes are grouped by interface type with each code on its own line. Logs remain available via `journalctl -u lount-share -n 50 --no-pager` (add `-f` to follow).
- Check status with `lount service status`; list connected devices with `lount service sessions`; disconnect one with `lount service kick <id-prefix>`; stop and remove with `sudo lount service uninstall` (add `--user` for a user service). These commands talk to the background service over a local Unix control socket (`/run/lount/<name>.sock` or `$XDG_RUNTIME_DIR/lount/<name>.sock`, mode 600) and need no interactive terminal.
- To keep a user service running after logout, run `loginctl enable-linger <user>`. In a headless SSH / `su` session, the user bus must also be active: run `loginctl enable-linger <user>` and `export XDG_RUNTIME_DIR=/run/user/$(id -u)` before installing, otherwise the CLI reports a missing user systemd bus. An ordinary user can only share directories they can access; `~/.config/lount` and the share folder's `.lount-meta` are written as that user. Read-only directories can still be shared, but LAN share codes will change after a restart.
- Allow TCP 17420 (or your `--port`) in the firewall; for devices on other networks, pair it with a mesh VPN such as Tailscale.

On the other computer, check the connection first:

```bash
lount ls "SHARE_CODE"
```

Then mount:

```bash
# Windows
lount mount "SHARE_CODE" M:

# Linux / macOS
mkdir -p ~/mnt/lount
lount mount "SHARE_CODE" ~/mnt/lount
```

Press `Ctrl+C` to unmount.

Share codes are long. You can store one in the environment:

```bash
# Windows PowerShell
$env:LOUNT_INVITE = "SHARE_CODE"

# Linux / macOS
export LOUNT_INVITE="SHARE_CODE"
```

Then run:

```bash
lount ls
lount mount
```

## Which share code to use

A share usually prints two kinds of share code.

**Cross-network share code**, starting with `iroh:`:

```text
iroh:...
```

Use this when the devices are not on the same network. Lount tries a direct connection first, then a relay. The relay cannot read the files. After mounting, both the share list and the mount side show whether the current route is direct or relayed, plus latency. The route may start on a relay and switch to direct after hole punching succeeds.

**LAN share code**:

```text
192.168.1.8:17420#...#...
```

Use this on the same network. It is usually faster. Copy the whole string. The last part confirms you reached the computer that created the share code. An address and port alone will not connect.

Suggested order:

1. Check whether both devices are on the same LAN
2. If they are, use a LAN share code with an address the other computer can reach, not `127.0.0.1`
3. If they are not, use the `iroh:` share code
4. If the computer has several adapters, virtual machine NICs, or a Tailscale address, pick the one the other device can actually reach

`127.0.0.1` is only for testing on the sharing computer itself.

## Windows and Linux / macOS together

The two computers can run different systems. These combinations all work:

- Windows shares, Linux or macOS mounts to a folder
- Linux or macOS shares, Windows mounts as a drive letter
- Two computers on the same system can share with each other

Watch file names across systems:

- Linux can have both `Readme.txt` and `README.txt`. A Windows drive is case-insensitive by default, so those names may collide
- Some names that Linux allows, such as names containing `:`, `*`, or `?`, are invalid on Windows
- Paths travel with `/`. A Windows drive may show `M:\docs\a.txt`, while CLI commands still use `docs/a.txt`

Ordinary documents, photos, and archives are usually fine. Problems show up when Linux has names that differ only by case, or when a Windows-invalid name is written into the share.

## Use the CLI without mounting

Listing, downloading, and uploading do not require a mount, WinFsp, or FUSE.

```bash
lount ls "SHARE_CODE"
lount ls "SHARE_CODE" docs
lount stat "SHARE_CODE" docs/notes.txt
lount cat "SHARE_CODE" docs/notes.txt
lount get "SHARE_CODE" docs/notes.txt ./notes.txt
lount put "SHARE_CODE" ./notes.txt docs/notes.txt
lount mkdir "SHARE_CODE" docs/archive
lount mv "SHARE_CODE" docs/notes.txt docs/archive/notes.txt
```

Remote paths are relative to the shared folder. Do not pass `C:\...` or `/home/...`.

## Delete and trash

Deleted items are moved into `.lount-trash` inside the shared folder. That directory is hidden from clients.

Deleting from a mounted drive also goes to the trash on the sharing computer.

```bash
lount trash "SHARE_CODE"
lount restore "SHARE_CODE" TRASH_ID
lount empty-trash "SHARE_CODE"
```

Restore refuses to overwrite a file that already exists at the original path. Emptying the trash cannot be undone.

The desktop app cannot manage trash yet. Download the CLI binary and run the commands above, or look in `.lount-trash` on the sharing computer.

## Try it on one computer

1. Create a test folder with a text file
2. Start sharing and copy the LAN share code that begins with `127.0.0.1`
3. In another terminal, run `lount ls "SHARE_CODE"`, or paste the share code into the same desktop window and mount it

Use `127.0.0.1` only for this local test. Do not send that address to another device.

## Stop, unmount, and quit

| Goal | Desktop app | CLI |
| --- | --- | --- |
| See who is connected | The **Connected** list on the share card, including direct or relay | The share terminal refreshes the list; you can also type `sessions` |
| See the current route | After mounting, look at **Current route** | The mount terminal prints it, and prints again if the route changes |
| Disconnect one device | Click **Disconnect** next to that device | Type `kick <id>` |
| Stop sharing | Click **Stop sharing**, or use the tray menu; confirm if devices are connected | Press `Ctrl+C` in the share terminal |
| Unmount | Click **Unmount**, or use the tray menu | Press `Ctrl+C` in the mount terminal |
| Close the window only | Sharing and mounting continue | Not applicable |
| Quit completely | Choose **Quit** in the tray | Stop sharing and unmount first |

If the sharing side stops first, open files on the other computer will start failing. Ask the other side to unmount before you stop sharing.

## Security

### How permissions work

After sharing starts, a device without the share code cannot get in.

Before sharing starts, choose the access for the other side:

- **Can edit**: anyone with the share code can open, edit, create, rename, and delete files, and restore or empty the trash
- **Read only**: the other side can open and view files, but cannot change, create, rename, or delete them, or restore or empty the trash

There are no accounts. The same share code can be used by more than one person at the same time.

The other person can see only the folder you chose, not anything outside it. The trash does not appear in the ordinary file list.

Files are read and written with the permissions of the user logged in on the sharing computer. A file that computer cannot open also cannot be opened remotely.

You can disconnect the current visit, but anyone who still has the share code can connect again. To cut off access completely, stop sharing. After you start sharing again, send the new share code.

### Is transfer encrypted

Files are encrypted while they travel between devices. A share code sent through chat or email is plain text, so send it only to people you trust.

A same-network share code also checks that you reached the computer that created it. An incomplete copy, or a share that was started again, will not connect.

When the devices are on different networks, the connection may pass through a relay. The relay cannot read the files, but it may see that a connection happened.

Files on disk stay as they are. Lount encrypts the transfer. It does not add another password to the shared folder.

Do not post share codes publicly. Stop sharing when finished. Share only folders you are willing to let the other person read and change. Do not share a whole disk, home directory, or system folder.

## Current limits

- One shared folder at a time; the desktop app mounts one location at a time
- No accounts. Whether files can be changed depends on the access chosen at sharing time (Read only or Can edit)
- Only one device should edit a file at a time. If another device tries to change it, the file is reported as in use. Wait until the other device closes the file, then save
- If the sharing computer changes a file while a remote device is writing it, later remote saves fail so the local edit is not overwritten
- If a command-line upload or phone write-back finds that the original file has changed, the local content is saved as `name (conflict).ext`
- Access stops if the sharing computer sleeps, goes offline, or quits Lount
- Different networks need internet access. If an office network blocks the connection, it may be slow or fail
- The desktop app cannot manage trash yet

## Troubleshooting

**The other computer cannot connect**

- Confirm Lount is still sharing and the computer is awake
- Confirm the share code was copied in full
- On a LAN, try the address the other computer can reach and check the firewall
- On different networks, confirm both sides can reach the internet. If an office network blocks the connection, try the same-network share code or another network
- Both sides need the same Lount version

**Windows cannot mount a drive letter**

- Confirm WinFsp is installed
- Pick a free drive letter
- If Explorer hangs, end Lount, open it again, and unmount

**Linux / macOS cannot mount**

- On Linux, confirm FUSE is installed and `/dev/fuse` exists
- On macOS, confirm macFUSE is installed and the system extension is allowed
- Use an empty folder that the current user can write to

**Certificate fingerprint mismatch**

The same-network share code was copied incompletely, or sharing was started again. Copy the latest share code.

**Invalid share code**

The share code is wrong, or sharing was stopped and started again. Ask for a new share code.

**The file is being edited on another device**

Another device already has the file open and is changing it. Wait until that device closes it, then save again. If the other device disconnected, wait briefly and try again. A failed command-line upload or phone write-back may also save the local content as a `(conflict)` copy.

**Mounted files open slowly**

When the devices are on different networks and a direct connection fails, files travel through a relay and large files are slower. Check the current route on the mount side or the share list. If it says **Relay**, the direct path has not come up yet. Prefer the same-network share code when both devices are on the same network.

**Antivirus or SmartScreen blocks the app**

Current packages are unsigned. After you confirm the download came from a release page you trust, choose to run it anyway.

**The CLI is in English and I want Chinese**

```bash
# Windows PowerShell
$env:LOUNT_LANG = "zh-CN"

# Linux / macOS
export LOUNT_LANG=zh-CN
```

In the desktop app, switch language with the top-right buttons.

## Command summary

| Command | Meaning |
| --- | --- |
| `lount share <dir>` | Share a folder and print share codes |
| `lount share <dir> --port 17420` | Choose the LAN port |
| `lount share <dir> --read-only` | Share read only, so the other side can view but not change files |
| `lount share <dir> --token-file <file>` | Read a fixed share-code token from a file (used for service mode) |
| `lount service install <dir>` | Install and start a resident sharing service (Linux systemd) |
| `lount service status` / `uninstall` | Show / stop and remove the sharing service |
| `lount service sessions` / `kick <id>` | List connected devices / disconnect one on the background service |
| `lount service invites` | Show share codes of the background service (grouped by interface) |
| `lount mount <share code> [location]` | Mount as a drive letter on Windows, or a folder on Linux / macOS |
| `lount ls <share code> [path]` | List a directory |
| `lount stat <share code> <path>` | Show file information |
| `lount cat <share code> <path>` | Print file contents |
| `lount get <share code> <remote> [local]` | Download a file |
| `lount put <share code> <local> [remote]` | Upload and overwrite a remote file |
| `lount mkdir <share code> <path>` | Create a directory |
| `lount mv <share code> <from> <to>` | Rename or move |
| `lount rm <share code> <path>` | Move a path to the share trash |
| `lount trash <share code>` | List the trash |
| `lount restore <share code> <id>` | Restore one trash item |
| `lount empty-trash <share code>` | Empty the trash |
| `lount update` | Check whether a new version is available |
| `lount --help` | Show help |

Share code arguments can be omitted when `LOUNT_INVITE` is set.
