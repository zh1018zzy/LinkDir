# SignPath setup

This is the maintainer checklist for free Windows signing through SignPath Foundation.

## Before applying

1. Enable multi-factor authentication on the GitHub account and later on the SignPath account.
2. Keep the public repository, releases, and this documentation up to date:
   - [Code signing policy](code-signing-policy.md)
   - [Privacy policy](privacy.md)
3. Apply at [signpath.org/apply](https://signpath.org/apply).

SignPath Foundation decides whether to accept a project. The publisher shown on Windows will be SignPath Foundation.

## After approval

In SignPath:

1. Install the SignPath GitHub App and give it access to this repository.
2. Add the predefined trusted build system **GitHub.com** and link it to the project.
3. Create two artifact configurations from:
   - [windows-binaries.xml](signpath/windows-binaries.xml), slug `windows-binaries`
   - [windows-installer.xml](signpath/windows-installer.xml), slug `windows-installer`
4. Create a signing policy for releases. Each request needs manual approval.
5. Create an API token that can submit signing requests.

In GitHub repository secrets and variables:

| Name | Where | Purpose |
| --- | --- | --- |
| `SIGNPATH_API_TOKEN` | Secret | Submit signing requests |
| `SIGNPATH_ORGANIZATION_ID` | Secret or variable | SignPath organization ID |
| `SIGNPATH_PROJECT_SLUG` | Variable | Usually `lount` |
| `SIGNPATH_SIGNING_POLICY_SLUG` | Variable | Release signing policy slug |
| `SIGNPATH_BINARIES_ARTIFACT_SLUG` | Variable | Optional, default `windows-binaries` |
| `SIGNPATH_INSTALLER_ARTIFACT_SLUG` | Variable | Optional, default `windows-installer` |

## Release flow

When `SIGNPATH_API_TOKEN` is set, the Windows release job:

1. Builds the desktop app and CLI without creating the installer
2. Submits those two programs to SignPath and waits for approval
3. Packs the signed desktop app into the NSIS installer
4. Submits the installer to SignPath and waits for approval
5. Recreates the Tauri updater `.sig` for the signed installer

A maintainer must approve both signing requests while the Windows job is waiting. Each request waits up to two hours. If SignPath is not configured, the job still builds unsigned Windows packages, or uses `WINDOWS_CERTIFICATE` when that PFX secret is present.
