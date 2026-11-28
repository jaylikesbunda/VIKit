# VIKit Launcher

A small, title-neutral Windows desktop launcher for `victory.exe`, built with Tauri v2, Rust, React, TypeScript, and Tailwind CSS.

The interface is intentionally quiet: no store, news, social feed, friends list, or telemetry. It focuses on adding games, preparing shader/pipeline caches, launching games, and keeping cache jobs understandable.

## Layout

```text
+--------+-------------------------------------------------------------+
| Home   | search titles...                         [job status pill] |
| Library|-------------------------------------------------------------|
| Downl. | Home: continue hero + recently added                       |
| Settin | Library: compact game list + selected game detail/hero      |
|        | Downloads: queue, progress, speed/ETA, cancel + logs        |
|        | Settings: binary/cache/profile/rendering/default overrides  |
+--------+-------------------------------------------------------------+
```

When no cover or hero image is configured, artwork is generated locally as a deterministic gradient with a monogram. Clicking the artwork in the Library detail view lets the user choose a local image; it is copied into the launcher's application data directory.

## Features

- Add one executable or scan a folder for likely game executables.
- Per-game prepared-state tracking for shader translation, used-pipeline warm-up, and full warm-up.
- Primary action transitions: locate/install, prepare, resume/pause preparation, play, stop.
- Live process output with ANSI escape sequences stripped, progress parsing, cache-safe pause/cancel, and per-job log drawers.
- Global and per-game overrides for console profile, resolution, FPS cap, ray tracing, DLSS mode, frame generation, and advanced environment variables.
- Windows hardware detection for RAM, display adapter VRAM, GPU vendor, and automatic Series S / Series X profile selection.
- Persistent launcher configuration in the current user's application data directory.
- No hardcoded game titles, proprietary paths, game assets, or publisher-specific references.

## Local development

Requirements:

- Windows 10/11
- Node.js 22 or newer
- Rust stable 1.90 or newer
- Microsoft WebView2 Runtime (normally preinstalled on current Windows versions)

From this directory:

```powershell
npm ci
npm run dev
```

That starts the Vite UI in a browser with limited preview behavior. To run the real desktop shell:

```powershell
npm run tauri -- dev
```

Useful checks:

```powershell
npm run typecheck
npm run build
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

## Release build

```powershell
npm ci
npm run tauri -- build
```

The NSIS installer is written under `src-tauri/target/release/bundle/nsis/`; the portable executable is written under `src-tauri/target/release/`.

GitHub Actions builds the same artifacts on `windows-latest` using `.github/workflows/build-launcher.yml`. Tags beginning with `v` attach the installer and portable archive to a GitHub release.

## Configuration and cache behavior

The launcher stores its own configuration separately from VIKit. It never requires users to edit scripts or environment variables for normal operation.

A custom cache directory can be selected in Settings. If left blank, VIKit's normal cache resolution is used. The Downloads and Settings pages display cache size and free disk space when available.

Pausing or cancelling shader/pipeline preparation is intentionally implemented as a safe stop of the current `victory.exe` process. Work already written to VIKit's cache remains usable, and resuming starts the same command again so completed cache entries can be skipped.

## Safety boundary

The launcher can prepare caches and start games when the user explicitly clicks Play. It does not include bundled game content, proprietary compatibility data, or telemetry. Game executables and artwork are chosen only by the user.
