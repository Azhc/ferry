import AppKit
import SwiftUI

/// 左侧文件夹树：NSOutlineView，节点懒加载，只列文件夹。
///
/// 当前目录变化时自动逐级展开并选中对应节点。
@MainActor
final class FolderTreeController: NSObject {
    let outlineView = NSOutlineView()
    let scrollView = NSScrollView()

    /// 根节点（每个挂载卷一个 + 个人目录）。
    private var roots: [TreeNode] = []
    /// 路径 → 节点，避免重复加载。
    private var nodeIndex: [String: TreeNode] = [:]
    private var onSelect: ((String) -> Void)?

    private static let columnID = NSUserInterfaceItemIdentifier("name")

    override init() {
        super.init()
        setup()
    }

    private func setup() {
        let column = NSTableColumn(identifier: Self.columnID)
        column.title = "文件夹"
        column.width = 180
        outlineView.addTableColumn(column)
        outlineView.outlineTableColumn = column
        outlineView.headerView = nil
        outlineView.rowHeight = 22
        outlineView.style = .sourceList
        outlineView.indentationPerLevel = 14
        outlineView.dataSource = self
        outlineView.delegate = self
        outlineView.autoresizesOutlineColumn = false

        scrollView.documentView = outlineView
        scrollView.hasVerticalScroller = true
        scrollView.autohidesScrollers = true
        scrollView.drawsBackground = false
        scrollView.borderType = .noBorder

        reloadRoots()
    }

    func configure(onSelect: @escaping (String) -> Void) {
        self.onSelect = onSelect
    }

    private func reloadRoots() {
        let home = NSHomeDirectory()
        roots = [TreeNode(path: home, title: "个人目录"), TreeNode(path: "/", title: "启动磁盘")]
        for node in roots { nodeIndex[node.path] = node }
        outlineView.reloadData()
    }

    /// 当前目录变化：展开到该路径并选中。
    func reveal(path: String) {
        let standardized = (path as NSString).standardizingPath
        // 逐级找到属于树的祖先。
        var chain: [String] = []
        var current = standardized
        while current != "/" && !current.isEmpty {
            chain.append(current)
            let parent = (current as NSString).deletingLastPathComponent
            if parent == current { break }
            current = parent
        }
        chain.append("/")
        chain.reverse()

        var node: TreeNode?
        for pathInChain in chain {
            let target = nodeIndex[pathInChain] ?? makeNode(path: pathInChain)
            guard let target else { continue }
            if !target.childrenLoaded {
                loadChildren(target)
            }
            if !outlineView.isItemExpanded(target) {
                outlineView.expandItem(target)
            }
            node = target
        }
        guard let node else { return }
        let row = outlineView.row(forItem: node)
        if row >= 0 {
            outlineView.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
            outlineView.scrollRowToVisible(row)
        }
    }

    private func makeNode(path: String) -> TreeNode? {
        if let existing = nodeIndex[path] { return existing }
        // 只建节点，不做 `fileExists`：那是磁盘访问，主线程不能碰。
        // 路径不存在时展开后自然没有子项。
        let node = TreeNode(path: path, title: (path as NSString).lastPathComponent)
        nodeIndex[path] = node
        return node
    }

    /// 展开节点：读子目录是磁盘访问，放到后台队列，读完回主线程填树。
    private func loadChildren(_ node: TreeNode) {
        guard !node.childrenLoaded else { return }
        node.childrenLoaded = true
        let path = node.path
        let hidden = AppSettings.shared.showHidden
        Task { [weak self] in
            let paths = await Task.detached { childFolders(path, hidden: hidden) }.value
            self?.applyChildren(paths, to: node)
        }
    }

    private func applyChildren(_ paths: [String], to node: TreeNode) {
        node.children = paths.compactMap { childPath in
            if let existing = nodeIndex[childPath] {
                existing.parent = node
                return existing
            }
            let child = TreeNode(
                path: childPath,
                title: (childPath as NSString).lastPathComponent
            )
            child.parent = node
            nodeIndex[childPath] = child
            return child
        }
    }
}

/// 树节点。
final class TreeNode: NSObject {
    let path: String
    let title: String
    weak var parent: TreeNode?
    var children: [TreeNode] = []
    var childrenLoaded = false

    init(path: String, title: String) {
        self.path = path
        self.title = title
    }
}

extension FolderTreeController: NSOutlineViewDataSource {
    func outlineView(_ outlineView: NSOutlineView, numberOfChildrenOfItem item: Any?) -> Int {
        guard let node = item as? TreeNode else { return roots.count }
        return node.children.count
    }

    func outlineView(_ outlineView: NSOutlineView, child index: Int, ofItem item: Any?) -> Any {
        guard let node = item as? TreeNode else { return roots[index] }
        return node.children[index]
    }

    func outlineView(_ outlineView: NSOutlineView, isItemExpandable item: Any) -> Bool {
        guard let node = item as? TreeNode else { return false }
        // 未加载时乐观地认为可展开，交给 expandItem 触发加载。
        return !node.childrenLoaded || !node.children.isEmpty
    }
}

extension FolderTreeController: NSOutlineViewDelegate {
    func outlineView(
        _ outlineView: NSOutlineView,
        viewFor tableColumn: NSTableColumn?,
        item: Any
    ) -> NSView? {
        guard let node = item as? TreeNode else { return nil }
        let identifier = NSUserInterfaceItemIdentifier("FolderCell")
        let cell: NSTableCellView
        if let reused = outlineView.makeView(withIdentifier: identifier, owner: self) as? NSTableCellView {
            cell = reused
        } else {
            cell = NSTableCellView()
            cell.identifier = identifier
            let imageView = NSImageView()
            imageView.translatesAutoresizingMaskIntoConstraints = false
            imageView.image = NSWorkspace.shared.icon(for: .folder)
            imageView.imageScaling = .scaleProportionallyDown
            cell.addSubview(imageView)
            cell.imageView = imageView

            let textField = NSTextField(labelWithString: "")
            textField.translatesAutoresizingMaskIntoConstraints = false
            textField.font = .systemFont(ofSize: 12)
            textField.lineBreakMode = .byTruncatingMiddle
            cell.addSubview(textField)
            cell.textField = textField

            NSLayoutConstraint.activate([
                imageView.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 2),
                imageView.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
                imageView.widthAnchor.constraint(equalToConstant: 14),
                imageView.heightAnchor.constraint(equalToConstant: 14),
                textField.leadingAnchor.constraint(equalTo: imageView.trailingAnchor, constant: 5),
                textField.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -2),
                textField.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
            ])
        }
        cell.textField?.stringValue = node.title
        return cell
    }

    func outlineViewItemWillExpand(_ notification: Notification) {
        guard let node = notification.userInfo?["NSObject"] as? TreeNode else { return }
        if !node.childrenLoaded {
            loadChildren(node)
        }
    }

    func outlineViewSelectionDidChange(_ notification: Notification) {
        let row = outlineView.selectedRow
        guard row >= 0, let node = outlineView.item(atRow: row) as? TreeNode else { return }
        onSelect?(node.path)
    }
}

/// SwiftUI 包装。
struct FolderTreeView: NSViewRepresentable {
    @ObservedObject var browser: BrowserState

    func makeCoordinator() -> FolderTreeController {
        FolderTreeController()
    }

    func makeNSView(context: Context) -> NSScrollView {
        context.coordinator.configure { path in
            browser.go(to: path)
        }
        return context.coordinator.scrollView
    }

    func updateNSView(_ nsView: NSScrollView, context: Context) {
        context.coordinator.configure { path in
            browser.go(to: path)
        }
        if AppSettings.shared.treeAutoReveal { context.coordinator.reveal(path: browser.currentPath) }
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

@MainActor
final class MountedVolumes: ObservableObject {
    @Published private(set) var items: [SidebarItem] = []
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
            let result = await Task.detached(priority: .utility) { () -> [SidebarItem] in
                let keys: Set<URLResourceKey> = [.volumeNameKey, .volumeIsInternalKey, .volumeIsLocalKey, .volumeIsRemovableKey]
                let urls = FileManager.default.mountedVolumeURLs(includingResourceValuesForKeys: Array(keys), options: .skipHiddenVolumes) ?? []
                return urls.compactMap { url in
                    let values = try? url.resourceValues(forKeys: keys)
                    let network = values?.volumeIsLocal == false
                    guard url.path == "/" || network || values?.volumeIsInternal == false || values?.volumeIsRemovable == true else { return nil }
                    let icon = url.path == "/" ? "internaldrive" : (network ? "network" : "externaldrive")
                    return SidebarItem(id: url.path, title: values?.volumeName ?? url.lastPathComponent,
                                       systemImage: icon, path: url.path)
                }
            }.value
            if !Task.isCancelled { self?.items = result }
        }
    }
}
