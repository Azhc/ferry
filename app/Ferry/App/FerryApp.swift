import SwiftUI

@main
struct FerryApp: App {
    @ObservedObject private var settings = AppSettings.shared

    var body: some Scene {
        WindowGroup("Ferry") {
            ContentView()
                .onAppear { settings.applyAppearance() }
                .frame(minWidth: 760, minHeight: 460)
                .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
                    Clipboard.shared.discardIfChanged()
                }
        }
        .windowToolbarStyle(.unified(showsTitle: false))
        .commands {
            CommandGroup(replacing: .sidebar) {}
            // 复制/剪切/粘贴/全选保留系统标准的编辑菜单：它们走响应链，
            // 焦点在表格时由 FileListTableView 的 copy:/cut:/paste: 接管，
            // 焦点在地址栏等文本框时仍然正常粘贴文字。
            CommandGroup(replacing: .newItem) {
                Button("新建标签") { FocusedValuesBridge.shared.newTab?() }
                    .keyboardShortcut("t", modifiers: .command)
                Button("新建文件夹") { FileListRegistry.shared.active?.performNewFolder() }
                    .keyboardShortcut("n", modifiers: [.command, .shift])
            }
            CommandGroup(after: .newItem) {
                Button("关闭标签") { FocusedValuesBridge.shared.closeTab?() }
                    .keyboardShortcut("w", modifiers: .command)
                Divider()
                Button("打开所选项目") { FileListRegistry.shared.perform(.open) }
                    .keyboardShortcut(.downArrow, modifiers: .command)
                // F2 由 FileListTableView 的 keyDown 拦截（SwiftUI 的
                // KeyEquivalent 没有 F2），菜单项这里不设快捷键。
                Button("重命名") { FileListRegistry.shared.perform(.rename) }
                Button("批量重命名…") { BatchRenameCoordinator.shared.startWithSelection() }
                Divider()
                Button("移到废纸篓") { FileListRegistry.shared.perform(.trash) }
                    .keyboardShortcut(.delete, modifiers: .command)
                Button("永久删除…") { FileListRegistry.shared.perform(.delete) }
                    .keyboardShortcut(.delete, modifiers: [.command, .shift])
                Divider()
                // 不用 ⌘Z：那是系统 Edit 菜单的「撤销」，输入框里还要用。
                Button("撤销删除") { FocusedValuesBridge.shared.undoTrash?() }
                    .keyboardShortcut("z", modifiers: [.command, .option])
                    .disabled(!TrashUndo.shared.canUndo)
            }
            // SwiftUI 默认的 Edit 菜单不会把 NSTableView 当作复制/粘贴的目标，
            // 菜单项一直是 disabled。这里换成自己的菜单项，用 sendAction 走响应链：
            // 焦点在表格上时由 FileListTableView 处理，在文本框里时仍归文本框。
            CommandGroup(replacing: .pasteboard) {
                Button("剪切") { NSApp.sendAction(#selector(NSText.cut(_:)), to: nil, from: nil) }
                    .keyboardShortcut("x", modifiers: .command)
                Button("复制") { NSApp.sendAction(#selector(NSText.copy(_:)), to: nil, from: nil) }
                    .keyboardShortcut("c", modifiers: .command)
                Button("粘贴") { NSApp.sendAction(#selector(NSText.paste(_:)), to: nil, from: nil) }
                    .keyboardShortcut("v", modifiers: .command)
                Button("移动到此处") { NSApp.sendAction(#selector(FileListTableView.moveHere(_:)), to: nil, from: nil) }
                    .keyboardShortcut("v", modifiers: [.command, .option])
                Divider()
                Button("全选") { NSApp.sendAction(#selector(NSText.selectAll(_:)), to: nil, from: nil) }
                    .keyboardShortcut("a", modifiers: .command)
            }
            CommandGroup(before: .toolbar) {
                Toggle("显示隐藏文件", isOn: $settings.showHidden)
                    .keyboardShortcut(".", modifiers: [.command, .shift])
                Toggle("显示预览窗格", isOn: $settings.showPreview)
                    .keyboardShortcut("p", modifiers: [.command, .shift])
                Toggle("显示状态栏", isOn: $settings.showStatusBar)
                Divider()
                Toggle("列表视图", isOn: Binding(get: { !settings.iconView }, set: { _ in settings.iconView = false }))
                Toggle("图标视图", isOn: $settings.iconView)
                    .keyboardShortcut("1", modifiers: [.command, .option])
                Button("放大图标") { settings.iconSize = min(160, settings.iconSize + 16) }
                    .keyboardShortcut("+").disabled(settings.iconSize >= 160)
                Button("缩小图标") { settings.iconSize = max(48, settings.iconSize - 16) }
                    .keyboardShortcut("-").disabled(settings.iconSize <= 48)
                Divider()
                Button("取消计算文件夹大小") { FolderSizeStore.shared.cancel() }
            }
            CommandGroup(after: .pasteboard) {
                Button("在个人目录中搜索…") { FocusedValuesBridge.shared.showSearch?() }
                    .keyboardShortcut("f")
            }
            CommandMenu("前往") {
                Button("后退") { FocusedValuesBridge.shared.back?() }
                    .keyboardShortcut("[", modifiers: .command)
                Button("前进") { FocusedValuesBridge.shared.forward?() }
                    .keyboardShortcut("]", modifiers: .command)
                Button("上一级") { FocusedValuesBridge.shared.up?() }
                    .keyboardShortcut(.upArrow, modifiers: .command)
                Divider()
                Button("输入路径") { FocusedValuesBridge.shared.focusAddressBar?() }
                    .keyboardShortcut("l", modifiers: .command)
                Button("下一个标签") { FocusedValuesBridge.shared.nextTab?() }
                    .keyboardShortcut(.tab, modifiers: .control)
                Button("上一个标签") { FocusedValuesBridge.shared.previousTab?() }
                    .keyboardShortcut(.tab, modifiers: [.control, .shift])
            }
        }
        Settings { SettingsView() }
    }
}

/// 菜单命令拿不到 SwiftUI 的 FocusedValue，用一个单例桥接。
///
/// ContentView 出现时把自己的动作写进来；菜单项调用它。
@MainActor
final class FocusedValuesBridge {
    static let shared = FocusedValuesBridge()
    var back: (() -> Void)?
    var forward: (() -> Void)?
    var up: (() -> Void)?
    var newTab: (() -> Void)?
    var closeTab: (() -> Void)?
    var nextTab: (() -> Void)?
    var previousTab: (() -> Void)?
    var focusAddressBar: (() -> Void)?
    var undoTrash: (() -> Void)?
    var showSearch: (() -> Void)?
}
