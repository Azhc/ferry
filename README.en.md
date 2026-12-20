# Ferry

A native macOS file manager: looks like a Mac, works like Windows Explorer.

[中文](README.md)

![Ferry](docs/images/list.png)

## Features

- Cut / copy / paste across tabs and volumes, with a conflict dialog (replace, skip, keep both, cancel)
- Editable address bar, breadcrumbs, path completion
- Folder tree sidebar that follows the current directory
- Detail list: sortable columns, natural sort, paging, instant on 100k-file directories
- Tabs, restored on relaunch
- Live updates via FSEvents
- Quick Look (space), preview pane
- Drag and drop with Finder
- Finder tags, hidden files toggle
- Icon view with on-demand thumbnails
- Folder sizes, global file-name search, batch rename
- Settings window (⌘,) with General, Display, Sidebar, File Operations and Advanced pages, applied live and remembered
- Unified title-bar toolbar, grouped source-list sidebar, status bar and a resizable preview pane with file info

![Icon view](docs/images/icons.png)

![Settings](docs/images/settings.png)

## Build

Requires macOS 14+, Xcode 16+, Rust (rustup).

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
./scripts/build-rust.sh
xcodebuild -project app/Ferry.xcodeproj -scheme Ferry build
```

`./scripts/build-rust.sh` compiles the Rust core into a universal static library and generates the UniFFI Swift bindings into `app/Generated/`. The Xcode build runs it automatically.

Tests:

```bash
cd core && cargo test --workspace
```

## Release

```bash
./scripts/release.sh
```

Produces `build/Ferry.dmg` (ad-hoc signed, Hardened Runtime). Not notarized, so on first launch go to **System Settings → Privacy & Security → Open Anyway**, or run:

```bash
xattr -dr com.apple.quarantine /Applications/Ferry.app
```

See [docs/release.md](docs/release.md).

## License

MIT
