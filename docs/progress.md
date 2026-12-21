# Ferry 开发进度

Ferry 使用 SwiftUI 和 AppKit，详细信息视图使用 NSTableView。Rust 核心通过 UniFFI 与界面通信。最低系统为 macOS 14，Swift 使用语言模式 5。应用标识为 `dev.ferry.app`，发布包使用 ad-hoc 签名。

本页保留各阶段的验收结果和未完成事项。性能数字来自开发机的历史测试，受文件数量、缓存和系统负载影响。界面截图保存在本地，公开仓库只收录演示素材。

## 开发阶段

| 阶段 | 状态和实测结果 | 遗留问题 |
| --- | --- | --- |
| 0 骨架 | 完成。Rust 工作区最初 4 项测试通过。窗口显示 Rust 版本 0.1.0，清理生成文件后 Xcode 可重建。静态库含 arm64 和 x86_64。 | 未在 Intel 实机复测。 |
| 1 目录枚举与模型 | 完成。`fm-cli gen` 生成 100,002 项，`getattrlistbulk` 三次首批 2.7–4.6 ms，总计 163.8–169.2 ms。`read_dir` 兜底总计 324.7–351.1 ms。 | 软件包识别依赖扩展名表，文件名未统一做 NFC 规范化。 |
| 2 主窗口与列表 | 已实现。返回十万项目录时首批到达用时 60.4 ms，四列重排耗时 4.1–14.7 ms。冷启动首批实测 119.1–210.8 ms，超过 100 ms 目标。 | 计时止于数据回调，首屏绘制耗时仍需单独测量。降序时文件夹可能排到末尾。 |
| 3 导航 | 已实现。验证了地址栏、面包屑、树跟随和 5 个标签页重启恢复。 | 文件夹树单层最多加载 500 项。导航快捷键和标签操作见下文。 |
| 4 文件操作 | 已实现。验证了冲突四种选择和剪切移动。强制实际复制 6 个 1 GB 文件，中途取消后留下 3 个完整文件，未留下半截文件。 | 撤销仅覆盖移到废纸篓。跨卷移动故障由测试注入，仍需双卷实测。 |
| 5 实时更新 | 已实现。FSEvents 合并窗口为 100 ms，终端新建文件约 270 ms 后出现在列表。一次生成一万项时仍可导航，未删除的选中项保持选中。 | 监听限当前目录一层，侧栏树未跟随事件更新。 |
| 6 Mac 体验 | 已实现。验证了图片与 PDF 的 Quick Look、预览窗格、隐藏文件切换、标签读写及与 Finder 之间的同卷双向拖拽。 | 标签色点只显示首个颜色，侧栏树还不能作为拖放目标。 |
| 7 增强 | 已实现文件夹大小、个人目录搜索、批量改名和图标视图。验证了 30 万文件目录的计算取消、5 项改名预览与实际结果一致、120 张图片滚动补图。472,695 项建索引约 2.98 秒，Rust 端查询约 1.39 ms。 | 文件夹大小仅预取前 300 行。索引跳过隐藏项、Library 和 node_modules，已有索引可手动重建，未接入递归增量更新。 |
| 8 发布 | 本机验收通过。约 12 MB 的 DMG 校验、挂载、复制和启动成功，签名带 Hardened Runtime，未启用 App Sandbox，已核对 5 条用途说明和权限引导。 | 本机 Gatekeeper 检查处于关闭状态，另一台开启 Gatekeeper 的 Mac 上首次启动仍待验证。 |

## 修复记录

### 第一轮 · 已合并至 `7c8ae49`

- 文件操作拒绝复制进自身，替换前先写临时文件，目录元数据延后写入。列表按目录代号丢弃旧回调，按路径恢复选中。操作队列为任务分配 ID，支持复制进度、暂停和取消。
- 接通 AppKit 编辑菜单、全局剪贴板、iCloud 占位提示。修复地址栏全选、监听路径别名产生重复行以及行内改名取消后显示残留。
- 163 项 Rust 测试通过，Clippy 和 Xcode 构建通过。界面验证覆盖复制、剪切、跨目录移动和重命名。路径复核只确认路径仍存在，尚不能识别同路径下被替换的文件。

### 第二轮 · 已合并至 `c7580d6`

- 跨卷移动先落正式名再删源，失败时保留副本。同卷落名失败尝试恢复源路径。后台排序检查条目代号，删除 10 项中的 5 项后安装旧视图可以重算。
- 废纸篓移入、撤销放到后台，冲突改用窗口面板。文件夹大小统计跳过其他卷，缓存失效向上级传播。加入两阶段批量重命名并修复符号链接路径判断。
- Rust 测试各组通过 125、14、16、13 项，合计 168 项。Clippy 与 Xcode 本地构建通过。界面验证了移动后再粘贴不会重复复制、废纸篓操作仅增量刷新。旧 CI 使用已停用的 `macos-14` 主机，任务在分配运行器前取消。

### 第三轮 · `fix-round-3`，基线 `c7580d6`

改动前确定了两处需要调整 `core/fm-ffi/src/lib.rs` 的原因。排序和过滤在此异步安装视图，需共用请求序号。批量改名需由队列接收整组名字，才能在第二步失败时逆序恢复，并通过现有失败回调向进度面板报告结果。

- `809778c` 用 `NSPasteboard.changeCount` 识别剪切归属。离屏 AppKit 窗口使用独立粘贴板，外部进程写入 Finder 返回的 B 文件 URL 后，粘贴复制了 B，A 留在原处，行透明度从 0.5 恢复至 1。移动等待期间复制的新文本仍可粘贴，后一次剪切也能保留。
- `020187c` 将废纸篓失败面板的默认按钮改为「保留」。在无废纸篓的只读 HFS+ 映像上触发 7 项失败，面板列出前 5 项及原因。回车后 7 项内容均未改变。「永久删除」进入与 ⇧Delete 共用的确认面板，验收时选择取消。
- `b5a63db` 隔离故障注入，后续失败信息保留此前的删源警告。连续提交 4 个排序和过滤请求，在阻止安装后统一放行，只收到 1 次有效回调。批量改名第二步遇到已占用的名字，进度面板显示恢复结果，4 项文件名与内容均保持原样。若原名已被其他文件占用，恢复会停止覆盖该位置并报告保留路径。
- 恢复 `AGENTS.md` 和本页。CI 改用 `macos-latest`，对修复分支运行检查，并加入 AppKit 测试。应用最低部署版本仍为 macOS 14。
- 首次分支 CI 在 `ignores_nested_paths` 失败。本机通过目录别名复现后，测试改为比较规范路径，并要求收到同层文件的事件，防止监听未启动时误通过。生产监听逻辑未改。
- 本地默认与 `FERRY_NO_CLONE=1` 各通过 173 项 Rust 测试，Clippy、AppKit 测试、Swift 整体类型检查和 Xcode 构建通过。测试开关使用两个独立子进程验证，计数只计一次集成测试。远程执行结果以对应提交的 GitHub Actions 记录为准。

## 后续待办

- [ ] 面包屑各级提供兄弟文件夹下拉菜单。
- [ ] 支持 Alt（⌥）加方向键及鼠标侧键导航。
- [ ] 支持标签页拖动排序。
- [ ] 右键菜单支持新建文本文件。
- [ ] 新建文件夹后自动进入行内重命名。
- [ ] 将已有过滤接口接到当前文件夹的输入框。
- [ ] 图标视图补齐复制、剪切、粘贴、重命名、删除、拖拽与右键菜单。
- [ ] 中英文 README 补充 ad-hoc 签名的应用升级后需要重新授权的说明。

## U1 中文菜单和设置窗口 · 方案

已核对 `main` 上四批合并和后两轮修复。基线为 `ac7d158`。本阶段不改 Rust 接口。先从构建产物核对开发语言、可用本地化及日期、字节输出。调整 Xcode 工程的区域和资源，随后在 `FerryApp` 的系统菜单分组里注册命令，保留响应链和「前往」。

把 `Services/ViewSettings.swift` 迁为 `AppSettings.swift`，集中登记默认值、原键兼容和重置范围。`TabStore` 同步已有及新标签的隐藏项设置。`Settings/SettingsView.swift` 提供通用、显示、边栏、文件操作、高级五张表单。先验证旧键、默认值、重启和非设置键保留，再在独立应用副本中检查窗口、菜单、五页表单的明暗效果。截图放在 `testdata/screenshots/`。U2 再接通新增行为。

## 复验命令

在仓库根目录执行。文件操作仅使用临时目录或 `testdata/` 下的专用测试目录。

```bash
(
  cd core &&
  cargo test --workspace &&
  FERRY_NO_CLONE=1 cargo test --workspace &&
  cargo clippy --workspace --all-targets -- -D warnings
)
qa=$(mktemp -d)
xcrun swiftc -swift-version 5 app/Ferry/Services/Clipboard.swift \
  app/Ferry/Operations/TrashUndo.swift app/Tests/main.swift -o "$qa/ferry-tests"
"$qa/ferry-tests"
xcodebuild -project app/Ferry.xcodeproj -scheme Ferry build
```

### U1 验收

- 构建产物原为 `en`，没有 `.lproj`。改成 `zh-Hans` 后开发区域与运行时语言一致，`473 bytes` 变成 `473 字节`，日期变为中文年月日，无需单独指定格式器区域。系统菜单去重后为 Ferry、文件、编辑、显示、前往、窗口、帮助。
- `AppSettings` 登记了 26 个键，保留原来的三个布尔键。独立偏好域测试验证旧值、重建对象读取及重置时保留标签和列宽。五页表单宽 540 点。可选的系统通知、快捷键页暂不加入，避免额外权限弹窗。
- Xcode 构建通过。`testdata/screenshots/ui-A1-语言-*`、`ui-U1-菜单-*`、`ui-U1-设置-{0…4}-*`。虚拟屏测试副本保持后台，菜单图是应用实际 NSMenu 命令的检查视图。未用全局按键或在主屏展开系统菜单。

## U2 设置接入 · 方案

- 通用由 `TabStore`、`FileListController` 和 `IconGridController` 处理启动优先级、新标签和键盘语义。保留 `FERRY_INITIAL_PATH` 优先，恢复标签不在主线程探测路径。
- 显示由 `AppSettings`、`DirectoryLoader`、列表和图标视图共享。需在 `core/fm-ffi/src/lib.rs` 仅新增 `DirectoryHandle.set_folders_first`，因为所有排序列和分页索引都归 Rust 模型管理。修改前在 `fm-core` 添加升降序、混排和过期视图测试。现有回调同步所有标签。
- 边栏用后台卷列表和隐藏设置，A4 再统一外观。文件操作在 `OperationCenter` 处理自动冲突选择，在共用废纸篓入口询问。高级页接入权限、索引、缓存与确认重置。按用户限制不增清缓存的 FFI，核对现有缓存失效机制。
- 分组构建提交，在虚拟屏和独立偏好域复验生效与恢复。显示栏和预览先接入开关，A6、A7 继续完善内容。

### U2 验收

- 通用、显示、边栏、文件操作和高级五组接入。独立偏好域进程写入 26 个非默认值，另一个进程读取全部通过，随后验证重置。窗口测试覆盖自定义目录、新标签目标、单标签隐藏、混排、图标缩放、日期、大小、边栏组合及冲突计数。键盘规则通过 `app/Tests/SettingsTests.swift` 的进程内事件测试。
- 唯一新增的 FFI 导出为 `DirectoryHandle.set_folders_first`。排序优先级覆盖四列和两个方向，首选项变化使旧排序失效。Rust 175 项测试和 Clippy 通过。树沿用子目录接口，点开头的隐藏目录通过补全接口合并。外接卷只在后台取。
- 文件操作的自动选择逐次计数。验收遇到系统面板激活风险，改将真实 NSAlert 内容放入虚拟屏的非激活面板核对。高级页只读取已有索引，索引创建与查询在后台。缓存按钮清除 `FolderSizeStore` 并取消当前计算，底层 Rust 的路径及修改时间缓存按其原规则失效，不新增清理接口。
- 截图在 `testdata/screenshots/ui-U2-{通用,显示,边栏,文件操作,高级}-*`。系统设置跳转、真实授权与个人索引重建不在后台验收中执行。

## U3 界面打磨 · 方案

保留 NavigationSplitView、NSTableView 与 NSCollectionView。先在 `ContentView` 和 `FerryApp` 迁移统一窗口工具栏，验证地址栏宽度。随后调整 `FileListView` 的列宽与类型缓存，`FolderTreeView` 改成单个带分组的源列表，新增共享的显示名缓存。`TabContentView` 统一加载、空状态、权限失败和目录消失提示，引入卷容量状态与选中汇总。`PreviewPane` 改为可调整宽度的预览与文件信息。最后处理标签交互、图标选中样式、地址栏错误、权限条和辅助功能。

每项先截对照图，再用虚拟屏的测试窗口检查两套外观，构建后逐项提交。使用 macOS 14 目标编译，SDK 已确认 `ContentUnavailableView` 可用，卷容量键从 macOS 10.13 可用。只用后台任务访问文件属性和卷信息，不变更 FFI。

### U3 A2–A5 记录

- A2 工具栏迁入标题栏后，760 点窄窗曾把右侧控件挤进溢出菜单；改为按内容区宽度计算地址栏宽度，两套外观都能同时显示导航、地址栏、视图切换和搜索。
- A3 名称列吸收余宽，类型列改为 UTType 本地化名称并缓存。类型排序仍由 Rust 按 `FfiEntryKind` 决定，可能与种类名顺序不同。
- A4 侧栏改为单一源列表，分组行由系统绘制。显示名缓存和卷列表都在后台取，隐藏目录沿用补全接口。
- A5 空文件夹与无权限使用 `ContentUnavailableView`，读取超过 0.3 秒才出现进度指示；目录消失改为底部提示条，4 秒后淡出。截图 `ui-A5-空状态-*`。

### U3 A6–A10 记录

- A6 状态栏显示项数与选中汇总，卷可用空间在后台读取。A7 预览窗格分预览与信息两段，信息在后台取，宽度可拖动并记住。A8 标签平分宽度、悬停显示关闭按钮、⌃点关闭、拖动排序。A9 图标视图改为 Finder 式选中背景与细描边。A10 地址栏错误改为弹出提示，权限条改为圆角信息条。
- 截图 `ui-A6-状态栏-*`、`ui-A7-预览-*`、`ui-A8-标签栏-*`、`ui-A9-图标-*`、`ui-A10-细节-*`，均已检查浅色与深色。未做 App 图标。

## U4 收尾 · 方案

在虚拟屏测试窗口里重新生成列表、图标、预览、空文件夹与五页设置的最终截图，检查两种外观。更新中英文 README 的功能列表和设置页截图，并把 `docs/images/` 中过时的演示图替换。最后跑 Rust 测试、Clippy 与 Xcode 构建，合并回 main。

## U4 收尾 · 方案

在虚拟屏测试窗口里重新生成列表、图标、预览、空文件夹与五页设置的最终截图，检查两种外观。更新中英文 README 的功能列表和设置页截图，并把 `docs/images/` 中过时的演示图替换。最后跑 Rust 测试、Clippy 与 Xcode 构建，合并回 main。

### U4 结果

- 最终截图在 `testdata/screenshots/ui-final/`，浅色与深色各一套：列表、图标、预览、空文件夹，以及设置五页。
- `docs/images/list.png`、`icons.png`、`preview.png` 已替换为本次截图，新增 `settings.png`。中英文 README 增加设置窗口与统一工具栏说明。
- `cargo test --workspace`、`cargo clippy --all-targets -- -D warnings`、`xcodebuild` 均通过。
- 未做 App 图标：本轮没有图标素材，保留系统默认。
- 已知限制：类型列名称来自 UTType，排序仍按 Rust 的文件种类；自动冲突选择只统计本任务的保留与跳过次数；虚拟屏验收未展开真实系统菜单栏，只检查应用实际命令表。

## fix-round-5 · 2026-12-21

- 改名：列表名字单元格平时不可编辑（`isEditable = row == editingRow`），只在 F2/回车 `beginRename()` 时打开；隐藏扩展名时改名若新名丢了扩展名会自动补回（`FileListController.renamed`，测试在 `app/Tests/SettingsTests.swift`）。实机校验：单击已选中行不进入编辑；F2 进入是完整文件名；空回车不变；改成「新笔记」得到 `新笔记.md`。
- App 图标：`app/Ferry/Resources/ferry-icon-1024.png` + `Assets.xcassets/AppIcon.appiconset`（10 个尺寸），pbxproj 注册 Resources 构建阶段并设 `ASSETCATALOG_COMPILER_APPICON_NAME = AppIcon`。构建产物有 `AppIcon.icns` 与 `Assets.car`，`CFBundleIconName = AppIcon`。
- `set_folders_first` 改走 `request_view`（带请求序号、后台线程算视图），新增测试 `folders_first_switch_wins_over_inflight_sort`。`IconGridView.perform` 删除后不再整目录重开。侧栏「位置」的卷改用 `NSWorkspace.shared.icon(forFile:)` 系统图标（后台取），根卷固定显示「启动磁盘」。
- 图标实拍：`build/release/Ferry.app`（由 `scripts/release.sh` 打出的 13 MB DMG 中）显示为渡轮图标；Dock 与访达 `release` 目录已截图（`testdata/screenshots/round5-dock图标.png`、`round5-访达图标.png`）。首次用 Release 版访问「桌面」时系统会弹一次 TCC 授权询问，这是 ad-hoc 新签名触发的正常行为。
- 侧栏「位置」实拍（`testdata/screenshots/docs5vol-list-light.png`）：「启动磁盘」用系统卷图标，临时挂载的 BetterDisplay 卷有自己的图标，文字与图标对齐。
- 公开截图：在 `/tmp/FerryDemo`（`testdata/demo` 的副本）下重拍并替换 `docs/images/{list,icons,preview}.png`。面包屑第一级固定「启动磁盘」，侧栏只留「启动磁盘」，不出现电脑名、用户名或无关磁盘映像。浅色、深色各检查一遍（`docs5-{list,icons,preview}-{light,dark}.png`）。

- 图标换稿：根目录的 `Ferry-AppIcon.zip`（蓝底黄文件夹 + 白色波浪，10 个尺寸）替换 `Assets.xcassets/AppIcon.appiconset` 与 `Resources/ferry-icon-1024.png`，zip 从仓库移除。`xcodebuild` 后产物 `AppIcon.icns` 含新图。
- 样式细节：侧栏文件夹树的展开三角原本比图标和文字高约 7pt（16pt 行高样式差异），`FolderOutlineView` 覆写 `frameOfOutlineCell(atRow:)` 把三角垂直对齐到行中心（离屏实测三角与图标中心同一像素 705/769/833）。地址栏面包屑与编辑输入框共用 `fieldChrome()`（同一底色 + 1px 描边），深色与浅色两种外观在两种状态下像素一致；错误时描边变红。
- 地址栏深色底色：工具栏玻璃比 controlBackgroundColor 亮，地址栏原来比工具栏暗一截；深色下改用 `Color.white.opacity(0.04)`（与工具栏按钮同亮的微弱提亮），浅色仍用 controlBackgroundColor；面包屑与输入态仍是同一 `fieldChrome`（虚拟屏实测底色 54、工具栏 46、编辑态一致）。

- 地址栏改原生玻璃：macOS 26 起直接对地址栏用 `glassEffect(.regular, in: RoundedRectangle(cornerRadius: 6))`，和工具栏按钮同一材质；macOS 14–25 退回之前的浅色底加 1px 描边（不再用 `controlBackgroundColor` 的深色黑框）。
- 图标视图去掉缩略图外框：删掉 `IconItem` 里 `thumbView.layer.borderWidth`/`borderColor`/`cornerRadius`，文件夹与文件图标直接显示，和 Finder 一致。
- 侧栏焦点不再乱跳：`navigate` 记下用户点的是不是文件夹树节点（`preferTree = node.folder`），`reveal()` 点树节点就留在树里；虚拟屏实测点「文件夹 → 启动磁盘 → 应用程序」后选中的是树里那一行（第 12 行），不再跳到「个人收藏 → 应用程序」（第 5 行）。
