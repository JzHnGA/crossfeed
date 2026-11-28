# Local release builds (when CI is unavailable)

Verified recipes for producing the release installers on a developer Mac,
used while shipping v0.1.11 with GitHub Actions billing-blocked. CI remains
the normal path (`.github/workflows/release.yml`); this is the fallback.

> **The Windows cross-build below produces a MinGW (gnu) exe that is BROKEN
> in practice**: the app starts to a WebView2 "localhost refused to
> connect" page. Tauri does not support the GNU toolchain on Windows —
> exactly this error is the known symptom — so the exe must never be
> shipped. The macOS recipe is fine. For a Windows installer without CI,
> build on a Windows machine with MSVC (Visual Studio Build Tools +
> rustup), which is the supported path.

## macOS dmg

The Tauri CLI's own cargo invocation trips a toolchain bug on macOS with
Xcode-beta selected (release-mode proc-macro dylibs come out with a
"mis-aligned LINKEDIT string pool" that the OS-beta dyld refuses to load).
Plain cargo is unaffected — so compile with cargo, package with Tauri:

```bash
cd app
npm run build
cd src-tauri && cargo build --release --target aarch64-apple-darwin -p crossfeed-app --features tauri/custom-protocol
cd .. && npx tauri bundle --bundles dmg --target aarch64-apple-darwin
# → target/aarch64-apple-darwin/release/bundle/dmg/Crossfeed_X.Y.Z_aarch64.dmg
```

`--features tauri/custom-protocol` is required: the Tauri CLI normally adds it.
Without it the binary is a dev build that loads `devUrl`
(`http://localhost:1420`) instead of the embedded `dist/`, and the app opens
to a blank black window.

Do NOT add rustflags workarounds to `.cargo/config.toml` to fix the
dyld issue: rustc passes `-C link-arg` values to the linker verbatim, so
`-Wl,…`-prefixed args reach `ld` raw and break every local build. No
linker/flag combination fixes the rejection (tried ld_prime, CLT ld,
zig/LLVM lld, ld_classic, strip, codesign) — it is an Apple-beta bug;
plain-cargo builds dodge it.

If a build ever fails with `error[E0463]: can't find crate for …` on
proc-macro crates, check for **stale corrupt dylibs being reused** before
re-blaming the toolchain:

```bash
python3 - <<'EOF'
import ctypes, glob
for f in glob.glob('target/release/deps/*.dylib'):
    try: ctypes.CDLL(f)
    except OSError as e: print('CORRUPT:', f, str(e).split('(')[1][:40])
EOF
rm -f target/release/deps/*.dylib   # force relink; plain cargo relinks clean
```

## Windows installer

Build on a Windows machine with the MSVC toolchain — the only supported
path. From the repo root, in PowerShell:

```powershell
winget install Rustlang.Rustup
winget install Microsoft.VisualStudio.2022.BuildTools --override "--add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
# reopen the shell so PATH picks up cargo, then:
rustup default stable
cd <repo>\app
npm ci
npm run build
npx tauri build
# → src-tauri\target\release\bundle\nsis\Crossfeed_X.Y.Z_x64-setup.exe
```

Without a Windows machine available, wait for CI (or fix Actions billing)
— cross-compiling from macOS does not yield a working installer.

## Uploading

```bash
gh release create vX.Y.Z --title vX.Y.Z --notes "…" \
  target/aarch64-apple-darwin/release/bundle/dmg/Crossfeed_X.Y.Z_aarch64.dmg
gh release upload vX.Y.Z \
  target/x86_64-pc-windows-gnu/release/bundle/nsis/Crossfeed_X.Y.Z_x64-setup.exe
```

Bump `workspace.package.version` (root `Cargo.toml`), `app/package.json`
and `app/src-tauri/tauri.conf.json` together before tagging so installer
filenames carry the real version (v0.1.10 and earlier all say 0.1.0).
