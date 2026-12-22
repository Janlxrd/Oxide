# Nuvio for Windows in Rust

Approved 2026-12-22.

## Goal
The Nuvio you already use, with the same account and addons, but quicker to open and scroll. The installed Nuvio is never modified.

## First version
- Home: continue watching, then addon catalog rows. Cached data shows first, then refreshes.
- Search, details with seasons and watched marks, library.
- Streams appear as each addon answers. Direct links play as they are. Raw torrent results use Nuvio's own engine, off until you allow it once.
- mpv player: resume, audio and subtitle tracks, subtitle style, next episode autoplay.
- Account sync pulls profiles, addons, library, progress and watched items. It never writes to the server.
- One-click import from the installed Nuvio's local files.

## Not in the first version
Trakt, Simkl, Usenet, watch parties, downloads, scraper plugins, built-in debrid accounts (debrid addons already return playable links).

## Approaches
- Slint with mpv drawn underneath through OpenGL: native, controls can sit over the video. Picked.
- Tauri: quicker to build, but runs on a web view.
- egui: light, but poster-heavy screens take more work.

## Rules
- Any addon may return broken or partial JSON. One bad item or addon never breaks a screen.
- Addon URLs and tokens are secrets. They never appear in logs or error text.
- The login token lives in Windows Credential Manager.
- GPL-3.0, because behavior is ported from NuvioDesktop.
