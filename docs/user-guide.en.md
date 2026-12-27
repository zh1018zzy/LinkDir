# LinkDisk User Guide

LinkDisk shares a folder from one computer and mounts it on another as a drive letter or a local folder. Files stay on the sharing computer and are read on demand. They are not copied over first.

This guide is for everyday use. To build from source, see [README](../README.md).

## What it is for

Use LinkDisk when you want to:

- Open a folder that lives on another computer at home or in the office
- Move between Windows and Linux / macOS without copying everything first
- Work with large files without uploading them to a cloud drive

It currently does not:

- Act as a cloud drive, create web share links, or keep a copy in the cloud
- Sync a full copy of the files onto every computer
- Work after the sharing computer sleeps, goes offline, or stops sharing

## Before you start

Install LinkDisk on both devices. Sharing alone does not need a mount driver. Mounting a remote folder does.

| System | Share a folder | Mount on this computer | Extra requirement |
| --- | --- | --- | --- |
| Windows | Yes | Mount as a drive letter, such as `M:` | Mounting needs [WinFsp](https://winfsp.dev/). The official installer tries to install it |
| Linux | Yes | Mount to a folder | Mounting needs FUSE, usually the `fuse3` package |
| macOS | Yes | Mount to a folder | Mounting needs [macFUSE](https://macfuse.github.io/) |

Also note:

- Both sides should run the same generation of LinkDisk. The current protocol version is `7`
- LAN access uses TCP. The sharing computer must allow LinkDisk through the firewall. The Windows installer opens ports `17420-17440`
- Cross-network access uses QUIC over UDP. Both sides need internet access. If the network blocks UDP, the connection may be slow or fail

Current packages are not code-signed for Windows or macOS. Windows may show a SmartScreen prompt. On macOS, allow the app in Privacy & Security.

## Install

Download the files for your system from [GitHub Releases](https://github.com/zh1018zzy/LinkDisk/releases) or the repository Actions page. Each desktop system has both a desktop package and a separate CLI binary. The desktop package installs the graphical app only. Listing, restoring, and emptying the trash currently need the CLI.

| System | Desktop package | CLI binary |
| --- | --- | --- |
| Windows | `LinkDisk_<version>_x64-setup.exe` | `linkdisk-windows-x86_64.exe` |
| Linux | `LinkDisk_<version>_amd64.deb` or `LinkDisk_<version>_amd64.AppImage` | `linkdisk-linux-x86_64` |
| macOS Apple Silicon | `LinkDisk_<version>_aarch64.dmg` | `linkdisk-macos-aarch64` |
| macOS Intel | `LinkDisk_<version>_x64.dmg` | `linkdisk-macos-x86_64` |

`<version>` is the release number, such as `0.1.0`. The same release page also has the Android `LinkDisk_<version>_android.apk` and the unsigned iOS `LinkDisk.ipa`. Installing the iOS package on a normal iPhone needs Apple developer signing.

- Windows: run the desktop installer. If WinFsp is missing, setup tries to install it silently. You can run the CLI binary as downloaded, or rename it to `linkdisk.exe` and put it on PATH
- Linux: install the `.deb`, or mark the AppImage / CLI binary executable. Install FUSE before mounting, for example on Debian / Ubuntu:

```bash
sudo apt-get install fuse3
```

- macOS: open the `.dmg` and move the app to Applications. Install macFUSE before mounting and allow the system extension if prompted. Make the CLI binary executable with `chmod +x`

- Android: download `LinkDisk_<version>_android.apk`, allow installs from unknown sources, then open it. If a debug APK is already installed, uninstall it first because the release build uses a different signing key

Later commands in this guide use `linkdisk`. On Windows, if you did not rename the file, replace `linkdisk` with `linkdisk-windows-x86_64.exe`.

## Desktop app: two computers

This is the usual path.

### On the sharing computer

1. Open LinkDisk
2. Under **Share a local folder**, choose the folder
3. Click **Start sharing**
4. Copy an invite code and send it to the other device

The first invite is for cross-network use. **Other addresses** contains LAN invites. On the same LAN, pick the address the other computer can actually reach.

After sharing starts, the window lists connected devices: host name, mount / CLI / phone, LAN or WAN, connected time, idle time, and any paths it is writing or locking. **Disconnect** kicks one device. That session must mount or connect again; the same invite still works.

Closing the window does not stop sharing. The app stays in the tray. Stop sharing from the window or the tray menu. If devices are still connected, the app asks for confirmation first. To quit completely, choose **Quit** in the tray.

### On the other computer

1. Open LinkDisk
2. Paste the invite under **Connect to another device**
3. Choose a mount location:
   - Windows: pick a free drive letter
   - Linux / macOS: pick an empty folder
4. Mount it, then open the drive or folder

When finished, close programs that are using those files, then unmount. Do not force-quit the process while a drive is still mounted.

The desktop app can share one folder and mount one location at a time. Stop the current share or unmount before switching.

Use the language menu in the top-right corner to switch between 中文 and English.

## Command line: two computers

Download the CLI binary for your system first, as described in Install.

On the sharing computer:

```bash
linkdisk share ./demo-share
```

Leave that process running. The terminal refreshes the device list when someone connects or leaves. Type `sessions` to print it again, or `kick <id>` to disconnect one device. Press `Ctrl+C` to stop sharing.

On the other computer, check the connection first:

```bash
linkdisk ls "INVITE"
```

Then mount:

```bash
# Windows
linkdisk mount "INVITE" M:

# Linux / macOS
mkdir -p ~/mnt/linkdisk
linkdisk mount "INVITE" ~/mnt/linkdisk
```

Press `Ctrl+C` to unmount.

Invite codes are long. You can store one in the environment:

```bash
# Windows PowerShell
$env:LINKDISK_INVITE = "INVITE"

# Linux / macOS
export LINKDISK_INVITE="INVITE"
```

Then run:

```bash
linkdisk ls
linkdisk mount
```

## Which invite code to use

A share usually prints two kinds of invite.

**Cross-network invite**, starting with `iroh:`:

```text
iroh:endpoint...#token
```

Use this when the devices are not on the same LAN. The connection uses QUIC over UDP. LinkDisk tries a direct connection first, then a relay. The relay only forwards ciphertext and cannot read file contents. QUIC retransmits and keeps order on top of UDP, so file transfer stays reliable.

**LAN invite**:

```text
192.168.1.8:17420#token#fingerprint
```

Use this on the same LAN. It is usually faster. A LAN connection uses TCP, then TLS. The last field is the sharing computer's certificate fingerprint. Copy the whole string.

Suggested order:

1. Check whether both devices are on the same LAN
2. If they are, use a LAN invite with an address the other computer can reach, not `127.0.0.1`
3. If they are not, use the `iroh:` invite
4. If the computer has several adapters, virtual machine NICs, or a Tailscale address, pick the one the other device can actually reach

`127.0.0.1` is only for testing on the sharing computer itself.

## Windows and Linux / macOS together

The protocol does not depend on the operating system. These combinations all work:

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
linkdisk ls "INVITE"
linkdisk ls "INVITE" docs
linkdisk stat "INVITE" docs/notes.txt
linkdisk cat "INVITE" docs/notes.txt
linkdisk get "INVITE" docs/notes.txt ./notes.txt
linkdisk put "INVITE" ./notes.txt docs/notes.txt
linkdisk mkdir "INVITE" docs/archive
linkdisk mv "INVITE" docs/notes.txt docs/archive/notes.txt
```

Remote paths are relative to the shared folder. Do not pass `C:\...` or `/home/...`.

## Delete and trash

Deleted items are moved into `.linkdisk-trash` inside the shared folder. That directory is hidden from clients.

Deleting from a mounted drive also goes to the trash on the sharing computer.

```bash
linkdisk trash "INVITE"
linkdisk restore "INVITE" TRASH_ID
linkdisk empty-trash "INVITE"
```

Restore refuses to overwrite a file that already exists at the original path. Emptying the trash cannot be undone.

The desktop app cannot manage trash yet. Download the CLI binary and run the commands above, or look in `.linkdisk-trash` on the sharing computer.

## Try it on one computer

1. Create a test folder with a text file
2. Start sharing and copy the LAN invite that begins with `127.0.0.1`
3. In another terminal, run `linkdisk ls "INVITE"`, or paste the invite into the same desktop window and mount it

Use `127.0.0.1` only for this local test. Do not send that address to another device.

## Stop, unmount, and quit

| Goal | Desktop app | CLI |
| --- | --- | --- |
| See connected devices | The current-access list on the share card | The share terminal refreshes the list; you can also type `sessions` |
| Disconnect one device | Click **Disconnect** next to that device | Type `kick <id>` |
| Stop sharing | Click **Stop sharing**, or use the tray menu; confirm if devices are connected | Press `Ctrl+C` in the share terminal |
| Unmount | Click **Unmount**, or use the tray menu | Press `Ctrl+C` in the mount terminal |
| Close the window only | Sharing and mounting continue | Not applicable |
| Quit completely | Choose **Quit** in the tray | Stop sharing and unmount first |

If the sharing side stops first, open files on the other computer will start failing. Ask the other side to unmount before you stop sharing.

## Security

### How permissions work

After sharing starts, a device without the invite cannot get in. The connection must present the token from the invite. A wrong token is rejected.

Anyone with the full invite can read and write that one shared folder: list, open, edit, create, rename, move items to trash, and restore or empty the trash. There are no accounts and no read-only mode. The same invite can be used by more than one person at the same time.

Access stays inside the folder you chose. `..`, absolute paths, and symlinks that leave that folder are rejected. The trash directory `.linkdisk-trash` does not appear in ordinary listings and cannot be opened as a normal path.

File operations run as the user currently logged in on the sharing computer. If the operating system denies that user access to a file, the remote side also fails. The remote side does not see the original Windows ACLs or Linux permission bits. When mounted on Linux / macOS, directories appear enterable and files appear readable and writable.

One share currently has one invite. There is no read-only mode. You can disconnect the current session, but anyone who still has the invite can connect again. To cut off access completely, stop sharing. A new share gets a new token and a new LAN certificate by default.

### Is transfer encrypted

After sharing starts, file contents are encrypted between the two computers. LinkDisk first opens an encrypted channel, then sends the token and file data inside it.

LAN connections use TLS. Each share creates a certificate used only for that session. The other computer checks the fingerprint in the invite and disconnects if it does not match.

Cross-network connections use encrypted QUIC. A public relay only forwards ciphertext and cannot read file contents. The relay may still see that a connection happened.

Someone capturing packets on the path usually cannot see file contents or the token. An invite sent through chat or email is plain text, so send it only to people you trust.

Files on disk stay as they are. LinkDisk encrypts the transfer. It does not add another password to files on the sharing computer.

### TCP or UDP

A LAN invite uses TCP. On the same network the computers can usually connect directly. TCP retransmits and keeps order, which suits stable file transfer on a LAN. The firewall needs to allow LinkDisk TCP ports.

A cross-network invite uses QUIC over UDP. QUIC adds encryption, retransmission, and ordering on top of UDP, so file transfer stays reliable. UDP is often easier for a direct connection through a home router. Some company networks block UDP. In that case the connection may be slow or fail; try a LAN invite or another network.

Raw UDP does not guarantee delivery. LinkDisk uses reliable QUIC across networks, and TCP on a LAN.

Do not post invite codes publicly. Stop sharing when finished. Share only folders you are willing to let the other person read and change. Do not share a whole disk, home directory, or system folder.

## Current limits

- One shared folder at a time; the desktop app mounts one location at a time
- No accounts. Access means “has the invite code”
- Only one remote device can write a file at a time. If another device tries to edit it, the file is reported as in use. After the file is closed or the connection times out, another device can write
- If the sharing computer changes a file while a remote device is writing it, later remote writes fail so the local edit is not overwritten
- If a command-line upload or phone write-back finds that the original file has changed, the local content is saved as `name (conflict).ext`
- Linux / macOS mounts forward POSIX range locks and `flock` to the sharing computer. These locks only coordinate programs that also take locks; they do not block unlocked reads or writes. On a Windows drive letter, `LockFile` currently stays local to that mount
- Access stops if the sharing computer sleeps, goes offline, or quits LinkDisk
- Cross-network use needs internet access and UDP. If a company network blocks UDP, the connection may be slow or fail
- Files on disk stay as they are; the transfer is encrypted
- The desktop app cannot manage trash yet

## Troubleshooting

**The other computer cannot connect**

- Confirm LinkDisk is still sharing and the computer is awake
- Confirm the invite was copied in full
- On a LAN, try the address the other computer can reach and check the firewall
- Across networks, confirm both sides can reach the internet. If UDP is blocked, try the LAN invite or another network
- Both sides need the same LinkDisk version

**Windows cannot mount a drive letter**

- Confirm WinFsp is installed
- Pick a free drive letter
- If Explorer hangs, end LinkDisk, open it again, and unmount

**Linux / macOS cannot mount**

- On Linux, confirm FUSE is installed and `/dev/fuse` exists
- On macOS, confirm macFUSE is installed and the system extension is allowed
- Use an empty folder that the current user can write to

**Certificate fingerprint mismatch**

The LAN invite was copied incompletely, or sharing was restarted and the certificate changed. Copy the latest invite.

**Invalid invite**

The token is wrong, or sharing was stopped and started again. Ask for a new invite.

**The file is being edited on another device**

Another device already has the file open for writing. Wait until that device closes it, then save again. If the other device disconnected, wait briefly for the write lease to expire and retry. A failed command-line upload or phone write-back may also save the local content as a `(conflict)` copy.

**Mounted files open slowly**

If a cross-network direct connection fails, traffic goes through a relay and large files are slower. Prefer a LAN invite when both devices are on the same network.

**Antivirus or SmartScreen blocks the app**

Current packages are unsigned. After you confirm the download came from a release page you trust, choose to run it anyway.

**The CLI is in English and I want Chinese**

```bash
# Windows PowerShell
$env:LINKDISK_LANG = "zh-CN"

# Linux / macOS
export LINKDISK_LANG=zh-CN
```

In the desktop app, switch language from the top-right menu.

## Command summary

| Command | Meaning |
| --- | --- |
| `linkdisk share <dir>` | Share a folder and print invite codes |
| `linkdisk share <dir> --port 17420` | Choose the LAN port |
| `linkdisk mount <invite> [location]` | Mount as a drive letter on Windows, or a folder on Linux / macOS |
| `linkdisk ls <invite> [path]` | List a directory |
| `linkdisk stat <invite> <path>` | Show file information |
| `linkdisk cat <invite> <path>` | Print file contents |
| `linkdisk get <invite> <remote> [local]` | Download a file |
| `linkdisk put <invite> <local> [remote]` | Upload and overwrite a remote file |
| `linkdisk mkdir <invite> <path>` | Create a directory |
| `linkdisk mv <invite> <from> <to>` | Rename or move |
| `linkdisk rm <invite> <path>` | Move a path to the share trash |
| `linkdisk trash <invite>` | List the trash |
| `linkdisk restore <invite> <id>` | Restore one trash item |
| `linkdisk empty-trash <invite>` | Empty the trash |
| `linkdisk --help` | Show help |

Invite arguments can be omitted when `LINKDISK_INVITE` is set.
