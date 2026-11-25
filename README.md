# LotusPrivé

A cross-platform native desktop transparent media overlay player and encrypted card library built with **Rust**, `tao`, and `wry`.

---

## Features

* **Transparent Desktop Overlay (`index.html`)**: Frameless, always-on-top, foot-anchored transparent video player with real-time WebGL chroma keying, drag-to-reposition, click-through lock, and dual-dancer playback.
* **Spatial Media Library (`library.html`)**: Searchable catalog with favorites, categories, star ratings, custom playlists, play queue drawer, and theme/chroma settings.
* **Encrypted `.lotuscard` Container (`lotuscard.rs`)**: AES-256-GCM chunked container format (`1 MiB` streaming chunks decrypted on the fly in memory), HTTP range streaming, embedded preview thumbnails, and a local license keyring vault with revoke/restore support.
* **Cross-Platform Builds**:
  * **macOS** (Universal Binary: Apple Silicon `arm64` + Intel `x86_64`)
  * **Windows** (`x86_64`)
  * **Linux** (`x86_64`, GTK3 + WebKitGTK)

---

## Project Layout

```text
.
├── .github/workflows/release.yml   # Automated CI builds (macOS Universal, Windows x64, Linux x64)
└── LotusPrivé/
    ├── index.html                  # Transparent desktop overlay player
    ├── library.html                # Spatial library, queue, vault & settings UI
    ├── assets/                     # App icons and tray assets
    └── lotus-prive/
        ├── Cargo.toml
        ├── build_app.sh            # macOS Universal .app & .dmg packager
        └── src/
            ├── main.rs             # Window lifecycle, tray, dialogs & CLI
            ├── server.rs           # Token-authenticated local HTTP media/vault server
            ├── lotuscard.rs        # .lotuscard AES-256-GCM pack/decrypt & keyring vault
            ├── transcoder.rs       # On-demand alpha transcoding cache
            ├── video_scanner.rs    # Library media & .lotuscard scanner
            ├── settings.rs         # Persistent settings & atomic writer
            ├── ipc.rs              # Native WebView IPC bridge
            └── tests.rs            # Unit & integration tests
```

---

## Building & Running

### Prerequisites
* [Rust toolchain](https://rustup.rs/) (`stable`)
* `ffmpeg` / `ffprobe` (for transcoding or packing `.lotuscard` containers)
* **Linux only:** `libgtk-3-dev libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf`

### Run Unit Tests
```bash
cd "LotusPrivé/lotus-prive"
cargo test
```

### Build macOS Universal App & DMG
```bash
cd "LotusPrivé/lotus-prive"
./build_app.sh --dmg
```

### Build Windows / Linux Release Binary
```bash
cd "LotusPrivé/lotus-prive"
cargo build --release
```

### Pack a `.lotuscard` File
```bash
cargo run --release -- --pack-card <input-video> <output.lotuscard> [model-name]
```
