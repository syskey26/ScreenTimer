# ScreenTimer

A privacy-friendly, peer-to-peer eye break timer built with [Tauri 2](https://v2.tauri.app/), React 19 and Rust. Devices on the same LAN merge their screen time and rest reminders directly over an encrypted mesh — no cloud, no accounts, no keystroke content ever recorded.

## Build

Requires Node.js 22+, Rust 1.94+, and the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/).

```bash
npm install
npm run tauri:dev      # development
npm run tauri:build    # installers for the current platform
```

CI builds signed Windows (NSIS) and macOS (.app/.dmg) bundles on every push — grab them from the [Actions](../../actions) artifacts. Pushing a `v*` tag publishes a [Release](../../releases) with the installers.

## License

[Apache-2.0](LICENSE)
