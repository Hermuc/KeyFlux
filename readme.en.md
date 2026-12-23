[![zh](https://img.shields.io/badge/lang-zh-blue.svg)](./readme.md)
[![Platform](https://img.shields.io/badge/Platform-Windows-0078D6?logo=windows)](https://github.com/Hermuc/KeyFlux)
[![License](https://img.shields.io/badge/License-GPL--3.0-blue)](./LICENSE)

# ⌨️ KeyFlux

> A keyboard tool for Windows that helps you get more done without leaving the home row.
>
> Engine, settings panel, command box and launcher are all written in Rust.

## ✨ Features

- 🚀 **Quick app switching** — launch and switch any application with a hotkey
- 🖱️ **Mouse control** — drive the mouse from the keyboard, no more hand traveling
- ⌨️ **Key remapping** — cursor control, digit input and symbol input on the home row

## 📦 Quick start

1. Download and unzip from [Releases](https://github.com/Hermuc/KeyFlux/releases/latest) 📥
2. Run `KeyFlux.exe` ▶️
3. Press <kbd>CapsLock</kbd> to open the command box, type <kbd>se</kbd> and hit Enter to open the settings window ⚙️

## 🖼️ Screenshots

![settings](./doc/settings.en.png)

## 🔀 Differences from upstream

This fork is based on [xianyukang/MyKeymap](https://github.com/xianyukang/MyKeymap). Main differences:

- 🖥️ **Native settings window (Rust + GPUI GUI)** — the old browser-based (Vue) settings page has been fully replaced by a native desktop app (`config-ui-gpui/`, gpui-kit); the GUI launches `settings.exe --headless` as a child process and talks to the backend over localhost HTTP (loopback only, random per-launch token with Bearer auth; the backend is the Rust `settings.exe` built from `config-ui-reactor`, the Go backend was retired on 2026-10-06), config writing stays in the backend
- ⚡ **Selected action system** — select text or files, then press a hotkey to trigger a preset action; rules are editable visually. Two match types: file extensions (with customizable group quick-fill) and text features (URL / path / magnet link / Bilibili video ID (AV / BV) / plain text), strictly paired with dedicated actions. For Bilibili video IDs, BV numbers open in local PiliPlus when available (configurable in the Selected Action page), falling back to the system default browser when PiliPlus is not installed or fails; the `bilibili://` protocol association can be managed in Settings → Other.
- 🎨 **CommandInput skin** — background, border, gridlines, key colors, window position/width, shadow, hide animation and more, configurable via the `commandInputSkin` field in config.json
- 💊 **"Matrix" digital rain** — running `bin\settings.exe` directly still shows the digital rain in the console (disable via `options.hideMatrix`)
- 🚪 **Tray recall** — bring back apps (e.g. WeChat/QQ) minimized to the tray instantly, without re-launching a new instance
- 🛡️ **More robust** — invalid hotkey configs are skipped with a tip instead of crashing the whole program
- ⌨️ **Hotkey capture** — click the keycap in the header and just press the key (single or combo); a key already taken by another binding is flagged immediately
- ↩️ **Undo** — <kbd>Ctrl</kbd>+<kbd>Z</kbd> reverts the last change (consecutive typing collapses into one step; structural edits stay separate)
- 🗑️ **Delete confirmation** — right-click delete of a mode in the sidebar "Keyboard modes" / "Mouse modes" groups asks for confirmation first (<kbd>Esc</kbd> / Cancel dismisses; initial focus sits on Cancel); the deletion stays undoable with <kbd>Ctrl</kbd>+<kbd>Z</kbd> before saving
- 🎨 **Three-state themes** — light / dark / follow system, with Mica glass layering
- 🧰 **Scheduled-task autostart + one-click uninstall script**

## 🧩 Architecture

All Rust, with no script runtime dependency:

| Path | Role |
| --- | --- |
| `kf-core/` | Pure logic: action plans, abbreviation reconciliation, fuzzy matching, text features, open policy (no Win32, unit-testable) |
| `kf-engine/` | Win32 host: keyboard hook, mode machine, command-box bridge, plugin host |
| `command-input/` | Command box (standalone exe, KFR3 result protocol) |
| `config-ui-gpui/` | Settings panel UI (Rust + GPUI / gpui-kit) |
| `config-ui-reactor/` | Shared settings controller/services/generator and the `settings.exe` backend |
| `launcher/` | The `KeyFlux.exe` you double-click (starts the engine via the scheduled task) |
| `plugins/examples/` | Bundled plugin sources (12: 11 `kind=builtin` + 1 `kind=exe` sample) |

Bundled plugins are `kind=builtin` (Rust entry compiled into the main binary); third-party plugins use `kind=exe` (separate process + JSON-RPC). The old Lua plugin system was removed on 2026-12-12.

### Building from source

`config-ui-gpui/` provides the GPUI settings panel; `config-ui-reactor/` is the shared controller/services/generator crate and builds the `settings.exe` backend and `build-tools.exe`.

```bash
make fetch-fonts         # first time only: bundled fonts are third-party assets, not in git
make buildClientReactor  # GPUI settings panel -> bin/ui/ + settings.exe backend -> bin/
make kf-engine           # engine -> bin/kf-engine.exe
make command-input       # command box -> bin/KeyFlux-CommandInput.exe
make launcher            # entry point -> launcher/target/release/KeyFlux.exe
```

Build artifacts are not tracked (`bin/kf-engine.exe`, `bin/KeyFlux-CommandInput.exe`, `bin/settings.exe`, `bin/ui/`, bundled fonts) — run the commands above after a fresh clone.

---

🙌 Upstream: [xianyukang/MyKeymap](https://github.com/xianyukang/MyKeymap) · 📄 License: [GPL-3.0](./LICENSE)
