# Ferry

原生 macOS 文件管理器：长得像 Mac，用起来像 Windows 资源管理器。

[English](README.en.md)

![Ferry](docs/images/list.png)

## 功能

- 剪切 / 复制 / 粘贴，跨标签与跨卷；同名冲突可选替换、跳过、保留两者或取消
- 可编辑地址栏、面包屑、路径补全
- 文件夹树侧栏，跟随当前目录展开
- 详细信息列表：列排序、自然排序、分页加载，10 万文件目录秒开
- 标签页，重启后恢复
- FSEvents 实时刷新
- Quick Look（空格）、右侧预览窗格
- 与 Finder 双向拖拽
- 访达标签、隐藏文件开关
- 图标视图（按需生成缩略图）
- 文件夹大小、全局文件名搜索、批量重命名
- 设置窗口（⌘,）：通用、显示、边栏、文件操作、高级五页，立即生效并持久保存
- 统一标题栏工具栏、分组侧栏、底部状态栏与可调宽度的预览信息

![图标视图](docs/images/icons.png)

![设置](docs/images/settings.png)

## 构建

需要 macOS 14+、Xcode 16+、Rust（rustup）。

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
./scripts/build-rust.sh
xcodebuild -project app/Ferry.xcodeproj -scheme Ferry build
```

`./scripts/build-rust.sh` 编译 Rust 核心为通用静态库，并把 UniFFI 的 Swift 绑定生成到 `app/Generated/`。Xcode 构建时也会自动运行它。

测试：

```bash
cd core && cargo test --workspace
```

## 发布

```bash
./scripts/release.sh
```

产出 `build/Ferry.dmg`（ad-hoc 签名 + Hardened Runtime）。未公证，首次打开需在 **系统设置 → 隐私与安全性 → 仍要打开**，或：

```bash
xattr -dr com.apple.quarantine /Applications/Ferry.app
```

详见 [docs/release.md](docs/release.md)。

## 协议

MIT
