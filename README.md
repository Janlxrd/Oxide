# Oxide

A native Windows client for [Nuvio](https://github.com/NuvioMedia/NuvioDesktop), written in Rust. It works with your Nuvio account or without one, uses your Stremio addons, and it opens faster than the official desktop app.

Oxide is a fan project. It is not made or supported by the Nuvio team.

## Speed

Three starts of each app on the same PC (i7-7700, GTX 1080, 16 GB):

| | Oxide | Nuvio desktop |
|---|---|---|
| Window shows | 0.3 to 2.7 s | 3.9 to 9.3 s |
| Posters show | 0.8 to 2.8 s | 8.7 to 14.5 s |
| Memory after opening | about 255 MB | 660 to 730 MB |

Oxide has fewer features, which is part of the difference.

## What it does

- Home with Continue Watching and your addon catalogs, search, details, and library
- Reorder, rename and hide the rows on Home, pick the lists for the banner, and set the poster size, shape and corners
- Posters from a service like RPDB, with your own link. Titles it doesn't have keep their usual poster
- Continue Watching as cards, wide cards or posters
- Hide or reorder the sections on a title's page
- A sidebar or a top bar
- A calendar of new episodes for the shows you save or watch, and Windows notifications when an episode is out
- Your Nuvio collections on Home. You can create, edit, reorder and delete them in Settings
- Season posters on series pages, with a switch to a plain list
- Cast photos and pages, trailers, similar titles and the rest of a film series on the details page. Trailers open on YouTube in your browser
- Ratings from Rotten Tomatoes, Metacritic, Letterboxd, Trakt and others on title pages (needs a free MDBList key)
- Shuffle a series, with only unwatched episodes or all of them
- Pages for studios and networks (needs a TMDB key)
- A preview card when you rest the mouse on a poster
- Streams from your Stremio addons, played with mpv, with tags for quality, source, audio and size
- Sort and filter sources by quality, size, language, codec and more, or let Oxide pick one when you press Play
- Torrents through your own TorBox, Real-Debrid or Premiumize account, with a tag on the ones that are ready
- A Sources panel in the player to switch streams while you watch
- Resume, audio and subtitle tracks, and subtitle size
- A next episode card at the credits that starts the same source by itself, and an episodes panel in the player
- Playback speed, zoom and stretch, audio delay, volume boost and night mode
- Subtitle color, weight, outline and its color, background and height
- Chapters, and skip buttons for intros, recaps and outros, with a click or Tab, or skip them automatically. The times come from the chapters, IntroDB, or AniSkip for anime
- Subtitle delay, and automatic sync for addon subtitles. Oxide listens to a few short parts of the video and lines the subtitles up with the speech. You can also pick the line you just heard
- Picture in picture: a small window that stays on top of your other windows
- Play videos in VLC, mpv, MPC, PotPlayer or any other program
- Louder dialogue in surround sound, a choice of decoding on the graphics card or the processor, and how much to load ahead
- Usenet streams from addons, with your own providers, a connection limit and read-ahead
- Downloads to watch offline: right-click a stream and choose Download file. They pause, resume, and pick up where they stopped after a restart, and matching subtitles are saved too
- Right-click menus to add to your library, mark as watched, or start from the beginning
- Seven color themes or a color you pick, and a pure black background
- Close to the tray, start with Windows, and a search box in Settings
- An update bar when a new version is out. It downloads, checks and installs the update
- Import from the Nuvio app on the same PC
- Copy your addons, library, watch positions and watched episodes from Stremio. No Nuvio account needed. If you sign in to Nuvio later, what you have on the PC is added to your account

## What it doesn't do

- Sync covers your addons, collections, Home rows, library, watched marks and progress. The other Home options stay on this PC. You can turn off sending for a profile in Settings. Oxide saves a backup of a profile before it first sends anything. Restoring a backup only puts back what's missing.
- Cast pages, similar titles and film series come from TMDB and need your own TMDB key. Without one you still see the cast, trailers and basic details.
- Collections can use lists from your addons and from TMDB. Lists from TMDB need your own TMDB key, and Trakt lists don't load.
- No Trakt, Simkl, watch parties, or plugins.
- Subtitle sync covers a fixed shift and a different frame rate. It can't fix subtitles made for a different cut.
- Usenet works for streams that come from an addon. Searching your own indexers isn't in yet.
- Torrents are off until you allow them or connect a debrid account. Downloads of torrents always connect directly.
- You can't browse the files that are already in your debrid account.
- Notifications for new episodes come only while Oxide is open or in the tray.
- Downloads run only while Oxide is open or in the tray, and playlist streams (.m3u8, .mpd) can't be downloaded.

Oxide does not host or provide any content. What you see depends on the addons you add.

## Install

Download `Oxide-Setup.exe` from [Releases](https://github.com/janiqwa/Oxide/releases/latest) and run it. It installs for your Windows account only, so it doesn't need admin rights. Oxide asks GitHub for a newer version when it starts and shows an Update button. You can also run the newer setup file yourself.

If you don't want to install anything, download the zip instead, extract it, and run `Oxide.exe`. Keep the DLL files next to it.

The app is not signed, so Windows may show a warning the first time.

Settings and downloads are stored in `%LOCALAPPDATA%\NuvioRs`. Your login is kept in Windows Credential Manager.

## Build

You need Rust and the Visual Studio C++ build tools.

```
cargo build --release
```

Then copy `libmpv-2.dll`, `nuvio_engine.dll` and `nuvio-usenet.exe` from a release next to `target/release/Oxide.exe`. For debug builds and `cargo test`, put them in a `runtime` folder in the project. The tests also need `ffmpeg` on your path.

To build the installer, put the release files in `dist` and compile `installer.iss` with [Inno Setup 6](https://jrsoftware.org/isinfo.php).

## Credits

- [NuvioDesktop](https://github.com/NuvioMedia/NuvioDesktop) (GPL-3.0): the design, icons, and behavior Oxide is ported from, and the torrent engine
- [mpv](https://github.com/mpv-player/mpv): video playback. Releases include libmpv v0.40.0-465-gf6c116491.
- [nuvio-usenet-engine](https://github.com/NuvioMedia/nuvio-usenet-engine) (GPL-3.0): Usenet playback. Releases include its `usenet-desktop-7aa1cabcf859a259` build, with notices in `licenses/usenet`.
- [Silero VAD](https://github.com/snakers4/silero-vad) (MIT): finds speech for subtitle sync
- [Slint](https://github.com/slint-ui/slint): the interface toolkit
- [TVmaze](https://www.tvmaze.com) (CC BY-SA): season posters when no TMDB key is set

Licensed under [GPL-3.0](LICENSE).
