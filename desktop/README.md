# Eviq Desktop

Eviq Desktop is a Tauri 2 app for macOS, Windows and Linux. It starts the local Eviq core for each
project; it does not install an autostart entry or tray service. The Settings page connects hosted
providers and custom OpenAI-compatible endpoints, selects models and permission modes, and manages
appearance and tools. Provider keys can be stored in the operating system keychain or used for the
current session only. The local option connects to Ollama on `127.0.0.1:11434`; start Ollama and
install the model before connecting.

The app has six themes with light and dark schemes, window-wide zoom, approval and question cards,
and read-only views of team-member conversations. Work for a turn is grouped under an expandable
“Worked for …” line. The Remote settings page pairs an iPhone with the open project using a short-
lived QR code and confirmation digits. The pairing is local-network based; an optional Tailscale
address can be used to reconnect away from that network.

## Build the Linux package

Install the [Tauri Linux prerequisites](https://v2.tauri.app/start/prerequisites/#linux),
Rust, and Node.js 20.19+ or 22.12+. From the repository root:

```sh
cargo build --locked --release
target=$(rustc -vV | sed -n 's/^host: //p')
install -Dm755 target/release/eviq "desktop/src-tauri/binaries/eviq-core-${target}"
cd desktop
npm ci
npm run tauri -- build
```

The Debian package is written to `src-tauri/target/release/bundle/deb/`.

## Browser verification

On Linux and macOS, when the browser recognizes a human-verification page, the
turn pauses and the Live browser panel opens for manual input. The agent does
not solve the challenge or see the Live frames. Set `captcha_timeout_secs` in
your Eviq user config (1–900 seconds; default 120). At timeout, Eviq uses the
alternative source only if it was included in the approved browser action.
