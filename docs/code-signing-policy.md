# Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

## Team roles

Lount is maintained in [zh1018zzy/Lount](https://github.com/zh1018zzy/Lount).

- Committers and reviewers: [repository owner](https://github.com/zh1018zzy)
- Approvers: [repository owner](https://github.com/zh1018zzy)

Each signing request is approved before a release is published.

## Privacy policy

See [privacy policy](privacy.md).

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

Network use that the user starts or that the product needs in order to work:

- Sharing and opening a folder talks only to the other device, or to a relay when a direct connection cannot be made
- Checking for updates contacts GitHub Releases
- Cross-network connections may use public iroh relays. Relays cannot read file contents

## What gets signed

Windows release builds from this repository:

- `lount-desktop.exe`
- `lount.exe`
- `Lount_<version>_x64-setup.exe`

The bundled official WinFsp installer is redistributed unmodified and is not signed with the Lount certificate.
