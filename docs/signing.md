# Signing, notarization and updates

Crossfeed ships unsigned from CI until you add your own certificates. This file
lists the steps, in order.

## 1. Generate an updater key

The auto-updater signs its manifests, so updates can only come from you:

```sh
cd app
npm run tauri signer generate -- -w ~/.crates.io/crossfeed.key
# prints a public key; put it in src-tauri/tauri.conf.json → plugins.updater.pubkey
```

Keep `crossfeed.key` private and out of git.

## 2. macOS (Apple Developer account)

1. Create a Developer ID Application certificate and an Installer certificate
   in the Apple Developer portal.
2. Store the private keys in Keychain, or export as `.p12` for CI.
3. In CI secrets set:
   - `APPLE_CERTIFICATE` and `APPLE_CERTIFICATE_PASSWORD` (Developer ID .p12)
   - `APPLE_ID`, `APPLE_PASSWORD` (app-specific password), `APPLE_TEAM_ID`
4. Set `bundle.macOS.signingIdentity` in `tauri.conf.json` to your signing
   identity (e.g. `"Developer ID Application: Your Name (TEAMID)"`).
5. Notarization runs automatically in `tauri build` when the env vars above
   are present.

## 3. Windows

1. Buy an EV or OV code-signing certificate, export the `.pfx`.
2. CI secret: `WINDOWS_CERTIFICATE` (base64) and `WINDOWS_CERTIFICATE_PASSWORD`.
3. Set `bundle.windows.certificateThumbprint` to the cert's SHA-1 thumbprint.
4. The NSIS installer is then signed and timestamped automatically.

## 4. Turn on updates

1. Set `bundle.createUpdaterArtifacts: true` in `tauri.conf.json`.
2. Commit the generated key and set `plugins.updater.endpoints` to where
   `latest.json` lives (GitHub Releases is a common choice).
3. On each tag push the release workflow builds signed installers and the
   update manifest, and attaches them to the GitHub release.

Until steps 1–4 are done, the app builds unsigned and the "check for updates"
path is inert. The updater plugin is wired in but `pubkey` is empty.

## Local release builds on macOS

A rustc + Xcode 27 (beta) issue corrupts release-mode proc-macro dylibs
("mis-aligned LINKEDIT string pool"). `npx tauri dev` is unaffected; CI uses
stable Xcode and is unaffected. If you build a release locally, the classic
linker avoids it (already set for plain `cargo` builds in `.cargo/config.toml`):

```sh
RUSTFLAGS="-Clink-arg=-Wl,-ld_classic" npx tauri build
```
