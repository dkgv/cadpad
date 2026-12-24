# Drafting a release

The `Draft release` workflow builds the macOS, Windows and Linux packages and creates
an unpublished GitHub Release when you push a stable `vX.Y.Z` tag. The tagged commit must be
reachable from `origin/main`; it does not have to be the latest commit. Tags with
leading zeroes, prerelease suffixes, or build metadata are currently rejected.
Lightweight and annotated tags both work.

1. Bump the version together in `Cargo.toml`, `package.json`,
   `apps/desktop/package.json`, `apps/desktop/src-tauri/tauri.conf.json`, and
   `pyproject.toml`, then merge that commit to `main`.
2. Once CI is green, tag the intended commit and push the tag:

   ```sh
   git fetch origin main
   git tag -a v0.2.0 <commit-on-main> -m "Cadpad 0.2.0"
   git push origin v0.2.0
   ```

3. Wait for every job of `Draft release` to finish. The last one adds `latest.json`;
   without it, installed copies are not offered the release. Open the draft under GitHub Releases,
   review its generated notes and attached `Cadpad-<version>-macos-arm64.dmg`,
   then publish it manually. To install, open the disk image and drag Cadpad
   into Applications.

The workflow uses the built-in `GITHUB_TOKEN` with `contents: write`, and the secrets
below. Push the tag with your own credentials: tags created using
another workflow's `GITHUB_TOKEN` do not trigger this workflow.

Rerunning a tag build replaces assets on an existing draft while preserving its
title and notes. It refuses to modify an already published release. Manual
`workflow_dispatch` runs build the supplied existing tag, apply the same checks,
and upload workflow artifacts only; they do not create a release draft.

## Updates

Publishing the draft is what offers the update. Cadpad asks
`https://api.cadpad.app/v1/updates/latest` shortly after it starts and once a day;
the backend returns the `latest.json` of the newest published release, cached for
five minutes. macOS and Windows then download, verify and install the package.
Linux opens the release page. To withdraw a release, delete it or turn it back into
a draft: Cadpad is then offered the release before it.

## Signing secrets

| Secret | Contents |
|---|---|
| `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD` | Developer ID Application certificate and key as base64 `.p12`, and its password |
| `APPLE_API_KEY_P8`, `APPLE_API_KEY`, `APPLE_API_ISSUER` | App Store Connect team key for notarization, its key ID and issuer ID |
| `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Updater key; its public half is in `tauri.conf.json` |

Never replace the updater key: installed copies only accept packages signed with it.
The Windows installer has no code signing certificate yet, so SmartScreen warns about it.
