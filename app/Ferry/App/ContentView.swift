import AppKit
import SwiftUI

/// 侧栏的固定收藏。
struct SidebarItem: Identifiable, Hashable {
    let id: String
    let title: String
    let systemImage: String
    let path: String

    static func defaults() -> [SidebarItem] {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        return [
            SidebarItem(id: "home", title: "个人目录", systemImage: "house", path: home),
            SidebarItem(id: "desktop", title: "桌面", systemImage: "menubar.dock.rectangle", path: home + "/Desktop"),
            SidebarItem(id: "documents", title: "文稿", systemImage: "doc", path: home + "/Documents"),
            SidebarItem(id: "downloads", title: "下载", systemImage: "arrow.down.circle", path: home + "/Downloads"),
            SidebarItem(id: "applications", title: "应用程序", systemImage: "square.grid.2x2", path: "/Applications"),
            SidebarItem(id: "pictures", title: "图片", systemImage: "photo", path: home + "/Pictures"),
            SidebarItem(id: "movies", title: "影片", systemImage: "film", path: home + "/Movies"),
            SidebarItem(id: "music", title: "音乐", systemImage: "music.note", path: home + "/Music"),
        ]
    }
}

struct ContentView: View {
    @ObservedObject private var preferences = AppSettings.shared
    @StateObject private var tabStore: TabStore
    @StateObject private var volumes = MountedVolumes()
    @ObservedObject private var names = FolderNames.shared
    @State private var isEditingPath = false
    @State private var showSearch = false

    init() {
        // 阶段 3 起有地址栏，FERRY_INITIAL_PATH 仅用于自动化验收。
        let initial = ProcessInfo.processInfo.environment["FERRY_INITIAL_PATH"]
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        if let initial {
            // 自动化验收时强制从指定目录开始，不恢复上次的标签。
            _tabStore = StateObject(wrappedValue: TabStore(initialPath: initial, ignoreSaved: true))
        } else {
            _tabStore = StateObject(wrappedValue: TabStore(initialPath: home))
        }
    }

    var body: some View {
        NavigationSplitView {
            sidebar
                .navigationSplitViewColumnWidth(min: 200, ideal: 220, max: 320)
        } detail: {
            VStack(spacing: 0) {
                FullDiskAccessBanner()
                if preferences.alwaysShowTabBar || tabStore.tabs.count > 1 {
                    tabBar
                    Divider()
                }
                if let tab = tabStore.selectedTab {
                    TabContentView(
                        browser: tab.browser,
                        loader: tab.loader,
                        isEditingPath: $isEditingPath
                    )
                } else {
                    Text("没有打开的标签")
                        .foregroundStyle(.secondary)
                }
            }
        }
        .sheet(isPresented: $showSearch) {
            SearchSheet { path in
                let parent = (path as NSString).deletingLastPathComponent
                if let tab = tabStore.selectedTab {
                    tab.browser.go(to: parent)
                    // 等新目录加载完再选中那个文件。
                    DispatchQueue.main.asyncAfter(deadline: .now() + 0.7) {
                        FileListRegistry.shared.active?.selectPath(path)
                    }
                }
            }
        }
        .onAppear {
            TabStore.Bridge.store = tabStore
            FullDiskAccess.shared.refresh()
            FocusedValuesBridge.shared.back = { tabStore.selectedTab?.browser.goBack() }
            FocusedValuesBridge.shared.forward = { tabStore.selectedTab?.browser.goForward() }
            FocusedValuesBridge.shared.up = { tabStore.selectedTab?.browser.goUp() }
            FocusedValuesBridge.shared.newTab = { tabStore.newTab() }
            FocusedValuesBridge.shared.closeTab = { tabStore.closeCurrent() }
            FocusedValuesBridge.shared.focusAddressBar = { isEditingPath = true }
            FocusedValuesBridge.shared.nextTab = { tabStore.selectNext() }
            FocusedValuesBridge.shared.previousTab = { tabStore.selectPrevious() }
            FocusedValuesBridge.shared.showSearch = { showSearch = true }
            FocusedValuesBridge.shared.undoTrash = {
                TrashUndo.shared.undoLast { restored, failures in
                    if !failures.isEmpty {
                        let alert = NSAlert()
                        alert.messageText = "有 \(failures.count) 个项目没能移回原位置"
                        alert.informativeText = failures.prefix(5).joined(separator: "\n")
                        alert.alertStyle = .warning
                        alert.addButton(withTitle: "好")
                        alert.runModal()
                    }
                    if restored > 0 {
                        tabStore.selectedTab?.loader.open(
                            path: tabStore.selectedTab?.browser.currentPath ?? ""
                        )
                    }
                }
            }
        }
    }

    // MARK: - 侧栏

    @ViewBuilder private var sidebar: some View {
        if let tab = tabStore.selectedTab {
            FolderTreeView(browser: tab.browser, volumes: volumes)
        }
    }

    // MARK: - 标签栏

    private var tabBar: some View {
        HStack(spacing: 4) {
            // 多标签平分宽度；只有一个标签时让它按内容宽度，不要拉成一条空槽。
            HStack(spacing: 2) {
                ForEach(tabStore.tabs) { tab in
                    tabButton(tab)
                        .frame(maxWidth: tabStore.tabs.count > 1 ? 240 : nil)
                }
            }
            .frame(maxWidth: tabStore.tabs.count > 1 ? .infinity : nil, alignment: .leading)
            Spacer(minLength: 0)
            Button { tabStore.newTab() } label: { Image(systemName: "plus") }
                .buttonStyle(.borderless).help("新建标签（⌘T）")
                .accessibilityLabel("新建标签")
        }
        .padding(.horizontal, 8).frame(height: 30)
        .background(Color(nsColor: .windowBackgroundColor))
        .contentShape(Rectangle())
        .onTapGesture(count: 2) { tabStore.newTab() }
    }

    private func tabButton(_ tab: TabStore.Tab) -> some View {
        TabBarButton(tab: tab, isSelected: tabStore.selectedID == tab.id,
                     title: preferences.displayName(names.name(tab.browser.currentPath)))
            .onTapGesture { tabStore.select(tab.id) }
            .gesture(TapGesture().modifiers(.control).onEnded { tabStore.close(tab.id) })
            .help(tab.browser.currentPath)
            .onDrag { NSItemProvider(object: tab.id.uuidString as NSString) }
            .dropDestination(for: String.self) { items, _ in
                guard let id = items.first.flatMap(UUID.init(uuidString:)) else { return false }
                tabStore.move(id, before: tab.id)
                return true
            }
            .contextMenu { Button("关闭标签") { tabStore.close(tab.id) } }
    }

}

/// 批量重命名请求：菜单/右键菜单发起，TabContentView 弹出面板。
struct BatchRenameRequest: Identifiable {
    let id = UUID()
    let names: [String]
    let directory: String
}

@MainActor
final class BatchRenameCoordinator: ObservableObject {
    static let shared = BatchRenameCoordinator()
    @Published var request: BatchRenameRequest?

    private init() {}

    /// 用当前选中的项目发起批量重命名。
    func startWithSelection() {
        guard let controller = FileListRegistry.shared.active,
              let directory = controller.currentDirectory
        else { return }
        let names = controller.selectedRows.map(\.name)
        guard names.count >= 1 else { return }
        request = BatchRenameRequest(names: names, directory: directory)
    }
}

/// 菜单命令用到的动作集合。
struct BrowserActions {
    let back: () -> Void
    let forward: () -> Void
    let up: () -> Void
}

private struct BrowserActionsKey: FocusedValueKey {
    typealias Value = BrowserActions
}

extension FocusedValues {
    var browserActions: BrowserActions? {
        get { self[BrowserActionsKey.self] }
        set { self[BrowserActionsKey.self] = newValue }
    }
}


/// 当前标签的详情区：单独成视图，才能 @ObservedObject 观察 loader/browser 的变化。
struct TabContentView: View {
    @ObservedObject var browser: BrowserState
    @ObservedObject var loader: DirectoryLoader
    @Binding var isEditingPath: Bool
    @StateObject private var operations = OperationCenter.shared
    @ObservedObject private var settings = AppSettings.shared
    @State private var goneNotice: String?
    @StateObject private var batchCoordinator = BatchRenameCoordinator.shared
    /// 选中项的路径，供右侧预览窗格使用。
    @State private var detailWidth: CGFloat = 560
    @State private var showLoading = false
    @State private var goneBanner: String?
    @State private var selection: [FileRow] = []

    var body: some View {
        VStack(spacing: 0) {
            content
            ProgressPanel(center: operations)
            if settings.showStatusBar {
                StatusBar(count: loader.rowCount, selection: selection, path: browser.currentPath,
                          sizes: FolderSizeStore.shared.sizes)
            }
        }
        .navigationTitle((browser.currentPath as NSString).lastPathComponent)
        .onChange(of: loader.isLoading) { _, loading in
            showLoading = false
            guard loading else { return }
            Task {
                try? await Task.sleep(nanoseconds: 300_000_000)
                if loader.isLoading && loader.rowCount == 0 { showLoading = true }
            }
        }
        .overlay(alignment: .bottom) {
            if let goneBanner {
                Text(goneBanner).font(.callout).padding(10)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 8))
                    .padding(12)
            }
        }
        .background {
            GeometryReader { proxy in
                Color.clear.onChange(of: proxy.size.width, initial: true) { _, width in detailWidth = width }
            }
        }
        .toolbar { navigationTools }
        .onAppear {
            prepareFolderSizes()
            loadIfNeeded()
        }
        .onChange(of: browser.generation) { _, _ in
            prepareFolderSizes()
            loadIfNeeded()
        }
        .onChange(of: loader.path) { _, _ in selection = [] }
        .onChange(of: loader.directoryGone) { _, gone in
            guard gone else { return }
            // 当前目录被删除或改名：退到上一级并提示。
            let gonePath = browser.currentPath
            if browser.parentPath != nil {
                browser.goUp()
                goneNotice = "「\((gonePath as NSString).lastPathComponent)」已被移动或删除，已退到上一级。"
            } else {
                goneNotice = "「\((gonePath as NSString).lastPathComponent)」已被移动或删除。"
            }
        }
        .sheet(item: $batchCoordinator.request) { request in
            BatchRenameSheet(names: request.names, directory: request.directory) { pairs in
                operations.batchRename(in: request.directory, pairs: pairs)
            }
        }
        .onChange(of: goneNotice) { _, notice in
            guard let notice else { return }
            goneNotice = nil
            goneBanner = notice
            Task {
                try? await Task.sleep(nanoseconds: 4_000_000_000)
                if goneBanner == notice { goneBanner = nil }
            }
        }
    }

    @ToolbarContentBuilder
    private var navigationTools: some ToolbarContent {
        ToolbarItemGroup(placement: .navigation) {
            Button("后退", systemImage: "chevron.left") { browser.goBack() }
                .disabled(!browser.canGoBack).help("后退（⌘[）")
            Button("前进", systemImage: "chevron.right") { browser.goForward() }
                .disabled(!browser.canGoForward).help("前进（⌘]）")
            Button("上一级", systemImage: "arrow.up") { browser.goUp() }
                .disabled(browser.parentPath == nil).help("上一级（⌘↑）")
        }
        ToolbarItem(placement: .principal) {
            AddressBarView(browser: browser, isEditing: $isEditingPath)
                .frame(width: max(150, min(820, detailWidth - 345)))
        }
        ToolbarItemGroup(placement: .primaryAction) {
            Picker("视图", selection: $settings.iconView) {
                Label("列表视图", systemImage: "list.bullet").tag(false)
                Label("图标视图", systemImage: "square.grid.2x2").tag(true)
            }.pickerStyle(.segmented).labelsHidden().help("切换列表与图标视图（⌥⌘1）")
            Toggle("预览窗格", systemImage: "sidebar.right", isOn: $settings.showPreview)
                .help("显示或隐藏预览窗格（⇧⌘P）")
            Button("搜索", systemImage: "magnifyingglass") { FocusedValuesBridge.shared.showSearch?() }
                .help("在个人目录中搜索（⌘F）")
        }
    }

    @ViewBuilder
    private var content: some View {
        if let message = loader.errorMessage {
            ContentUnavailableView {
                Label(message, systemImage: "lock.slash")
            } description: {
                Text(browser.currentPath).textSelection(.enabled)
            } actions: {
                Button("打开系统设置") { FullDiskAccess.shared.openSettings() }
                Button("重试") { loader.open(path: browser.currentPath) }
            }
        } else if loader.isLoading && loader.rowCount == 0 && showLoading {
            ProgressView().controlSize(.small).frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if loader.rowCount == 0 {
            ContentUnavailableView {
                Label("文件夹是空的", systemImage: "folder")
            } description: {
                Text("这里还没有任何项目。")
            }
        } else {
            HStack(spacing: 0) {
                if settings.iconView {
                    IconGridView(
                        loader: loader,
                        onEnterFolder: { path in browser.enter(folder: path) },
                        onOpenFile: { path in NSWorkspace.shared.open(URL(fileURLWithPath: path)) },
                        onSelectionChanged: { rows in selection = rows }
                    )
                } else {
                    FileListView(
                        browser: browser,
                        loader: loader,
                        onEnterFolder: { path in browser.enter(folder: path) },
                        onOpenFile: { path in NSWorkspace.shared.open(URL(fileURLWithPath: path)) },
                        operations: operations,
                        onRequestReload: { reloadAfterOperation() },
                        onSelectionChanged: { rows in selection = rows }
                    )
                }
                if settings.showPreview {
                    Divider()
                    PreviewPane(rows: selection)
                }
            }
        }
    }

    private func prepareFolderSizes() {
        FolderSizeStore.shared.prepare(for: browser.currentPath)
    }

    private func loadIfNeeded() {
        if loader.path != browser.currentPath {
            loader.open(path: browser.currentPath)
        }
    }

    /// 操作完成后重新读当前目录（阶段 5 会换成增量更新）。
    private func reloadAfterOperation() {
        loader.open(path: browser.currentPath)
    }
}

/// 底部状态栏：项数、选中汇总与当前卷可用空间。
struct StatusBar: View {
    let count: Int
    let selection: [FileRow]
    let path: String
    let sizes: [String: UInt64]
    @State private var available: Int64?

    private var selectionText: String {
        guard !selection.isEmpty else { return "\(count) 项" }
        let known = selection.compactMap { row in
            row.size ?? sizes[row.path]
        }
        let summary = known.count == selection.count ? "，\(FileListController.formatSize(known.reduce(0, +)))" : ""
        return "已选 \(selection.count) 项，共 \(count) 项\(summary)"
    }

    var body: some View {
        Divider()
        HStack {
            Text(selectionText)
            Spacer()
            if let available { Text("可用 \(FileListController.formatSize(UInt64(max(0, available))))") }
        }
        .font(.caption).foregroundStyle(.secondary)
        .padding(.horizontal, 12).frame(height: 22)
        .task(id: path) {
            available = nil
            let path = path
            let value = await Task.detached(priority: .utility) { () -> Int64? in
                var url = URL(fileURLWithPath: path)
                while url.path != "/" && !FileManager.default.fileExists(atPath: url.path) { url.deleteLastPathComponent() }
                return (try? url.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey]).volumeAvailableCapacityForImportantUsage)
            }.value
            if !Task.isCancelled { available = value }
        }
    }
}

/// 标签：平分宽度，关闭按钮只在悬停或选中时出现。
private struct TabBarButton: View {
    let tab: TabStore.Tab
    let isSelected: Bool
    let title: String
    @State private var hovering = false
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: "xmark")
                .font(.system(size: 9, weight: .semibold))
                .foregroundStyle(.secondary)
                .opacity(isSelected || hovering ? 1 : 0)
                .onTapGesture { TabStore.Bridge.store?.close(tab.id) }
                .accessibilityLabel("关闭标签")
                .help("关闭标签（⌘W）").accessibilityLabel("关闭标签")
            Image(systemName: "folder").font(.system(size: 10)).foregroundStyle(.secondary)
            Text(title).font(.system(size: 11)).lineLimit(1).truncationMode(.middle)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 8).padding(.vertical, 4)
        .frame(maxWidth: 240)
        .background(isSelected ? AnyShapeStyle(.quaternary) : AnyShapeStyle(.clear),
                    in: RoundedRectangle(cornerRadius: 6))
        .contentShape(Rectangle())
        .onHover { hovering = $0 }
    }
}
