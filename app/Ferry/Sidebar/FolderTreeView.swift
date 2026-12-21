import AppKit
import SwiftUI

@MainActor
final class FolderNames: ObservableObject {
    static let shared = FolderNames()
    @Published private var cache: [String: String] = [:]
    private var pending = Set<String>()

    func name(_ path: String) -> String {
        // 根目录固定叫「启动磁盘」：displayName(atPath: "/") 返回的是电脑名。
        if path == "/" { return "启动磁盘" }
        if let cached = cache[path] { return cached }
        if pending.insert(path).inserted {
            Task {
                let display = await Task.detached(priority: .utility) {
                    FileManager.default.displayName(atPath: path)
                }.value
                pending.remove(path)
                if cache.count >= 4096 { cache.removeAll() }
                cache[path] = display
            }
        }
        // 先显示末段，后台取到系统显示名后再刷新。
        return (path as NSString).lastPathComponent
    }
}

struct FolderTreeView: NSViewRepresentable {
    @ObservedObject var browser: BrowserState
    @ObservedObject var volumes: MountedVolumes
    @ObservedObject private var settings = AppSettings.shared

    func makeCoordinator() -> FolderTreeController { FolderTreeController() }
    func makeNSView(context: Context) -> NSScrollView { context.coordinator.scroll }
    func updateNSView(_ view: NSScrollView, context: Context) {
        let favorites = SidebarItem.defaults().filter { settings.sidebarFavorites.contains($0.id) }
        let locations = volumes.items.filter { settings.sidebarShowVolumes || $0.path == "/" }
        context.coordinator.update(browser, favorites: favorites, locations: locations, settings: settings)
    }
}

private final class Branch: NSObject {
    let title: String
    let symbol: String
    let path: String?
    let folder: Bool
    /// 系统卷图标（外接盘、磁盘映像）；为空时用 SF Symbol。
    let image: NSImage?
    var children: [Branch]?
    init(_ title: String, symbol: String = "folder", path: String? = nil, folder: Bool = false,
         image: NSImage? = nil, children: [Branch]? = nil) {
        self.title = title
        self.symbol = symbol
        self.path = path
        self.folder = folder
        self.image = image
        self.children = children
    }
}

/// 源列表样式把展开三角画在行顶部，比居中排列的图标和文字高约 7pt；这里把它挪到行中心。
private final class FolderOutlineView: NSOutlineView {
    override func frameOfOutlineCell(atRow row: Int) -> NSRect {
        var frame = super.frameOfOutlineCell(atRow: row)
        guard !frame.isEmpty else { return frame }
        frame.origin.y += rect(ofRow: row).midY - frame.midY
        return frame
    }
}

@MainActor
final class FolderTreeController: NSObject, NSOutlineViewDataSource, NSOutlineViewDelegate {
    let scroll = NSScrollView()
    private let outline = FolderOutlineView()
    private var groups: [Branch] = []
    private var shortcuts: [Branch] = []
    private var roots: [Branch] = []
    private weak var browser: BrowserState?
    private var target = ""
    private var follow = true
    private var hidden = false
    private var config: [String] = []
    private var showTree = false
    private var syncing = false
    private var generation = 0
    private var preferTree = false

    override init() {
        super.init()
        let column = NSTableColumn(identifier: .init("sidebar"))
        column.resizingMask = .autoresizingMask
        outline.addTableColumn(column)
        outline.outlineTableColumn = column
        outline.headerView = nil
        outline.style = .sourceList
        outline.rowSizeStyle = .default
        outline.allowsMultipleSelection = false
        outline.dataSource = self
        outline.delegate = self
        outline.target = self
        outline.action = #selector(clicked)
        scroll.documentView = outline
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
    }

    func update(_ browser: BrowserState, favorites: [SidebarItem], locations: [VolumeItem], settings: AppSettings) {
        let next = (favorites.map { "\($0.path)|\($0.title)" } + locations.map { "\($0.path)|\($0.title)" })
        let rebuild = groups.isEmpty || config != next || hidden != settings.showHidden || showTree != settings.sidebarShowTree
        guard rebuild || self.browser !== browser || target != browser.currentPath || follow != settings.treeAutoReveal else { return }
        self.browser = browser
        target = browser.currentPath
        follow = settings.treeAutoReveal
        if rebuild {
            syncing = true
            generation += 1
            let collapsed = Set(groups.filter { !outline.isItemExpanded($0) }.map(\.title))
            config = next
            hidden = settings.showHidden
            showTree = settings.sidebarShowTree
            groups = []
            shortcuts = []
            if !favorites.isEmpty {
                let nodes = favorites.map { Branch($0.title, symbol: $0.systemImage, path: $0.path) }
                shortcuts += nodes
                groups.append(Branch("个人收藏", children: nodes))
            }
            if !locations.isEmpty {
                // 卷用系统图标（后台取好的 NSImage），和 Finder 边栏一致。
                let nodes = locations.map {
                    Branch($0.title, symbol: $0.systemImage, path: $0.path, image: $0.icon)
                }
                shortcuts += nodes
                groups.append(Branch("位置", children: nodes))
            }
            roots = showTree ? [Branch("个人目录", path: NSHomeDirectory(), folder: true), Branch("启动磁盘", path: "/", folder: true)] : []
            if showTree { groups.append(Branch("文件夹", children: roots)) }
            outline.reloadData()
            for group in groups where !collapsed.contains(group.title) { outline.expandItem(group) }
            syncing = false
        }
        reveal()
    }

    private func reveal() {
        syncing = true
        defer { syncing = false }
        let shortcut = shortcuts.first { $0.path == target }
        var match: Branch?
        // 用户点的是文件夹树里的节点就留在树里，别跳回「个人收藏」里同路径的快捷项（反之亦然）。
        if preferTree, let node = treeMatch() { match = node }
        else if let shortcut { match = shortcut }
        else { match = treeMatch() }
        let row = match.map { outline.row(forItem: $0) } ?? -1
        if row >= 0 {
            outline.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
            outline.scrollRowToVisible(row)
        } else { outline.deselectAll(nil) }
    }

    /// 在「文件夹」树里找到目标路径的节点（必要时逐级展开）。
    private func treeMatch() -> Branch? {
        guard var current = roots.first(where: { $0.path == "/" || target.hasPrefix(($0.path ?? "") + "/") || $0.path == target }) else { return nil }
        while let path = current.path, path != target {
            if !outline.isItemExpanded(current) {
                guard follow && outline.row(forItem: current) >= 0 else { break }
                outline.expandItem(current)
            }
            if current.children == nil { load(current); break }
            guard let child = current.children?.first(where: { $0.path == target || target.hasPrefix(($0.path ?? "") + "/") }) else { break }
            current = child
        }
        return current.path == target ? current : nil
    }

    private func load(_ node: Branch) {
        guard node.folder, node.children == nil, let path = node.path else { return }
        node.children = []
        Task { [weak self, hidden, generation] in
            let items = await Task.detached(priority: .userInitiated) {
                childFolders(path, hidden: hidden).map { ($0, FileManager.default.displayName(atPath: $0)) }
            }.value
            guard let self, generation == self.generation else { return }
            node.children = items.map { Branch($0.1, path: $0.0, folder: true) }
            syncing = true
            outline.reloadItem(node, reloadChildren: true)
            syncing = false
            reveal()
        }
    }

    func outlineView(_ outlineView: NSOutlineView, numberOfChildrenOfItem item: Any?) -> Int {
        guard let node = item as? Branch else { return groups.count }
        return node.children?.count ?? 0
    }
    func outlineView(_ outlineView: NSOutlineView, child index: Int, ofItem item: Any?) -> Any {
        ((item as? Branch)?.children ?? groups)[index]
    }
    func outlineView(_ outlineView: NSOutlineView, isItemExpandable item: Any) -> Bool {
        guard let node = item as? Branch else { return false }
        return node.path == nil || (node.folder && node.children?.isEmpty != true)
    }
    func outlineView(_ outlineView: NSOutlineView, isGroupItem item: Any) -> Bool { (item as? Branch)?.path == nil }
    func outlineView(_ outlineView: NSOutlineView, shouldSelectItem item: Any) -> Bool { (item as? Branch)?.path != nil }
    func outlineViewItemWillExpand(_ notification: Notification) {
        if let node = notification.userInfo?["NSObject"] as? Branch { load(node) }
    }
    func outlineViewSelectionDidChange(_ notification: Notification) {
        if !syncing { navigate(outline.selectedRow) }
    }
    @objc private func clicked() { navigate(outline.clickedRow) }
    private func navigate(_ row: Int) {
        guard row >= 0, let node = outline.item(atRow: row) as? Branch, let path = node.path else { return }
        preferTree = node.folder
        guard path != browser?.currentPath else { return }
        browser?.go(to: path)
    }
    func outlineView(_ outlineView: NSOutlineView, viewFor tableColumn: NSTableColumn?, item: Any) -> NSView? {
        guard let node = item as? Branch else { return nil }
        let field = NSTextField(labelWithString: node.title)
        field.lineBreakMode = .byTruncatingMiddle
        guard node.path != nil else {
            field.font = .preferredFont(forTextStyle: .caption1)
            field.textColor = .secondaryLabelColor
            return field
        }
        let icon = node.image ?? NSImage(systemSymbolName: node.symbol, accessibilityDescription: node.title) ?? NSImage()
        let image = NSImageView(image: icon)
        if node.image == nil { image.contentTintColor = .controlAccentColor }
        image.imageScaling = .scaleProportionallyDown
        image.translatesAutoresizingMaskIntoConstraints = false
        image.widthAnchor.constraint(equalToConstant: 16).isActive = true
        image.heightAnchor.constraint(equalToConstant: 16).isActive = true
        image.setContentHuggingPriority(.required, for: .horizontal)
        let row = NSStackView(views: [image, field])
        row.spacing = 6
        row.toolTip = node.path
        return row
    }
}

// 隐藏目录沿用 Rust 的补全接口，避免增加跨语言接口。
private func childFolders(_ path: String, hidden: Bool) -> [String] {
    var paths = listSubdirectories(path: path, limit: 500)
    if hidden {
        let matches = completePath(input: path == "/" ? "/." : path + "/.", cwd: path, limit: 500)
        paths += matches.filter { $0.hasSuffix("/") }.map { String($0.dropLast()) }
        paths.sort { $0.localizedStandardCompare($1) == .orderedAscending }
    }
    return paths
}

/// 一个挂载的卷：路径、显示名与系统给的卷图标。
struct VolumeItem: Identifiable, Equatable {
    let path: String
    let title: String
    let icon: NSImage?
    var id: String { path }
    var systemImage: String { path == "/" ? "internaldrive" : "externaldrive" }
    static func == (a: VolumeItem, b: VolumeItem) -> Bool { a.path == b.path && a.title == b.title }
}

@MainActor
final class MountedVolumes: ObservableObject {
    @Published private(set) var items: [VolumeItem] = []
    private var loading: Task<Void, Never>?

    init() {
        let center = NSWorkspace.shared.notificationCenter
        for event in [NSWorkspace.didMountNotification, NSWorkspace.didUnmountNotification, NSWorkspace.didRenameVolumeNotification] {
            center.addObserver(self, selector: #selector(refresh), name: event, object: nil)
        }
        refresh()
    }

    @objc private func refresh() {
        loading?.cancel()
        loading = Task { [weak self] in
            let result = await Task.detached(priority: .utility) { () -> [VolumeItem] in
                let keys: Set<URLResourceKey> = [.volumeNameKey, .volumeIsInternalKey, .volumeIsLocalKey, .volumeIsRemovableKey]
                let urls = FileManager.default.mountedVolumeURLs(includingResourceValuesForKeys: Array(keys), options: .skipHiddenVolumes) ?? []
                return urls.compactMap { url -> VolumeItem? in
                    let values = try? url.resourceValues(forKeys: keys)
                    let network = values?.volumeIsLocal == false
                    guard url.path == "/" || network || values?.volumeIsInternal == false || values?.volumeIsRemovable == true else { return nil }
                    // 外接盘和磁盘映像用系统给的卷图标（和 Finder 边栏一致），
                    // 读图标是磁盘访问，所以也在这个后台任务里做。
                    let image = NSWorkspace.shared.icon(forFile: url.path)
                    // 根卷的 volumeName 是电脑名，侧栏统一显示「启动磁盘」。
                    let title = url.path == "/" ? "启动磁盘" : (values?.volumeName ?? url.lastPathComponent)
                    return VolumeItem(path: url.path, title: title, icon: image)
                }
            }.value
            if !Task.isCancelled { self?.items = result }
        }
    }
}
