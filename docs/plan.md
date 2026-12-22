# Build plan

Spec: docs/design.md

1. `addon.rs`, `stream.rs`: manifest, catalog, meta, stream and subtitle parsing. Check: unit tests, then `examples/check_addons.rs` against every installed addon.
2. `import.rs`, `store.rs`: read Nuvio's local files, keep our own state. Check: counts match the source files.
3. `sync.rs`: sign in, refresh, pull. Check: request-shape tests against a local mock server, and no push call exists.
4. `engine.rs`: Nuvio's torrent engine through its C interface. Check: struct sizes match the header, the library loads and shuts down.
5. `player.rs`: libmpv drawn under Slint. Check: plays a generated test video, seeks, switches tracks.
6. `main.rs`, `ui/`: screens. Check: screenshots of each screen with real data.
7. Compare launch time, memory and scrolling with installed Nuvio.

## Review focus
- An addon that times out or returns HTML must not hold up the others.
- Manifest URLs with a query string or `stremio://` must still work.
- IDs with `:` or `/` must be encoded in resource URLs.
- An expired login must refresh once, then ask for sign-in.
- Closing the window during playback must save the position.
