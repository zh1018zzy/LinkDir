# LinkDir User Guide

LinkDir shares a folder from one device. Another computer can mount it as a drive letter or a local folder, and a phone can open it in the app. Files stay on the sharing device and are read on demand. They are not copied over first.

This guide is for everyday use. To build from source, see [README](../README.md).

## What it is for

Use LinkDir when you want to:

- Open a folder that lives on another computer at home or in the office
- Move between Windows and Linux / macOS without copying everything first
- Work with large files without uploading them to a cloud drive

It currently does not:

- Act as a cloud drive, create web share links, or keep a copy in the cloud
- Sync a full copy of the files onto every computer
- Work after the sharing computer sleeps, goes offline, or stops sharing

## Before you start

Install LinkDir on both devices. Sharing alone does not need a mount driver. Mounting a remote folder does.

| System | Share a folder | Mount on this computer | Extra requirement |
| --- | --- | --- | --- |
| Windows | Yes | Mount as a drive letter, such as `M:` | Mounting needs [WinFsp](https://winfsp.dev/). The official installer tries to install it |
| Linux | Yes | Mount to a folder | Mounting needs FUSE, usually the `fuse3` package |
| macOS | Yes | Mount to a folder | Mounting needs [macFUSE](https://macfuse.github.io/) |
| Android | Yes | Browse in the app; no drive letter | Sharing needs all-files access and the sharing notification |

Also note:

- Use the same version on both sides. An older share code may not connect to a newer release
- The desktop app and Android check for a new version after opening. You can install it in the app, or skip that version
- On the same network, allow LinkDir through the firewall on the sharing computer. The Windows installer opens the ports it needs
- On different networks, both sides need internet access. Some office networks block this kind of connection, so it may be slow or fail

Windows and macOS packages are signed when signing certificates are configured. Until then, Windows may show a SmartScreen prompt, and macOS needs the app allowed in Privacy & Security.

## Install

Download the files for your system from [GitHub Releases](https://github.com/zh1018zzy/LinkDir/releases). Each desktop system has both a desktop package and a separate command-line program. The desktop package installs the app only. Listing, restoring, and emptying the trash currently need the command-line program.

| System | Desktop package | CLI binary |
| --- | --- | --- |
| Windows | `LinkDir_<version>_x64-setup.exe` | `linkdir-windows-x86_64.exe` |
| Linux | `LinkDir_<version>_amd64.deb`, `LinkDir-<version>-1.x86_64.rpm`, or `LinkDir_<version>_amd64.AppImage` | `linkdir-linux-x86_64` |
| macOS Apple Silicon | `LinkDir_<version>_aarch64.dmg` | `linkdir-macos-aarch64` |
| macOS Intel | `LinkDir_<version>_x64.dmg` | `linkdir-macos-x86_64` |

`<version>` is the release number, such as `0.1.4`. The same release page also has the Android `LinkDir_<version>_android.apk` and the unsigned iOS `LinkDir.ipa`. Installing the iOS package on a normal iPhone needs Apple developer signing.

- Windows: run the desktop installer. If WinFsp is missing, setup tries to install it silently. You can run the CLI binary as downloaded, or rename it to `linkdir.exe` and put it on PATH
- Linux: install the `.deb` on Debian / Ubuntu, the `.rpm` on Fedora / RHEL / openSUSE, or mark the AppImage / CLI binary executable. Install FUSE before mounting. On Debian / Ubuntu:

```bash
sudo apt-get install fuse3
```

On Fedora / RHEL:

```bash
sudo dnf install fuse3
```

- macOS: open the `.dmg` and move the app to Applications. Install macFUSE before mounting and allow the system extension if prompted. Make the CLI binary executable with `chmod +x`

- Android: download `LinkDir_<version>_android.apk`, allow installs from unknown sources, then open it. If 连盘, LinkDisk, or an older test build is already installed, uninstall it first

Later commands in this guide use `linkdir`. On Windows, if you did not rename the file, replace `linkdir` with `linkdir-windows-x86_64.exe`.

## Updates

The desktop app, Android, and iPhone check GitHub for the latest version after opening. The current version is shown next to the app name, and you can tap Check for updates at the bottom of the window.

- Windows, macOS, and the Linux AppImage: after you confirm, the app downloads, installs, and reopens
- Linux installed from a `.deb` or `.rpm`: the app downloads the matching new package and opens it
- Android: after you confirm, the app downloads the package and hands it to the system installer. The first time, you may need to allow LinkDir to install apps
- iPhone: the app can only open the release page. Install the new package the same way as before
- If a share, mount, or connection is active, the app asks first. Updating disconnects it
- You can choose Later, or Skip this version. A skipped version will not pop up again, but you can still check manually

The command-line program does not replace itself. Run `linkdir update`, then download the new file if a newer version is available.

An installed 0.1.3 build does not check for updates yet. Install the next release once by hand; later versions can update from inside the app.

## Desktop app: two computers

This is the usual path.

### On the sharing computer

1. Open LinkDir and click **Share**
2. Choose the folder to share
3. Choose **Can edit** or **Read only**
4. Click **Start sharing**
5. Copy the share code under **Send this** and send it to the other device

On the same network, open **Other same-network addresses** and pick one the other computer can reach.

When someone connects, the window shows the device name and where it connected from. A file being edited is shown. **Disconnect** drops one device. That device needs to connect again; the same share code still works.

Closing the window does not stop sharing. The app stays in the tray. Stop sharing from the window or the tray menu. If devices are still connected, the app asks for confirmation first. To quit completely, choose **Quit** in the tray.

### On the other computer

1. Open LinkDir and click **Connect**
2. Paste the share code
3. Choose a mount location:
   - Windows: pick a free drive letter
   - Linux / macOS: pick an empty folder
4. Mount it, then open the drive or folder

When finished, close programs that are using those files, then unmount. Do not force-quit the process while a drive is still mounted.

The desktop app can share one folder and mount one location at a time. Stop the current share or unmount before switching.

Use the language menu in the top-right corner to switch between 中文 and English.

## Phone

Android can share a folder on the phone and open a folder shared by someone else. iPhone can only open a folder shared by someone else. The files stay on the sharing device.

### Share from Android

1. Open LinkDir and tap **Share**
2. Allow all-files access when asked
3. Choose the folder, pick whether the other device can edit, then tap **Start sharing**
4. Copy the share code and send it

While sharing, the notification shade shows that LinkDir is sharing. Do not force-stop the app, or the other side will disconnect. Tap **Stop sharing** when you are done.

Share an ordinary folder on internal storage. Do not share the whole phone storage.

### Open a shared folder

1. The other side starts sharing and copies the share code
2. Open LinkDir on the phone. On Android, tap **Connect**. On iPhone, the open page is already shown
3. Paste the share code and tap **Connect**
4. Open folders and files from the list
5. You can also find LinkDir in the system Files app

Keep the sharing device awake and keep LinkDir sharing. Tap **Disconnect** on the phone when you are done.

## Command line: two computers

Download the CLI binary for your system first, as described in Install.

On the sharing computer:

```bash
linkdir share ./demo-share
```

Leave that process running. The terminal refreshes the device list when someone connects or leaves. Type `sessions` to print it again, or `kick <id>` to disconnect one device. Press `Ctrl+C` to stop sharing.

On the other computer, check the connection first:

```bash
linkdir ls "INVITE"
```

Then mount:

```bash
# Windows
linkdir mount "INVITE" M:

# Linux / macOS
mkdir -p ~/mnt/linkdir
linkdir mount "INVITE" ~/mnt/linkdir
```

Press `Ctrl+C` to unmount.

Share codes are long. You can store one in the environment:

```bash
# Windows PowerShell
$env:LINKDIR_INVITE = "INVITE"

# Linux / macOS
export LINKDIR_INVITE="INVITE"
```

Then run:

```bash
linkdir ls
linkdir mount
```

## Which share code to use

A share usually prints two kinds of share code.

**Cross-network share code**, starting with `iroh:`:

```text
iroh:...
```

Use this when the devices are not on the same network. LinkDir tries a direct connection first, then a relay. The relay cannot read the files. After mounting, both the share list and the mount side show whether the current route is direct or relayed, plus latency. The route may start on a relay and switch to direct after hole punching succeeds.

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
linkdir ls "INVITE"
linkdir ls "INVITE" docs
linkdir stat "INVITE" docs/notes.txt
linkdir cat "INVITE" docs/notes.txt
linkdir get "INVITE" docs/notes.txt ./notes.txt
linkdir put "INVITE" ./notes.txt docs/notes.txt
linkdir mkdir "INVITE" docs/archive
linkdir mv "INVITE" docs/notes.txt docs/archive/notes.txt
```

Remote paths are relative to the shared folder. Do not pass `C:\...` or `/home/...`.

## Delete and trash

Deleted items are moved into `.linkdir-trash` inside the shared folder. That directory is hidden from clients.

Deleting from a mounted drive also goes to the trash on the sharing computer.

```bash
linkdir trash "INVITE"
linkdir restore "INVITE" TRASH_ID
linkdir empty-trash "INVITE"
```

Restore refuses to overwrite a file that already exists at the original path. Emptying the trash cannot be undone.

The desktop app cannot manage trash yet. Download the CLI binary and run the commands above, or look in `.linkdir-trash` on the sharing computer.

## Try it on one computer

1. Create a test folder with a text file
2. Start sharing and copy the LAN share code that begins with `127.0.0.1`
3. In another terminal, run `linkdir ls "SHARE_CODE"`, or paste the share code into the same desktop window and mount it

Use `127.0.0.1` only for this local test. Do not send that address to another device.

## Stop, unmount, and quit

| Goal | Desktop app | CLI |
| --- | --- | --- |
| See who is connected | The **Connected** list on the share card, including direct or relay | The share terminal refreshes the list; you can also type `sessions` |
| See the current route | After mounting, look at **Current route** | The mount terminal prints it, and prints again if the route changes |
| Disconnect one device | Click **Disconnect** next to that device | Type `kick <id>` |
| Stop sharing | Click **Stop sharing**, or use the tray menu; confirm if devices are connected. The tray item is disabled when nothing is shared | Press `Ctrl+C` in the share terminal |
| Unmount | Click **Unmount**, or use the tray menu. The tray item is disabled when nothing is mounted | Press `Ctrl+C` in the mount terminal |
| Close the window only | Sharing and mounting continue | Not applicable |
| Quit completely | Choose **Quit** in the tray | Stop sharing and unmount first |

If the sharing side stops first, open files on the other computer will start failing. Ask the other side to unmount before you stop sharing.

## Security

### How permissions work

After sharing starts, a device without the share code cannot get in.

When you start sharing, choose whether the other device can edit. A writable share code lets them open, edit, create, rename, delete, and restore or empty the trash. A read-only share code lets them list and open files only. There are no accounts. The same share code can be used by more than one person at the same time.

The other person can see only the folder you chose, not anything outside it. The trash does not appear in the ordinary file list.

Files are read and written with the permissions of the user logged in on the sharing computer. A file that computer cannot open also cannot be opened remotely.

You can disconnect the current visit, but anyone who still has the share code can connect again. To cut off access completely, stop sharing. After you start sharing again, send the new share code.

### Is transfer encrypted

Files are encrypted while they travel between devices. A share code sent through chat or email is plain text, so send it only to people you trust.

A same-network share code also checks that you reached the computer that created it. An incomplete copy, or a share that was started again, will not connect.

When the devices are on different networks, the connection may pass through a relay. The relay cannot read the files, but it may see that a connection happened.

Files on disk stay as they are. LinkDir encrypts the transfer. It does not add another password to the shared folder.

Do not post share codes publicly. Stop sharing when finished. Share only folders you are willing to let the other person read and change. Do not share a whole disk, home directory, or system folder.

## Current limits

- One shared folder at a time; the desktop app mounts one location at a time
- No accounts. Access means “has the share code”. Choose read-only or edit when you start sharing
- A short network drop is retried automatically. If the sharing computer sleeps, goes offline, or quits LinkDir, access still stops
- Only one device should edit a file at a time. If another device tries to change it, the file is reported as in use. Wait until the other device closes the file, then save
- If the sharing computer changes a file while a remote device is writing it, later remote saves fail so the local edit is not overwritten
- If a command-line upload or phone write-back finds that the original file has changed, the local content is saved as `name (conflict).ext`
- Access stops if the sharing computer sleeps, goes offline, or quits LinkDir. A brief drop on the visiting side is retried
- Different networks need internet access. If an office network blocks the connection, it may be slow or fail
- The desktop app cannot manage trash yet

## Troubleshooting

**The other computer cannot connect**

- Confirm LinkDir is still sharing and the computer is awake
- Confirm the share code was copied in full
- On a LAN, try the address the other computer can reach and check the firewall
- On different networks, confirm both sides can reach the internet. If an office network blocks the connection, try the same-network share code or another network
- Both sides need the same LinkDir version

**Windows cannot mount a drive letter**

- Confirm WinFsp is installed
- Pick a free drive letter
- If Explorer hangs, end LinkDir, open it again, and unmount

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

If this build is unsigned, Windows may say the publisher is unknown. After you confirm the download came from a release page you trust, choose to run it anyway.

**The CLI is in English and I want Chinese**

```bash
# Windows PowerShell
$env:LINKDIR_LANG = "zh-CN"

# Linux / macOS
export LINKDIR_LANG=zh-CN
```

In the desktop app, switch language from the top-right menu.

## Command summary

| Command | Meaning |
| --- | --- |
| `linkdir share <dir>` | Share a folder and print share codes |
| `linkdir share <dir> --read-only` | Share a folder as read only |
| `linkdir share <dir> --port 17420` | Choose the LAN port |
| `linkdir mount <share code> [location]` | Mount as a drive letter on Windows, or a folder on Linux / macOS |
| `linkdir ls <share code> [path]` | List a directory |
| `linkdir stat <share code> <path>` | Show file information |
| `linkdir cat <share code> <path>` | Print file contents |
| `linkdir get <share code> <remote> [local]` | Download a file |
| `linkdir put <share code> <local> [remote]` | Upload and overwrite a remote file |
| `linkdir mkdir <share code> <path>` | Create a directory |
| `linkdir mv <share code> <from> <to>` | Rename or move |
| `linkdir rm <share code> <path>` | Move a path to the share trash |
| `linkdir trash <share code>` | List the trash |
| `linkdir restore <share code> <id>` | Restore one trash item |
| `linkdir empty-trash <share code>` | Empty the trash |
| `linkdir update` | Check whether a new version is available |
| `linkdir --help` | Show help |

Share-code arguments can be omitted when `LINKDIR_INVITE` is set.
