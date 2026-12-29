# SurfaceCraft on Android

The desktop app (`crates/ui-egui`) on a `NativeActivity`, wgpu on Vulkan or
GLES, with an on-screen touchpad over the viewport and the system's document
pickers for file access. No INTERNET permission and no desktop control
channel: scan fitting stays on the device.

## Build

Needs the Android SDK (platform 36), NDK 29, `cargo-ndk`, and the
`aarch64-linux-android` Rust target:

```sh
rustup target add aarch64-linux-android
cargo install cargo-ndk
cd apps/surfacecraft-android/android
./gradlew assembleDebug            # arm64-v8a, release Rust profile
./gradlew assembleRelease -Psurfacecraft.abis=arm64-v8a,x86_64
```

The APK lands in `app/build/outputs/apk/`. It is signed with the debug key
until the project has a release key. `.github/workflows/android-apk.yml`
does the same on a runner and uploads the APK as an artifact.

## Touchpad

- Left island: drag moves the cursor, tap picks at the cursor. Settling on
  the island (~1 cm for 0.5 s) engages precision mode (slow cursor, ring).
- Right island: drag orbits (or pans, after the pie's PAN), tap fits.
- Plain canvas long-press (~0.45 s) opens the pie: PICK, MULTI (latching
  add-pick), PAN, FIT, REDO, UNDO, IMPORT, ORBIT. Slide and release.
- Macro row: the first three cells are the most recent commands; the rest
  are assignable RE commands (tap opens, long-press cycles the assignment).
- Pinch zooms; one-finger canvas drag orbits and tap picks, as the desktop
  Navigate tool does. Back closes the open tool/picks, else backgrounds.

## Files

Import/open copies the picked document into the app's private `files/imports/`
(the engine reads paths); export/save stages into `files/exports/` and copies
out to the document chosen in the create picker. Nothing reads the shared
Download folder directly, so no storage permission is needed.

## Known limits of this first port

- Heavy fitting/AutoSurface on a phone: import reduction helps, heat and
  memory are the device's; a dense scan can still be slow.
- The precision ring is not yet a zoomed magnifier inset (that needs a
  screenshot texture); the trigger and slow gain are in place.
- The picker accepts any file type; the engine rejects what it cannot read.
- No launcher icon yet (the manifest carries none).
