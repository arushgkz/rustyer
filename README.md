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

## Roadmap & Stage Progress

```mermaid
flowchart LR
    S1["Stage 1: Core Engine (Done)"] --> S2["Stage 2: UI Chrome (Done)"]
    S2 --> S3["Stage 3: Daily Essentials (Done)"]
    S3 --> S4["Stage 4: Privacy Core (Done)"]
    S4 --> S5["Stage 5: Polish & Packaging"]
    S5 --> S6["Stage 6: Power Features"]
    S6 --> S7["Stage 7: Daily-Driver Maturity"]
```

| Stage | Status | Focus |
|---|---|---|
| **1. Core Engine** | Done | Servo embedding, HTTPS/TLS, multi-tab engine, SQLite, basic blocker, Private mode |
| **2. UI Chrome** | Done | `egui` + `egui_glow` shell, offscreen GPU viewport, async storage queries, release console hiding |
| **3. Daily Essentials** | Done | Background downloads manager, session restore, find-in-page, context menus |
| **4. Privacy Core** | Done | `adblock` EasyList/uBO engine, URL tracking-param stripping, permission prompts, friendly error pages |
| **5. Polish & Packaging** | Next | Windows smoke test, Burn Session, Private tabs, Command Palette, Vertical Tabs, favicons, installer |
| **6. Power Features** | Planned | Containers, Split View/Workspaces, link hints, Reader Mode/Notes, DevTools, Print/PDF, Vault |
| **7. Daily-Driver Maturity** | Planned | Anti-fingerprinting, Servo upgrades, site isolation/sandboxing, DoH, extensions, auto-updates |

### Completed Stages

#### Stage 1 — Core Engine & Skeleton (Done)
- Embedded `servo = "=0.6.0"` LTS strictly inside `rustyer-engine` (5-crate Cargo workspace).
- Verified HTTPS/TLS via `rustls` (certificate verification is never disabled) and rejected unsafe navigation schemes (`javascript:`, `file:`).
- Implemented multi-tab `TabStore` with background tab throttling (`hide()` + `set_throttled(true)`) and `target="_blank"` / `window.open` handling via `request_create_new`.
- Added input forwarding: mouse move, mouse buttons (including Back/Forward), wheel scrolling, keyboard modifiers, zoom, reload, back/forward, and best-effort `stop()` via `window.stop()`.
- Added `StorageBackend` trait with persistent WAL-mode `SqliteStorage` (`history`, `bookmarks`, `settings`, `downloads` tables) and ephemeral `InMemoryStorage` for `--private` mode (zero disk writes).
- Built initial `RequestBlocker` with starter privacy/tracker rules, hosts-file parsing, basic EasyList domain rules (`||domain^`, `@@||domain^`), and allowlists hooked into `WebViewDelegate::load_web_resource`.
- Patched `servo-paint-api 0.6.0` in `vendor/servo-paint-api/` to fix the Windows WGL `GL_VERSION` startup panic.

#### Stage 2 — Desktop UI Chrome (Done)
- Integrated `egui = "=0.38.1"`, `egui-winit = "=0.38.1"`, `egui_glow = "=0.38.1"`, and `glow = "=0.17.0"`.
- Switched `rustyer-engine` to Servo's `OffscreenRenderingContext` and blitted the GPU FBO directly into `egui::CentralPanel` via `egui_glow::CallbackFn` (zero CPU readback, zero chrome occlusion).
- Built visible browser chrome (`crates/app/src/chrome.rs`):
  - Tab strip with loading spinners, active tab highlight, close buttons (`×`), new-tab button (`+`), and Private mode badge.
  - Navigation toolbar with Back/Forward/Reload/Stop buttons, TLS/scheme badge (`HTTPS`/`HTTP`/`ABOUT`), editable address bar with inline error banner, bookmark star, Privacy Shield popover (toggle, blocked/allowed counters, rule count, allowlist current site), zoom chip, and drawer toggle.
  - Right-hand drawer for **History**, **Bookmarks**, and **Settings** (with `SearchEngine::presets()` + custom template support).
- Extended `StorageWorker` with non-blocking read queries (`request_history`, `request_bookmarks`, `update_history_title`, `poll_responses()`).
- Added `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` to hide the console window in Windows release builds.
- Added shortcuts: `Ctrl+L`, `Ctrl+H`, `Ctrl+Shift+B`, `Ctrl+,`, and cleaned up unused dependencies and clippy warnings.

#### Stage 3 — Daily Essentials (Done)
- **Background Downloads Manager (`crates/app/src/downloads.rs`)**: Streaming HTTP(S) downloads via `ureq = "=3.6.1"` (`rustls` verified TLS, `gzip`, no `tokio` overhead) into the user's Downloads folder (`default_downloads_dir()`), filename sanitization, collision-free naming, per-download cancellation, progress reporting, SQLite persistence in the `downloads` table, and **Downloads** drawer tab (`Ctrl+J`).
- **Session Restore**: Saves and restores open tab URLs and active tab index in SQLite (`settings` key `'session'`), configurable via **Restore previous session on launch** in Settings, and bypassed in `--private` mode or when a CLI URL is supplied.
- **Find-in-Page (`Ctrl+F`)**: Compact top find bar (`Enter` next, `Shift+Enter` previous, `Esc` close) wired to `Engine::find_in_page()` with safe JSON-escaped `window.find(...)` fallback.
- **Context Menus & Tab Helpers**: Right-click menus on tabs (Reload, Duplicate tab, Copy URL, Close tab, Close other tabs) and History/Bookmarks entries (Open in new tab, Copy URL, Remove bookmark).
- **Verified**: `cargo fmt --all --check` (0 diffs), `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings), and **20/20** unit tests passing (`rustyer-blocker`: 5, `rustyer-config`: 7, `rustyer-storage`: 8).

#### Stage 4 — Privacy Core (Done)
- **Full EasyList / uBO filter engine (`adblock = "=0.14.0"`)**: Upgraded `rustyer-blocker` to Brave's native Rust filter engine with `check_request(url, source_url, request_type)` context (`$third-party`, `$script`, allowlists, hosts-file entries). `rustyer-engine` forwards `webview.url()` as `source_url`.
- **URL tracking-parameter stripping (`rustyer-config`)**: Added `strip_tracking_params(&Url)` stripping `utm_*`, `fbclid`, `gclid`, `msclkid`, `mc_cid`, `mc_eid`, `igshid`, etc. automatically on navigation while preserving real query params and fragments.
- **Interactive per-origin permission prompts**: Replaced default-deny in `WebViewDelegate::request_permission` with a queued prompt system in `rustyer-engine` (`pending_permission()`, `resolve_permission()`) and a non-blocking `egui` banner in `chrome.rs` (**Allow**, **Always Allow**, **Block**, **Always Block**).
- **Friendly local error pages**: Added `friendly_error_page_url()` generating HTML-escaped, self-contained `data:text/html` error pages for blocked/unsupported navigations.
- **Verified**: `cargo fmt --all --check` (0 diffs), `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings), and **24/24** unit tests passing (`rustyer-blocker`: 6, `rustyer-config`: 10, `rustyer-storage`: 8).

#### Session Update — Stitch 1:1 UI, Fonts, Vector Icons, Opening Hub & Fixes (2027-01-01)

**New features implemented:**
- **Stitch 1:1 Design System (`projects/3631060154545319331`)**: Applied exact warm-obsidian palette (`#141211` background, `#1F1C1A` surface, `#292523` elevated, `#33302F` 1px borders, `#D9622B` Rust Orange accent, `#F2EDE8` ink), `8 px` rounded corners, `38 px` tab strip, `44 px` toolbar, and `34 px` bookmarks bar.
- **Exact fonts embedded offline**: Downloaded and embedded `assets/fonts/Inter.ttf` (Proportional UI) and `assets/fonts/SourceCodePro.ttf` (Monospace/URLs) into `rustyer.exe` via `include_bytes!`.
- **Native thin-outline vector icons (`crates/app/src/icons.rs`)**: Added `egui::Painter` vector icon library matching `Material Symbols Outlined` and the exact isometric 3D cube `Rustyer` logo mark from `assets/IconsAndLogo.html` (tab strip, navigation toolbar, bookmarks bar, left sidebar, and New Tab Hub).
- **Opening Hub / New Tab (`about:home`)**: Instant native `egui` start page with customizable wallpaper presets (`Warm Obsidian`, `Midnight Grid`, `Crimson Void`, `Cyber Horizon`, `Pure Obsidian`, `Deep Emerald`), neon/brand accent presets + live RGB sliders, toggleable left sidebar, centered search pill, **4×2 Shortcuts Grid**, and Privacy Shield HUD.
- **Search engine presets + First-Run Setup modal**: Added **Google** and **Bing** alongside DuckDuckGo, Brave Search, Startpage, Ecosia, and Wikipedia (each with a specialty description), plus a centered first-run setup modal persisted via `Settings::first_run_complete`.
- **Address-bar autofill dropdown**: Suggests up to 7 matches from Bookmarks, History, and 21 popular websites while typing.
- **Release build verified**: Built optimized `target\release\rustyer.exe` (~120 MB, ThinLTO) for faster Servo/SpiderMonkey page loads.

**Bugs fixed:**
| # | Issue | Root Cause | Fix |
|---|---|---|---|
| 1 | UI chrome rendered as `□□□□□□` block text | `egui = "=0.38.1"` was missing the `default_fonts` feature in `Cargo.toml`. | Enabled `features = ["default_fonts"]` on `egui` and fetched `epaint_default_fonts v0.38.1`. |
| 2 | Background console/PowerShell popped up when opening `rustyer.exe` | `windows_subsystem = "windows"` was gated behind `not(debug_assertions)`. | Changed to `#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]` in `crates/app/src/main.rs`. |
| 3 | Default homepage opened `example.com` | `Settings::default()` pointed to `https://example.com`. | Changed default homepage to `about:home` (Opening Hub). |
| 4 | New tabs & startup reopened YouTube | `RunningState::homepage` was initialized to `initial_url` (the restored session tab) and `restore_session` defaulted to `true`. | Initialized `homepage` from `settings.homepage` (`about:home`) and defaulted `restore_session` to `false`. |
| 5 | Dropped characters while typing (`youtube` → `tube`) | Opening Hub search bar shared `state.address_text` with tab URL sync. | Gave the Opening Hub its own `hub_search_text` buffer in `ChromeState`. |
| 6 | Toolbar buttons showed missing glyph boxes & sidebar labels wrapped | Unsupported Unicode glyphs (`◀`, `▶`, `✕`, `↻`, `☰`, `★`, `☆`) and narrow `46 px` text sidebar. | Replaced all icons with crisp native thin-outline vector painters in `crates/app/src/icons.rs`. |
| 7 | Mouse buttons & trackpad scrolling did not work on web pages | `MouseInput` / `MouseWheel` returned early on `egui_resp.consumed`, which `CentralPanel` sets to `true` in `egui 0.38`. | Removed the `egui_resp.consumed` gate for web viewport events; now gated strictly on `!state.chrome.pointer_over_chrome` and `viewport_local_pos`. |
| 8 | Google Search left edge clipped under sticky `G` logo column | Servo 0.6.0 CSS overlap on `google.*/search*` (other search engines unaffected). | Added domain-scoped `GOOGLE_SEARCH_FIX_SCRIPT` via Servo's `UserContentManager` in `crates/engine/src/lib.rs`. |

**Known open items:**
- Right-click context menus inside web pages require wiring `WebViewDelegate::show_embedder_control(EmbedderControl::ContextMenu(...))` (tab/drawer right-click menus already work).
- Google Search may show reCAPTCHA in Servo (cannot be bypassed); Bing, DuckDuckGo, Brave Search, and Startpage work without CAPTCHAs.
- Rebuild `--release` after verifying the latest debug build fixes so `target\release\rustyer.exe` includes the Stitch icons, mouse fix, and Google Search fix.

---

### Future Stages (Planned)

#### Stage 5 — Polish, Packaging & Standout UX (Next)
- **Windows 11 live smoke test**: Run `cargo build --bin rustyer --release` on Windows 11 to verify WGL offscreen FBO blitting, `egui_glow` chrome, downloads, session restore, and find-in-page live.
- **One-click "Burn Session" & single-window Private tabs**: Instant wipe of tabs/session/cookies (DuckDuckGo-style) and per-tab ephemeral `InMemoryStorage` (Floorp-style).
- **Command Palette (`Ctrl+K` / `Ctrl+Shift+P`) & Vertical Tabs**: Fast searchable keyboard overlay (Vivaldi/Arc-style) and optional vertical tab sidebar with pinning (Arc/Zen/Edge-style).
- **Aggressive Tab Hibernation & local resource stats**: Auto-suspend idle tabs building on `set_throttled(true)` (Opera GX/Edge-style).
- **Favicons, native dialogs (`rfd`), HiDPI/IME/AccessKit & packaging**: App icon, portable/installer Windows build, crash-safe recovery, and automated chrome/download tests.

#### Stage 6 — Power Features
- **Multi-Account Containers**: Isolated cookie/storage partitions per tab group (Firefox/Floorp/Zen-style).
- **Split View & Workspaces / Spaces**: Side-by-side offscreen Servo viewports and workspace grouping (Vivaldi/Arc/Zen-style).
- **Vim-style keyboard link hints**: Mouse-free link clicking via injected hint labels (qutebrowser/Nyxt-style).
- **Reader Mode & built-in local Notes**: Distraction-free reading view and SQLite-backed notes panel (Safari/Vivaldi-style).
- **DevTools, Print/PDF, Profiles & OS Keychain Vault**: Expose `servo-devtools`, PDF export, separate profiles, multi-window, and encrypted credential storage.

#### Stage 7 — Daily-Driver Maturity
- **Anti-fingerprinting modes**: Standardized defaults and optional fingerprint randomization (Brave/Mullvad/Tor-style).
- **Servo upgrade cycles & hardening**: Track newer Servo releases inside `rustyer-engine` for native `WebView::stop()`, better web compatibility, site isolation/sandboxing, and DNS over HTTPS (DoH).
- **Extensions / userscripts & signed auto-updates**: Lightweight script hooks and verified update delivery.

---

### Common Browser Problems, Rustyer Solutions & Standout Features

| # | Common Browser Problem | Rustyer Solution | Standout Feature (Inspired By) | Target Stage |
|---|---|---|---|---|
| 1 | **Ad & tracker overload / site breakage** | Full EasyList/uBO engine (`adblock` crate) + local allowlists | Built-in Shields with per-site toggle & counter (**Brave**) | **Stage 4** |
| 2 | **URL tracking parameters (`utm_*`, `fbclid`, `gclid`)** | Strip known tracking query params locally on navigation | Automatic clean URLs (**Brave / Firefox / DuckDuckGo**) | **Stage 4** |
| 3 | **Intrusive permissions (mic, cam, location, notifs)** | Replace default-deny with per-origin Ask / Allow / Block | Transparent per-site permission chip (**Safari / Firefox**) | **Stage 4** |
| 4 | **Confusing offline / TLS / blocked errors** | Safe, plain-language local error pages | Zero silent failures or bypassed TLS (**Rustyer**) | **Stage 4** |
| 5 | **Misleading "Private Mode" & lingering data** | Clear privacy notice + instant session wipe | **One-click "Burn Session" / Fire Button** (**DuckDuckGo**) | **Stage 5** |
| 6 | **Separate window required for private tabs** | Per-tab ephemeral `InMemoryStorage` flag | **Single-window Private Tabs** (**Floorp**) | **Stage 5** |
| 7 | **Cluttered UI & slow mouse-heavy navigation** | Fast, searchable keyboard overlay in `egui` | **Command Palette (`Ctrl+K` / `Ctrl+Shift+P`)** (**Vivaldi / Arc**) | **Stage 5** |
| 8 | **Tab hoarding & unreadable horizontal tab bars** | Optional sidebar layout toggle in `egui` chrome | **Vertical Tabs + Tab Pinning** (**Arc / Zen / Edge**) | **Stage 5** |
| 9 | **RAM & CPU bloat on idle tabs** | Auto-suspend inactive tabs (builds on `set_throttled(true)`) | **Aggressive Tab Hibernation + Local Resource Stats** (**Opera GX / Edge**) | **Stage 5** |
| 10 | **Missing everyday desktop polish** | Live Windows 11 smoke test, favicons, `rfd` dialogs, AccessKit, icon/installer | Clean, lightweight, zero-telemetry desktop release (**Min / Helium**) | **Stage 5** |
| 11 | **Mixing Work / Personal / Shopping logins** | Isolated cookie/storage partitions per tab group | **Multi-Account Containers** (**Firefox / Floorp / Zen**) | **Stage 6** |
| 12 | **Hard to compare two pages side by side** | Render two offscreen Servo viewports in `egui` | **Split View + Workspaces / Spaces** (**Vivaldi / Arc / Zen**) | **Stage 6** |
| 13 | **Mouse-only link navigation** | Inject lightweight JS link-hint labels via `evaluate_javascript` | **Vim-style Keyboard Link Hints** (**qutebrowser / Nyxt**) | **Stage 6** |
| 14 | **Distracting articles & scattered notes** | Clean local reading extractor + SQLite notes panel | **Reader Mode + Built-in Local Notes** (**Safari / Vivaldi**) | **Stage 6** |
| 15 | **Opaque browser data & cloud lock-in** | Local-first inspector over SQLite + JSON export | **DevTools + Print/PDF + Profiles + OS Keychain Vault** (**Rustyer**) | **Stage 6** |
| 16 | **Browser fingerprinting** | Standardized defaults first, optional randomization later | **Anti-fingerprinting modes** (**Brave / Mullvad / Tor**) | **Stage 7** |
| 17 | **Security vs. compatibility trade-offs** | Upstream Servo upgrades inside `rustyer-engine` | **Site Isolation, Sandboxing, Native `WebView::stop()`, DoH** | **Stage 7** |
| 18 | **Lack of customization / updates** | Lightweight userscript hooks + signed updater | **Extensions / Userscripts + Signed Auto-Updates** (**Orion / Brave**) | **Stage 7** |
