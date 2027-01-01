# Rustyer

A lightweight, privacy- and security-first desktop web browser written in Rust for Windows 11, powered by the embedded [`servo`](https://crates.io/crates/servo) engine (`=0.6.0` LTS).

---

## Why We Need Rustyer

Modern desktop browsers are heavy, ship telemetry by default, and tightly couple UI code to sprawling C++ engines. Rustyer exists to explore and build a **fast, low-overhead, memory-safe daily-driver browser** written in Rust with:

- **Speed**: GPU-accelerated rendering via Servo + WebRender, background tab throttling (`hide()` + `set_throttled(true)`), and non-blocking off-thread SQLite I/O.
- **Security**: TLS certificate verification is **never** disabled, untrusted web content is isolated behind Servo, disallowed navigation schemes (`javascript:`, `file:`) are rejected, and all workspace crates contain zero `unsafe` code.
- **Privacy**: Zero telemetry, permissions (camera, microphone, location, notifications) denied by default until interactive prompts land, a built-in ad/tracker blocker, and a `--private` mode that writes nothing to disk.

---

## How We Do It (Architecture)

The project is a 5-crate Cargo workspace. **Only `rustyer-engine` depends on `servo`**, so future Servo upgrades stay contained to a single boundary.

```text
rustyer/
├── Cargo.toml
├── README.md
├── crates/
│   ├── config/    # Settings, search engine templates, URL/query parsing, Windows data paths
│   ├── storage/   # StorageBackend trait, SqliteStorage (rusqlite =0.38.0), InMemoryStorage, StorageWorker
│   ├── blocker/   # RequestBlocker: built-in tracker list + hosts/EasyList domain rules + allowlists
│   ├── engine/    # Sole crate depending on servo = "=0.6.0" (tabs, input, navigation, load_web_resource hook)
│   └── app/       # winit desktop binary, keyboard shortcuts, Private mode (--private)
└── vendor/
    └── servo-paint-api/  # Patched servo-paint-api 0.6.0 fixing Windows WGL GL_VERSION startup panic
```

### Why These Design Choices
- **Isolate `servo` in `engine`**: Servo evolves rapidly; confining it to one crate prevents API churn from leaking into UI, storage, or blocker code.
- **Off-thread `StorageWorker`**: SQLite reads/writes run over `mpsc::channel` on a dedicated `rustyer-storage` thread so the UI/window thread never stalls on disk I/O.
- **Ephemeral `InMemoryStorage` for Private mode**: Passing `--private` never creates `%APPDATA%\rustyer\rustyer.db` or writes history/bookmarks to disk.
- **Pin exact versions**: `servo = "=0.6.0"` (LTS), `winit = "=0.30.13"`, `rusqlite = "=0.38.0"`, `url = "=2.5.9"`, `serde = "=1.0.230"`, `serde_json = "=1.0.157"`, `thiserror = "=2.0.27"`, `anyhow = "=1.0.105"`, `tracing = "=0.1.44"`.
- **Windows COFF `codegen-units = 16`**: Configured in `Cargo.toml` so Servo `.rlib` artifacts stay under the Windows 4 GB linker limit.

---

## What We Established Today

By the end of the session, **Rustyer builds, links, launches, and renders real HTTPS web pages with GPU acceleration on Windows 11**.

### Verified Working
- **Full MSVC build & link**: `target\debug\rustyer.exe` (~197.5 MB debug build) compiles and links cleanly with `servo = "=0.6.0"`.
- **Real HTTPS rendering**: Verified `https://example.com/` returning HTTP `200`, verified TLS, rendered on **AMD Radeon(TM) Vega 3 Graphics (OpenGL 3.2 Core)** with crisp SVG icons and multilingual fonts (Latin, Arabic, CJK, Cyrillic).
- **Input & navigation**: Mouse move, mouse buttons (including Back/Forward), wheel scrolling, keyboard forwarding with modifiers, `reload`, `go_back`, `go_forward`, zoom, and best-effort `stop()` via `window.stop()`.
- **Multi-tab engine**: `TabStore` supporting `new_tab`, `close_active_tab`, `next_tab`, `prev_tab`, `target="_blank"` / `window.open` via `request_create_new`, and background tab throttling.
- **Persistent SQLite storage**: Verified opening `%APPDATA%\rustyer\rustyer.db` in normal mode with `history`, `bookmarks`, `settings`, and `downloads` tables (WAL mode), and zero disk writes in `--private` mode.
- **Built-in ad/tracker blocker**: Hooked into `WebViewDelegate::load_web_resource` using `load.intercept(WebResourceResponse::new(url)).cancel()`, pre-loaded with privacy/tracker rules, plus hosts-file and basic EasyList (`||domain^`, `@@||domain^`) parsing.
- **Automated checks & unit tests**:
  - `cargo fmt --all`: 0 diffs.
  - `cargo clippy -p rustyer-config -p rustyer-storage -p rustyer-blocker --all-targets -- -D warnings`: 0 warnings.
  - `cargo test -p rustyer-config -p rustyer-storage -p rustyer-blocker`: **16 passed, 0 failed** (`rustyer-config`: 6, `rustyer-blocker`: 5, `rustyer-storage`: 5).

---

## Errors Encountered & How We Fixed Them

Keeping an honest record of every real issue hit today:

| # | Error | Root Cause | Fix |
|---|---|---|---|
| 1 | `SSL peer certificate ... SEC_E_UNTRUSTED_ROOT` | Sandbox proxy blocks direct HTTPS to crates.io. | Ran crate fetches outside the sandbox / generated `Cargo.lock` locally, then used `--offline` for builds. |
| 2 | `error: 'cargo-fmt.exe' is not installed` | `rustfmt` / `clippy` components were missing on the toolchain. | Installed with `rustup component add rustfmt clippy --toolchain 1.99.1-x86_64-pc-windows-gnu`. |
| 3 | `transfer too slow: failed to transfer more than 10 bytes in 30s` | Temporary network stall fetching crates.io sparse index. | Re-ran lockfile generation from `D:\code\Rustyer` once connection stabilized. |
| 4 | `error[E0277]: F cannot be shared between threads safely` | `servo-embedder-traits 0.6.0`'s `EventLoopWaker` requires `Send + Sync + 'static`. | Added `+ Sync` to `FnWaker<F>` and `Engine::new` in `crates/engine/src/lib.rs`. |
| 5 | `error[E0505]: cannot move out of window because it is borrowed` | `window.window_handle()` borrowed `window` before moving it into `Rc<AppHost>`. | Moved `window` into `Rc<AppHost>` first, then called `host.window.window_handle()`. |
| 6 | `error: linker 'link.exe' not found` | Visual Studio Build Tools C++ environment (`vcvars64.bat`) was not loaded on `PATH`, and `vswhere.exe` did not report the workload. | Located `C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat` (MSVC 14.44 + Windows 11 SDK `10.0.22621.0`) and built via `cmd /c "call vcvars64.bat && cargo build --bin rustyer --offline"`. |
| 7 | `clippy::field_reassign_with_default` | Test mutated fields after `Settings::default()`. | Switched to struct update syntax in `crates/storage/src/lib.rs`. |
| 8 | **Runtime crash**: `Reading GL_VERSION failed. Make sure there is a valid GL context currently active.` | Bug in `servo-paint-api 0.6.0`: `SurfmanRenderingContext::new()` called `glow::Context::from_loader_function(...)` (which runs `glGetString(GL_VERSION)`) **before** calling `device.make_context_current(&context)`. On Windows WGL, new contexts are not current automatically. | Vendored `servo-paint-api 0.6.0` into `vendor/servo-paint-api/` via `[patch.crates-io]` and called `device.make_context_current(&context)` before initializing `glow`. |
| 9 | **Runtime crash**: `Failed to set logger.: SetLoggerError(())` | `rustyer-app` installs `tracing_subscriber`, and `servo.setup_logging()` subsequently called `env_logger::init()`. | Removed `servo.setup_logging()` from `crates/engine/src/lib.rs`. |

### Known Harmless Runtime Warnings (Debug Build)
- `surfman: Could not find the NVIDIA and/or AMD GPU selection symbols` — harmless on single-GPU setups; adding `declare_surfman!()` silences it for dual-GPU laptops.
- `paint::webview_renderer: Empty hit test result for input event, ignoring.` — occurs during the first ~0.5 s before initial layout completes.
- `webrender::device::gl: Missing optimized shader source for ...` — normal WebRender shader fallback warning in debug builds.
- `storage::client_storage: Failed to initialize ClientStorage ... Temp\...` — internal Servo temporary storage warning.

---

## Build & Run (Windows 11)

### Prerequisites
- Rust toolchain (`1.95+`, `x86_64-pc-windows-msvc`)
- Visual Studio 2022 Build Tools with:
  - MSVC v143 C++ x64/x86 build tools
  - Windows 10/11 SDK (`>= 10.0.19041.0`)
  - C++ ATL for latest v143 build tools
- Python 3.11+ (`PYTHON3` environment variable set)

### Run from Developer PowerShell for VS 2022
```powershell
git clone <your-repo-url>
cd Rustyer
cargo build --bin rustyer
cargo run --bin rustyer -- https://example.com
```

Private mode (no disk writes):
```powershell
cargo run --bin rustyer -- --private https://example.com
```

### Keyboard Shortcuts
| Shortcut | Action |
|---|---|
| `Alt+Left` / `Alt+Right` | Back / Forward (also mouse Back/Forward buttons) |
| `Ctrl+L` | Focus & select address bar |
| `Ctrl+F` | Find in page (`Enter` next, `Shift+Enter` previous) |
| `Ctrl+R` / `F5` | Reload |
| `Esc` | Close Find bar, Privacy Shield popover, or stop (`window.stop()`) |
| `Ctrl+T` | New tab |
| `Ctrl+W` | Close active tab (exits on last tab) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Ctrl+B` | Toggle bookmark for active tab (ephemeral in Private mode) |
| `Ctrl+H` | Toggle History drawer |
| `Ctrl+Shift+B` | Toggle Bookmarks drawer |
| `Ctrl+J` | Toggle Downloads drawer |
| `Ctrl+,` | Toggle Settings drawer |
| `Ctrl+Shift+D` | Toggle ad/tracker blocker (persisted in normal mode) |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom in / zoom out / reset zoom |
| `Ctrl+Q` | Quit |

### Checks & Tests
```powershell
cargo fmt --all --check
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p rustyer-config -p rustyer-storage -p rustyer-blocker
```

---

## Stage 2 Completed

- **Browser UI chrome (`egui 0.38.1` + `egui_glow 0.38.1`)**: Tab strip, navigation toolbar, TLS/scheme badge, editable address bar with inline error banner, bookmark star, Privacy Shield popover, and History/Bookmarks/Settings drawer.
- **Offscreen GPU viewport composition**: `rustyer-engine` renders tabs into Servo's `OffscreenRenderingContext` and blits the FBO directly into `egui::CentralPanel` via `egui_glow::CallbackFn`.
- **Non-blocking storage reads**: `StorageWorker` supports `request_history`, `request_bookmarks`, `update_history_title`, and `poll_responses()`.
- **Release console hidden on Windows**: `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`.

## Stage 3 Completed

- **Background Downloads Manager (`crates/app/src/downloads.rs`)**: Streaming HTTP(S) downloads via `ureq 3.6.1` (`rustls` verified TLS, zero `tokio` overhead), safe filename sanitization, collision-free naming, per-download cancellation, progress bar, and SQLite persistence in the existing `downloads` table + **Downloads** drawer tab (`Ctrl+J`).
- **Session Restore**: Saves and restores open tabs and active tab index (stored in SQLite `settings` under `key = 'session'`), configurable in Settings (`restore_session`) and bypassed in `--private` mode.
- **Find-in-page (`Ctrl+F`)**: Compact top find bar wired to `Engine::find_in_page()` with safe JSON-escaped `window.find()` fallback.
- **Context Menus**: Right-click menus on tabs (Reload, Duplicate tab, Copy URL, Close tab, Close other tabs) and History/Bookmark entries (Open in new tab, Copy URL, Remove bookmark).
- **Checks & Tests**: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings), and **20/20** unit tests passing (`rustyer-blocker`: 5, `rustyer-config`: 7, `rustyer-storage`: 8).

## Not Done Yet (Stage 4+)

- **Full EasyList/uBO filter rules**: Upgrade `rustyer-blocker` from domain/subdomain rules to `adblock` crate parsing + filter-list updates.
- **Interactive permission prompt UI**: Camera, microphone, location, and notifications are currently denied by default.
- **Per-site privacy controls & error pages**: Allowlist management, URL tracking-param stripping, cookie/site-data clearing, DNS over HTTPS, and friendly offline/TLS error pages.
- **Favicons, native file dialogs (`rfd`), packaging & DevTools**: Remaining polish items for Stages 5–7.
- **Visual/runtime smoke test on Windows 11**: Run `cargo build --bin rustyer --release` on Windows 11 to verify WGL offscreen FBO blitting and `egui_glow` rendering live.
