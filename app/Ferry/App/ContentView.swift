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
    @State private var favoriteSelection: String?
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

    private var sidebarItems: [SidebarItem] {
        SidebarItem.defaults().filter { preferences.sidebarFavorites.contains($0.id) }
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

    private var sidebar: some View {
        VStack(spacing: 0) {
            List(sidebarItems, selection: $favoriteSelection) { item in
                Label(item.title, systemImage: item.systemImage)
                    .tag(item.id)
            }
            .frame(height: CGFloat(sidebarItems.count * 30 + 16))
            .listStyle(.sidebar)
            .onChange(of: favoriteSelection) { _, newValue in
                guard let newValue,
                      let item = sidebarItems.first(where: { $0.id == newValue })
                else { return }
                tabStore.selectedTab?.browser.go(to: item.path)
            }

            ForEach(volumes.items.filter { preferences.sidebarShowVolumes || $0.path == "/" }) { volume in
                Button { tabStore.selectedTab?.browser.go(to: volume.path) } label: {
                    Label(volume.title, systemImage: volume.systemImage)
                }.buttonStyle(.plain).padding(.vertical, 5)
            }
            if preferences.sidebarShowTree {
            Divider()
            HStack {
                Text("文件夹")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(.secondary)
                Spacer()
            }
            .padding(.horizontal, 12)
            .padding(.top, 6)
            .padding(.bottom, 2)

            if let tab = tabStore.selectedTab {
                FolderTreeView(browser: tab.browser).id(preferences.showHidden)
            }
            } else { Spacer() }
        }
    }

    // MARK: - 标签栏

    private var tabBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 2) {
                ForEach(tabStore.tabs) { tab in
                    tabButton(tab)
                }
                Button {
                    tabStore.newTab()
                } label: {
                    Image(systemName: "plus")
                        .font(.system(size: 10, weight: .semibold))
                }
                .buttonStyle(.borderless)
                .padding(.leading, 4)
                .help("新建标签（⌘T）")
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
        }
        .frame(height: 30)
    }

    private func tabButton(_ tab: TabStore.Tab) -> some View {
        let isSelected = tabStore.selectedID == tab.id
        return HStack(spacing: 4) {
            Image(systemName: "folder")
                .font(.system(size: 10))
            Text((tab.browser.currentPath as NSString).lastPathComponent)
                .font(.system(size: 11))
                .lineLimit(1)
            Button {
                tabStore.close(tab.id)
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 8, weight: .bold))
            }
            .buttonStyle(.borderless)
            .opacity(isSelected ? 1 : 0.5)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(
            RoundedRectangle(cornerRadius: 5)
                .fill(isSelected ? Color(nsColor: .selectedContentBackgroundColor).opacity(0.25)
                                 : Color.clear)
        )
        .contentShape(Rectangle())
        .onTapGesture { tabStore.select(tab.id) }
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
    @State private var selection: [FileRow] = []

    var body: some View {
        VStack(spacing: 0) {
            content
            ProgressPanel(center: operations)
            if settings.showStatusBar {
                Divider()
                Text("\(loader.rowCount) 项").font(.caption).foregroundStyle(.secondary)
                    .padding(.horizontal, 12).frame(maxWidth: .infinity, minHeight: 22, alignment: .leading)
            }
        }
        .navigationTitle((browser.currentPath as NSString).lastPathComponent)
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
        .alert("文件夹已不可用", isPresented: Binding(
            get: { goneNotice != nil },
            set: { if !$0 { goneNotice = nil } }
        )) {
            Button("好", role: .cancel) { goneNotice = nil }
        } message: {
            Text(goneNotice ?? "")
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
            VStack(spacing: 12) {
                Image(systemName: "lock.slash")
                    .font(.system(size: 40))
                    .foregroundStyle(.secondary)
                Text(message)
                    .font(.title3)
                Text(browser.currentPath)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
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
                        .frame(minWidth: 220, idealWidth: 300, maxWidth: 460)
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
