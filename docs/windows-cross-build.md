# Local release builds (when CI is unavailable)

Verified recipes for producing the release installers on a developer Mac,
used to ship v0.1.11 while GitHub Actions was billing-blocked. CI remains
the normal path (`.github/workflows/release.yml`); this is the fallback.

## macOS dmg

The Tauri CLI's own cargo invocation trips a toolchain bug on macOS with
Xcode-beta selected (release-mode proc-macro dylibs come out with a
"mis-aligned LINKEDIT string pool" that the OS-beta dyld refuses to load).
Plain cargo is unaffected — so compile with cargo, package with Tauri:

```bash
cd app
npm run build
cd src-tauri && cargo build --release --target aarch64-apple-darwin -p crossfeed-app
cd .. && npx tauri bundle --bundles dmg --target aarch64-apple-darwin
# → target/aarch64-apple-darwin/release/bundle/dmg/Crossfeed_X.Y.Z_aarch64.dmg
```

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

## Windows installer (cross from macOS)

Uses the real mingw-w64 toolchain — rustc's GNU link lines are written for
it. (Tried and rejected: cargo-xwin and zig cc — zig's mingw omits the
`_Unwind_*` symbols Rust's panic unwinding needs, and both inject flags
that trip the proc-macro issue above.)

```bash
brew install mingw-w64 makensis
rustup target add x86_64-pc-windows-gnu
cd app
npm run build
cd src-tauri
CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc \
CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
cargo build --release --target x86_64-pc-windows-gnu -p crossfeed-app
cd .. && npx tauri bundle --bundles nsis --target x86_64-pc-windows-gnu
# → target/x86_64-pc-windows-gnu/release/bundle/nsis/Crossfeed_X.Y.Z_x64-setup.exe
```

Notes:

- The result is a **MinGW (gnu runtime) build**, not the MSVC build CI
  produces. Functionally equivalent; if a Windows user reports oddities
  only with this installer, rebuild via CI when available.
- `makensis` from brew is the NSIS compiler Tauri shells out to; it is
  not needed when bundling the dmg.
- Verify the artifacts before uploading:

```bash
file target/x86_64-pc-windows-gnu/release/crossfeed-app.exe   # PE32+ executable (GUI) x86-64
hdiutil attach target/aarch64-apple-darwin/release/bundle/dmg/*.dmg   # mounts
```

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
