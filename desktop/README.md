# Eviq Desktop

The Linux desktop pairs a Tauri 2 window with the Eviq core. It does not install an
autostart entry or a tray service. Hosted API keys can be kept for the current
session or stored in the OS keychain. The local option connects to Ollama on
`127.0.0.1:11434`; start Ollama and install the model before connecting.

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
