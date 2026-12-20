import AppKit
import Quartz
import UniformTypeIdentifiers
import SwiftUI

/// 文件列表的 AppKit 实现：NSTableView 详细信息视图。
///
/// 为什么不用 SwiftUI 的 Table：10 万行、列宽拖动、行内重命名、拖拽这些
/// 在 NSTableView 上更稳，Finder 本身也是 AppKit。
@MainActor
final class FileListController: NSObject {
    let tableView = FileListTableView()
    let scrollView = NSScrollView()

    private var loader: DirectoryLoader?
    private var onEnterFolder: ((String) -> Void)?
    private var onOpenFile: ((String) -> Void)?
    private var sortHandler: ((FfiSortColumn, Bool) -> Void)?
    private var currentSort: (column: FfiSortColumn, ascending: Bool) = (.name, true)
    /// 阶段 4：选中变化、剪贴板、重命名等回调。
    private var onSelectionChanged: (([FileRow]) -> Void)?
    private var onCopy: (([FileRow]) -> Void)?
    private var onCut: (([FileRow]) -> Void)?
    private var onPaste: (() -> Void)?
    private var onMoveHere: (() -> Void)?
    private var onRename: ((FileRow, String) -> Void)?
    private var onTrash: (([FileRow]) -> Void)?
    private var onDeletePermanently: (([FileRow]) -> Void)?
    private var onNewFolder: (() -> Void)?
    /// 正在做行内重命名的行（-1 表示没有）。
    private var editingRow: Int = -1
    /// 已应用到表格上的 loader.revision，用来跳过重复刷新。
    private var appliedRevision: Int = -1
    private var appliedFormat: [String] = []

    func applyFormat(_ settings: AppSettings) {
        let format = [settings.rowDensity.rawValue, settings.dateStyle.rawValue, settings.sizeUnit.rawValue,
                      settings.folderSizeMode.rawValue, String(settings.showExtensions)]
        guard format != appliedFormat else { return }
        let modeChanged = !appliedFormat.isEmpty && appliedFormat[3] != format[3]
        appliedFormat = format
        tableView.rowHeight = settings.rowHeight
        reloadVisibleRows()
        if modeChanged {
            DispatchQueue.main.async { [weak self] in
                FolderSizeStore.shared.cancel()
                self?.prefetchFolderSizesIfNeeded()
            }
        }
    }
    /// 上次刷新时表格的行数，行数变了要整表刷新。
    private var appliedRowCount: Int = -1
    /// 上一次应用的模型版本号，用来校验增量事件是否连续。
    private var appliedModelVersion: UInt64 = 0
    /// 选中项的路径快照。
    ///
    /// 必须在选中变化时就记下来：增量刷新后行号会位移，
    /// 那时再用旧行号去查新数据会指到别的文件。
    private var selectedPaths: [String] = []
    /// 正在应用增量变化，期间的选中变化不要覆盖快照。
    private var isApplyingChanges = false
    /// 已应用到表格上的文件夹大小 revision。
    private var appliedSizeRevision: Int = -1

    /// 阶段 6：空格 Quick Look。
    private let quickLook = QuickLookPanelController()
    /// 拖入文件后的回调：(源路径, 目标目录, 是否复制)。
    private var onDropFiles: (([String], String, Bool) -> Void)?
    /// 监听标签变化，刷新可见行的色点。
    /// 一次拖放里源目录的路径（`fileExists` 是磁盘访问：每次拖放只算一次，按拖放会话缓存）。
    private var dragSourceDirsCache: (sequence: Int, dirs: [String])?
    private var tagObserver: NSObjectProtocol?
    private var clipboardObserver: NSObjectProtocol?
    private var iconObserver: NSObjectProtocol?

    private static let columns: [(id: String, title: String, width: CGFloat)] = [
        ("name", "名称", 320),
        ("modified", "修改日期", 150),
        ("kind", "类型", 120),
        ("size", "大小", 80),
    ]

    override init() {
        super.init()
        setupTable()
        quickLook.list = self
        tagObserver = NotificationCenter.default.addObserver(
            forName: TagStore.didChange, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.reloadVisibleTags()
            }
        }
        // 软件包图标在后台取到后重画可见行。
        iconObserver = NotificationCenter.default.addObserver(
            forName: IconCache.didLoadIcon, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.reloadVisibleRows()
            }
        }
        // 剪贴板变化时刷新可见行，让被剪切的行立刻变淡。
        clipboardObserver = NotificationCenter.default.addObserver(
            forName: Clipboard.didChange, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                let cut = Clipboard.shared.cutPaths
                self.tableView.enumerateAvailableRowViews { view, row in
                    view.alphaValue = self.loader?.row(at: row).map { cut.contains($0.path) } == true ? 0.5 : 1
                }
            }
        }
        FileListRegistry.shared.register(self)
    }

    deinit {
        if let tagObserver {
            NotificationCenter.default.removeObserver(tagObserver)
        }
        if let clipboardObserver {
            NotificationCenter.default.removeObserver(clipboardObserver)
        }
        if let iconObserver {
            NotificationCenter.default.removeObserver(iconObserver)
        }
    }

    @objc private func toggleColumn(_ sender: NSMenuItem) {
        guard let column = sender.representedObject as? NSTableColumn, column.identifier.rawValue != "name" else { return }
        column.isHidden.toggle()
        sender.state = column.isHidden ? .off : .on
        tableView.sizeToFit()
    }

    private func setupTable() {
        for spec in Self.columns {
            let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier(spec.id))
            column.title = spec.title
            column.width = spec.width
            column.minWidth = spec.id == "name" ? 116 : 60
            column.resizingMask = spec.id == "name" ? [.userResizingMask, .autoresizingMask] : .userResizingMask
            if spec.id == "size" { column.headerCell.alignment = .right }
            column.sortDescriptorPrototype = NSSortDescriptor(
                key: spec.id, ascending: true
            )
            tableView.addTableColumn(column)
        }

        tableView.dataSource = self
        tableView.delegate = self
        // 不用系统交替背景：macOS 26 会把列表下方的空白区域也铺成条纹，
        // 看起来像有一堆空行。改用 FileRowView 只给真实的行上色。
        tableView.usesAlternatingRowBackgroundColors = false
        tableView.rowHeight = AppSettings.shared.rowHeight
        tableView.usesAutomaticRowHeights = false
        tableView.allowsMultipleSelection = true
        tableView.allowsColumnReordering = true
        tableView.allowsColumnResizing = true
        tableView.style = .inset
        tableView.columnAutoresizingStyle = .reverseSequentialColumnAutoresizingStyle
        tableView.target = self
        tableView.doubleAction = #selector(handleDoubleClick)
        tableView.menu = makeContextMenu()

        scrollView.documentView = tableView
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = true
        scrollView.autohidesScrollers = true
        scrollView.borderType = .noBorder

        // 恢复上次的列宽与排序列。
        tableView.autosaveName = "FerryFileList2"
        tableView.autosaveTableColumns = true
        let menu = NSMenu()
        for column in tableView.tableColumns {
            let item = menu.addItem(withTitle: column.title, action: #selector(toggleColumn(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = column
            item.state = column.isHidden ? .off : .on
            item.isEnabled = column.identifier.rawValue != "name"
        }
        menu.autoenablesItems = false
        tableView.headerView?.menu = menu

        tableView.keyHandler = { [weak self] event in
            self?.handleKey(event) ?? false
        }
        tableView.onCopy = { [weak self] in self?.performCopy() }
        tableView.onCut = { [weak self] in self?.performCut() }
        tableView.onPaste = { [weak self] in self?.performPaste() }
        tableView.onMoveHere = { [weak self] in self?.performMoveHere() }

        // 阶段 6：拖拽。列表既能拖出（Finder/桌面），也能接收拖入。
        tableView.registerForDraggedTypes([.fileURL])
        tableView.setDraggingSourceOperationMask([.copy, .move], forLocal: true)
        tableView.setDraggingSourceOperationMask([.copy, .move], forLocal: false)

        // 空格：Quick Look 面板。响应链上的控制方法转发到 quickLook。
        tableView.acceptsPreviewControl = { [weak self] in self?.quickLook != nil }
        tableView.beginPreviewControl = { [weak self] in
            QLPreviewPanel.shared()?.dataSource = self?.quickLook
            QLPreviewPanel.shared()?.delegate = self?.quickLook
        }
        tableView.endPreviewControl = {
            QLPreviewPanel.shared()?.dataSource = nil
            QLPreviewPanel.shared()?.delegate = nil
        }
    }

    /// 处理键盘快捷键；返回 true 表示已消费。
    private func handleKey(_ event: NSEvent) -> Bool {
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)

        if let action = AppSettings.shared.fileKey(event) {
            guard !selectedRows.isEmpty else { return false }
            switch action {
            case .rename: beginRename()
            case .open: openSelection()
            case .trash: onTrash?(selectedRows)
            case .delete: onDeletePermanently?(selectedRows)
            }
            return true
        }
        // 空格：Quick Look 预览（macOS 通用习惯）。
        if event.keyCode == 49 && flags.isEmpty {
            quickLook.toggle()
            return true
        }
        return false
    }

    func configure(
        loader: DirectoryLoader,
        sort: (FfiSortColumn, Bool),
        onEnterFolder: @escaping (String) -> Void,
        onOpenFile: @escaping (String) -> Void,
        onSort: @escaping (FfiSortColumn, Bool) -> Void,
        onSelectionChanged: (([FileRow]) -> Void)? = nil,
        onCopy: (([FileRow]) -> Void)? = nil,
        onCut: (([FileRow]) -> Void)? = nil,
        onPaste: (() -> Void)? = nil,
        onMoveHere: (() -> Void)? = nil,
        onRename: ((FileRow, String) -> Void)? = nil,
        onTrash: (([FileRow]) -> Void)? = nil,
        onDeletePermanently: (([FileRow]) -> Void)? = nil,
        onNewFolder: (() -> Void)? = nil,
        onDropFiles: (([String], String, Bool) -> Void)? = nil
    ) {
        self.loader = loader
        self.currentSort = sort
        self.onEnterFolder = onEnterFolder
        self.onOpenFile = onOpenFile
        self.sortHandler = onSort
        self.onSelectionChanged = onSelectionChanged
        self.onCopy = onCopy
        self.onCut = onCut
        self.onPaste = onPaste
        self.onMoveHere = onMoveHere
        self.onRename = onRename
        self.onTrash = onTrash
        self.onDeletePermanently = onDeletePermanently
        self.onNewFolder = onNewFolder
        self.onDropFiles = onDropFiles
    }

    /// 当前列表所在目录。
    var currentDirectory: String? { loader?.path }

    /// 当前选中的条目。
    var selectedRows: [FileRow] {
        tableView.selectedRowIndexes.compactMap { loader?.row(at: $0) }
    }

    /// 隐藏扩展名时改名：原名有扩展名、输入的新名没有，就补回原扩展名（Finder 的做法）。
    ///
    /// 纯字符串规则，单独抽出来方便测试。
    nonisolated static func renamed(_ typed: String, from original: String, showingExtensions: Bool) -> String {
        guard !showingExtensions else { return typed }
        let ext = (original as NSString).pathExtension
        guard !ext.isEmpty, (typed as NSString).pathExtension.isEmpty else { return typed }
        return typed + "." + ext
    }

    /// 进入行内重命名（F2 / 回车）。
    func beginRename() {
        let row = tableView.selectedRow
        guard row >= 0, let entry = loader?.row(at: row) else { return }
        editingRow = row
        // 重新布局这一行，让名字单元格按「正在编辑」打开可编辑。
        tableView.reloadData(forRowIndexes: IndexSet(integer: row), columnIndexes: IndexSet(integer: 0))
        // 默认只选中扩展名前的部分（Finder/资源管理器都是这样）。
        let name = entry.name
        let field = (tableView.view(atColumn: 0, row: row, makeIfNecessary: true) as? NSTableCellView)?.textField
        field?.stringValue = name
        let stemLength: Int
        if let dotIndex = name.lastIndex(of: "."), dotIndex != name.startIndex {
            stemLength = name[..<dotIndex].utf16.count
        } else {
            stemLength = name.utf16.count
        }
        tableView.editColumn(0, row: row, with: nil, select: true)
        // editColumn 之后 textField 才存在，选中前缀部分。
        DispatchQueue.main.async { [weak self] in
            guard let self,
                  let cell = self.tableView.view(atColumn: 0, row: row, makeIfNecessary: false)
                    as? NSTableCellView,
                  let field = cell.textField,
                  let editor = field.currentEditor()
            else { return }
            editor.selectedRange = NSRange(location: 0, length: stemLength)
        }
    }

    /// 增量刷新：只动变化的行，保持滚动位置与选中项。
    ///
    /// Rust 侧已经把新数据排好序，这里拿到的 `removed` 是刷新前的行号，
    /// `inserted` / `updated` 是刷新后的行号。
    func applyRowChanges(_ changes: RowChangeSet, modelVersion: UInt64 = 0) {
        let rowCount = loader?.rowCount ?? 0
        let columnCount = tableView.numberOfColumns
        let columnIndexes = IndexSet(integersIn: 0..<max(columnCount, 0))

        // 一致性校验：旧行数 − 删除数 + 插入数 必须等于新行数，
        // 版本号也必须连续（否则中间漏了一次事件）。对不上就整表刷新，
        // 宁可慢一点也不能让行号和实际数据错位。
        let oldRowCount = tableView.numberOfRows
        let expected = oldRowCount - changes.removed.count + changes.inserted.count
        let versionContinuous = modelVersion == 0
            || appliedModelVersion == 0
            || modelVersion == appliedModelVersion + 1
        guard expected == rowCount, versionContinuous else {
            appliedModelVersion = modelVersion
            reload()
            return
        }
        appliedModelVersion = modelVersion

        // 刷新前记下选中项的路径，刷新后按路径找回。
        // 用快照而不是现场查表：数据已经换过，旧行号已经指不到原来的文件。
        let wantedSelection = selectedPaths
        let editingPath: String? = editingRow >= 0 ? loader?.row(at: editingRow)?.path : nil
        isApplyingChanges = true
        defer { isApplyingChanges = false }

        // 越界保护：Rust 给的行号必须落在合法范围内，否则退化成整表刷新。
        let removedValid = changes.removed.allSatisfy { $0 >= 0 && $0 < tableView.numberOfRows }
        let insertedValid = changes.inserted.allSatisfy { $0 >= 0 && $0 < rowCount }
        let updatedValid = changes.updated.allSatisfy { $0 >= 0 && $0 < rowCount }
        guard removedValid, insertedValid, updatedValid else {
            reload()
            return
        }

        let scrollOrigin = scrollView.contentView.bounds.origin

        tableView.beginUpdates()
        if !changes.removed.isEmpty {
            tableView.removeRows(at: IndexSet(changes.removed), withAnimation: [])
        }
        if !changes.inserted.isEmpty {
            tableView.insertRows(at: IndexSet(changes.inserted), withAnimation: [])
        }
        tableView.endUpdates()

        if !changes.updated.isEmpty {
            tableView.reloadData(forRowIndexes: IndexSet(changes.updated), columnIndexes: columnIndexes)
        }

        // 恢复选中：一次问 Rust 要所有选中路径的新行号，不逐行遍历。
        if !wantedSelection.isEmpty, let loader {
            var indexes = IndexSet()
            var stillThere: [String] = []
            for (path, row) in zip(wantedSelection, loader.indices(ofPaths: wantedSelection)) {
                if let row {
                    indexes.insert(row)
                    stillThere.append(path)
                }
            }
            if !indexes.isEmpty {
                tableView.selectRowIndexes(indexes, byExtendingSelection: false)
            }
            // 被删掉的条目从快照里去掉。
            selectedPaths = stillThere
        }

        // 恢复滚动位置：行数变化不大时保持视觉位置不动。
        if scrollView.contentView.bounds.origin != scrollOrigin {
            scrollView.contentView.scroll(to: scrollOrigin)
            scrollView.reflectScrolledClipView(scrollView.contentView)
        }

        // 正在重命名的行如果还在，保持编辑状态；没了就退出。
        if let editingPath {
            editingRow = -1
            for row in 0..<rowCount where loader?.row(at: row)?.path == editingPath {
                editingRow = row
                break
            }
        }
    }

    /// 视图更新入口：增量变化走局部刷新，其余情况整表刷新。
    func refreshIfNeeded(revision: Int, changes: RowChangeSet?, modelVersion: UInt64 = 0) {
        let rowCount = loader?.rowCount ?? 0

        if revision != appliedRevision {
            appliedRevision = revision
            if let changes {
                applyRowChanges(changes, modelVersion: modelVersion)
                appliedRowCount = loader?.rowCount ?? rowCount
                return
            }
            // 没有增量变化（排序 / 过滤完成、rescan、显示隐藏切换）：整表重读。
            appliedRowCount = rowCount
            reload()
            return
        }
        // 首次加载、分批到达、换目录：行数变了就整表刷新。
        if rowCount != appliedRowCount {
            appliedRowCount = rowCount
            reload()
        }
    }

    /// 数据换了一版：整表刷新。
    func reload() {
        tableView.reloadData()
        // 地址栏跳转后焦点会悬空（输入框被移除），把焦点还给列表，
        // 这样 ⌘C/⌘V/Delete 才有接收者。
        focusTableIfNeeded()
        // 读当前可见范围的标签（后台线程），读完会通知重画。
        prefetchTagsIfNeeded()
        // 文件夹大小：后台算，算完逐行更新。
        prefetchFolderSizesIfNeeded()
    }

    private func focusTableIfNeeded() {
        guard let window = tableView.window else { return }
        // 正在编辑文本（地址栏或行内重命名）时不抢焦点。
        if window.firstResponder is NSTextView { return }
        if window.firstResponder !== tableView {
            window.makeFirstResponder(tableView)
        }
    }

    private func makeContextMenu() -> NSMenu {
        let menu = NSMenu()
        func add(_ title: String, _ action: Selector) {
            let item = NSMenuItem(title: title, action: action, keyEquivalent: "")
            item.target = self
            menu.addItem(item)
        }
        add("打开", #selector(handleDoubleClick))
        add("打开方式", #selector(menuOpenWith))
        menu.addItem(.separator())
        add("复制", #selector(menuCopy))
        add("剪切", #selector(menuCut))
        add("粘贴", #selector(menuPaste))
        add("重命名", #selector(menuRename))
        add("批量重命名…", #selector(menuBatchRename))
        menu.addItem(.separator())
        add("新建文件夹", #selector(menuNewFolder))
        add("移到废纸篓", #selector(menuTrash))
        add("永久删除…", #selector(menuDeletePermanently))
        menu.addItem(.separator())
        add("复制路径", #selector(menuCopyPath))
        add("在终端中打开", #selector(menuOpenInTerminal))
        add("显示简介", #selector(menuShowInfo))
        let tagItem = NSMenuItem(title: "标签", action: nil, keyEquivalent: "")
        tagItem.submenu = makeTagMenu()
        menu.addItem(tagItem)
        return menu
    }

    @objc private func menuCopy() { onCopy?(selectedRows) }
    @objc private func menuCut() { onCut?(selectedRows) }
    @objc private func menuPaste() { onPaste?() }
    @objc private func menuRename() { beginRename() }

    @objc private func menuBatchRename() {
        guard selectedRows.count >= 1, let directory = currentDirectory else { return }
        BatchRenameCoordinator.shared.request = BatchRenameRequest(
            names: selectedRows.map(\.name),
            directory: directory
        )
    }
    @objc private func menuNewFolder() { onNewFolder?() }
    @objc private func menuTrash() { onTrash?(selectedRows) }
    @objc private func menuDeletePermanently() { onDeletePermanently?(selectedRows) }

    /// 「打开方式」：列出能打开当前选中文件的 App（由系统查询）。
    @objc private func menuOpenWith(_ sender: NSMenuItem) {
        guard let submenu = sender.submenu else { return }
        submenu.removeAllItems()
        let paths = selectedRows.map(\.path)
        guard let first = paths.first else { return }
        let apps = NSWorkspace.shared.urlsForApplications(toOpen: URL(fileURLWithPath: first))
        if apps.isEmpty {
            let none = NSMenuItem(title: "没有可用的应用", action: nil, keyEquivalent: "")
            none.isEnabled = false
            submenu.addItem(none)
            return
        }
        for app in apps {
            let item = NSMenuItem(
                title: FileManager.default.displayName(atPath: app.path),
                action: #selector(openWithApplication(_:)),
                keyEquivalent: ""
            )
            item.target = self
            item.representedObject = app
            submenu.addItem(item)
        }
    }

    @objc private func openWithApplication(_ sender: NSMenuItem) {
        guard let app = sender.representedObject as? URL else { return }
        let urls = selectedRows.map { URL(fileURLWithPath: $0.path) }
        guard !urls.isEmpty else { return }
        NSWorkspace.shared.open(
            urls,
            withApplicationAt: app,
            configuration: NSWorkspace.OpenConfiguration()
        ) { [weak self] _, error in
            guard let error else { return }
            Task { @MainActor in self?.presentOpenError(error) }
        }
    }

    private func presentOpenError(_ error: Error) {
        let alert = NSAlert()
        alert.messageText = "无法打开"
        alert.informativeText = error.localizedDescription
        alert.alertStyle = .warning
        alert.runModal()
    }

    /// 复制路径到剪贴板（多选时每行一个）。
    @objc private func menuCopyPath() {
        let paths = selectedRows.map(\.path)
        guard !paths.isEmpty else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(paths.joined(separator: "\n"), forType: .string)
    }

    /// 在终端中打开：选中项是文件夹就进它，否则进当前目录。
    @objc private func menuOpenInTerminal() {
        let selected = selectedRows
        let directory: String
        if selected.count == 1, selected[0].kind == .dir {
            directory = selected[0].path
        } else {
            directory = (selected.first?.path as NSString?)?.deletingLastPathComponent
                ?? FileListRegistry.shared.currentDirectory
                ?? NSHomeDirectory()
        }
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = true
        NSWorkspace.shared.open(
            [URL(fileURLWithPath: directory)],
            withApplicationAt: URL(fileURLWithPath: "/System/Applications/Utilities/Terminal.app"),
            configuration: configuration
        ) { _, error in
            if let error {
                NSLog("Ferry 在终端中打开失败: %@", error.localizedDescription)
            }
        }
    }

    /// 显示简介：没有公开 API 能打开 Finder 的「显示简介」，
    /// 这里自建一个只读面板。
    @objc private func menuShowInfo() {
        guard let entry = selectedRows.first else { return }
        let alert = NSAlert()
        alert.messageText = entry.name
        var lines: [String] = []
        lines.append("种类：" + Self.kindLabel(entry))
        lines.append("位置：" + (entry.path as NSString).deletingLastPathComponent)
        if let size = entry.size {
            lines.append("大小：" + Self.formatSize(size) + "（\(size) 字节）")
        }
        lines.append("修改日期：" + Self.formatDate(entry.modifiedMs))
        lines.append("创建日期：" + Self.formatDate(entry.createdMs))
        let tags = TagStore.shared.cachedTags(for: entry.path) ?? []
        lines.append("标签：" + (tags.isEmpty ? "无" : tags.map(\.name).joined(separator: "、")))
        alert.informativeText = lines.joined(separator: "\n")
        alert.alertStyle = .informational
        alert.addButton(withTitle: "好")
        alert.runModal()
    }

    /// 标签子菜单：7 个颜色 + 清除。再点同一个颜色表示取消该标签。
    private func makeTagMenu() -> NSMenu {
        let menu = NSMenu()
        for entry in TagStore.palette {
            let item = NSMenuItem(
                title: entry.name, action: #selector(menuToggleTag(_:)), keyEquivalent: ""
            )
            item.target = self
            item.representedObject = entry.color
            item.image = Self.tagDotImage(color: TagStore.color(for: entry.color))
            menu.addItem(item)
        }
        menu.addItem(.separator())
        let clear = NSMenuItem(title: "清除标签", action: #selector(menuClearTags), keyEquivalent: "")
        clear.target = self
        menu.addItem(clear)
        return menu
    }

    @objc private func menuToggleTag(_ sender: NSMenuItem) {
        guard let color = sender.representedObject as? UInt8 else { return }
        let rows = selectedRows
        guard !rows.isEmpty else { return }
        let paletteName = TagStore.palette.first { $0.color == color }?.name ?? "标签"
        let paths = rows.map(\.path)
        // 所有选中项都已有该标签 → 取消；否则加上。
        let allHave = rows.allSatisfy { row in
            (TagStore.shared.cachedTags(for: row.path) ?? []).contains { $0.color == color }
        }
        if allHave {
            for path in paths {
                let kept = (TagStore.shared.cachedTags(for: path) ?? []).filter { $0.color != color }
                TagStore.shared.setTags(kept, for: [path])
            }
        } else {
            for path in paths {
                var tags = TagStore.shared.cachedTags(for: path) ?? []
                if !tags.contains(where: { $0.color == color }) {
                    tags.append(FfiTag(name: paletteName, color: color))
                }
                TagStore.shared.setTags(tags, for: [path])
            }
        }
    }

    @objc private func menuClearTags() {
        for path in selectedRows.map(\.path) {
            TagStore.shared.setTags([], for: [path])
        }
    }

    /// 菜单里显示的小圆点图标。
    private static func tagDotImage(color: NSColor?) -> NSImage? {
        guard let color else { return nil }
        let size = NSSize(width: 12, height: 12)
        let image = NSImage(size: size)
        image.lockFocus()
        color.setFill()
        NSBezierPath(ovalIn: NSRect(x: 2, y: 2, width: 8, height: 8)).fill()
        image.unlockFocus()
        return image
    }

    @objc private func handleDoubleClick() {
        let row = tableView.clickedRow >= 0 ? tableView.clickedRow : tableView.selectedRow
        guard row >= 0, let loader, let entry = loader.row(at: row) else { return }
        if entry.kind == .dir {
            onEnterFolder?(entry.path)
        } else {
            onOpenFile?(entry.path)
        }
    }

    /// 打开当前选中项：文件夹进入，文件交给系统默认程序。
    func openSelection() {
        let row = tableView.selectedRow
        guard row >= 0, let loader, let entry = loader.row(at: row) else { return }
        if entry.kind == .dir {
            onEnterFolder?(entry.path)
        } else {
            onOpenFile?(entry.path)
        }
    }

    /// 菜单命令用：复制选中项。
    func performCopy() { onCopy?(selectedRows) }
    /// 菜单命令用：剪切选中项。
    func performCut() { onCut?(selectedRows) }
    /// 菜单命令用：粘贴。
    func performPaste() { onPaste?() }

    /// ⌘⌥V 移动粘贴。
    func performMoveHere() { onMoveHere?() }
    /// 菜单命令用：移到废纸篓。
    func performTrash() { onTrash?(selectedRows) }
    /// 菜单命令用：永久删除。
    func performDeletePermanently() { onDeletePermanently?(selectedRows) }
    /// 菜单命令用：新建文件夹。
    func performNewFolder() { onNewFolder?() }
    /// 菜单命令用：全选。
    func selectAll() {
        tableView.selectAll(nil)
    }

    // MARK: - 阶段 6：Quick Look

    /// Quick Look 面板能预览的条目数（等于列表行数）。
    var previewItemCount: Int { loader?.rowCount ?? 0 }

    /// 第 index 行的路径。
    func previewPath(at index: Int) -> String? {
        guard index >= 0 else { return nil }
        return loader?.row(at: index)?.path
    }

    /// 面板里换项时同步表格选中行。
    func selectRowForPreview(_ index: Int) {
        guard index >= 0, index < tableView.numberOfRows else { return }
        if tableView.selectedRow != index {
            tableView.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
            tableView.scrollRowToVisible(index)
        }
    }

    // MARK: - 阶段 6：访达标签

    /// 可见行的路径变了就补读标签（后台线程）。
    func prefetchTagsIfNeeded() {
        let count = min(loader?.rowCount ?? 0, 400)
        guard count > 0 else { return }
        let paths = (0..<count).compactMap { loader?.row(at: $0)?.path }
        TagStore.shared.prefetch(paths: paths)
    }

    // MARK: - 阶段 7：文件夹大小

    /// 对当前视图里的文件夹发起大小计算（只算前若干行，避免大目录一进就狂扫）。
    func prefetchFolderSizesIfNeeded() {
        let total = loader?.rowCount ?? 0
        guard total > 0 else { return }
        switch AppSettings.shared.folderSizeMode {
        case .hidden: return
        case .selected:
            let paths = selectedRows.filter { $0.kind == .dir || $0.kind == .package }.map(\.path)
            FolderSizeStore.shared.request(paths: paths)
            return
        case .automatic: break
        }
        let limit = min(total, 300)
        var folders: [String] = []
        for index in 0..<limit {
            guard let entry = loader?.row(at: index) else { continue }
            if entry.kind == .dir || entry.kind == .package {
                folders.append(entry.path)
            }
        }
        guard !folders.isEmpty else { return }
        FolderSizeStore.shared.request(paths: folders)
    }

    /// 大小算出来后只重画可见行的「大小」列。
    func reloadVisibleSizes() {
        let visible = tableView.rows(in: tableView.visibleRect)
        guard visible.length > 0 else { return }
        let sizeColumn = tableView.column(withIdentifier: NSUserInterfaceItemIdentifier("size"))
        guard sizeColumn >= 0 else { return }
        tableView.reloadData(
            forRowIndexes: IndexSet(integersIn: visible.location..<(visible.location + visible.length)),
            columnIndexes: IndexSet(integer: sizeColumn)
        )
    }

    /// 大小缓存有新结果时重画可见行（一次算完一个目录才刷一次）。
    func refreshSizesIfNeeded(revision: Int) {
        guard revision != appliedSizeRevision else { return }
        appliedSizeRevision = revision
        reloadVisibleSizes()
    }

    /// 标签缓存更新后重画可见行。
    /// 重画可见行（剪贴板变化、行透明度变化时用）。
    func reloadVisibleRows() {
        let rows = tableView.rows(in: tableView.visibleRect)
        guard rows.length > 0 else { return }
        let indexes = IndexSet(integersIn: rows.lowerBound..<rows.upperBound)
        let columns = IndexSet(integersIn: 0..<max(tableView.numberOfColumns, 0))
        tableView.reloadData(forRowIndexes: indexes, columnIndexes: columns)
    }

    func reloadVisibleTags() {
        let visible = tableView.rows(in: tableView.visibleRect)
        guard visible.length > 0 else { return }
        tableView.reloadData(
            forRowIndexes: IndexSet(integersIn: visible.location..<(visible.location + visible.length)),
            columnIndexes: IndexSet(integer: 0)
        )
    }

    /// 按路径选中某一行（全局搜索跳转过来时用）。
    func selectPath(_ path: String) {
        guard let loader else { return }
        let count = loader.rowCount
        for index in 0..<count where loader.row(at: index)?.path == path {
            tableView.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
            tableView.scrollRowToVisible(index)
            return
        }
    }

    /// 上下方向键换选中行时由 SwiftUI 层调用（阶段 6 预览窗格会用）。
    var selectedEntry: FileRow? {
        let row = tableView.selectedRow
        guard row >= 0 else { return nil }
        return loader?.row(at: row)
    }
}

// MARK: - 数据源

extension FileListController: NSTableViewDataSource {
    func numberOfRows(in tableView: NSTableView) -> Int {
        loader?.rowCount ?? 0
    }

    func tableView(
        _ tableView: NSTableView,
        sortDescriptorsDidChange oldDescriptors: [NSSortDescriptor]
    ) {
        guard let descriptor = tableView.sortDescriptors.first,
              let key = descriptor.key
        else { return }
        let column: FfiSortColumn
        switch key {
        case "name": column = .name
        case "modified": column = .modified
        case "kind": column = .kind
        case "size": column = .size
        default: return
        }
        currentSort = (column, descriptor.ascending)
        sortHandler?(column, descriptor.ascending)
    }
}

// MARK: - 行视图

extension FileListController: NSTableViewDelegate {
    func tableView(
        _ tableView: NSTableView,
        viewFor tableColumn: NSTableColumn?,
        row: Int
    ) -> NSView? {
        guard let tableColumn, let loader, let entry = loader.row(at: row) else { return nil }

        let identifier = tableColumn.identifier
        let cell: NSTableCellView
        if let reused = tableView.makeView(withIdentifier: identifier, owner: self) as? NSTableCellView {
            cell = reused
        } else {
            cell = makeCell(identifier: identifier)
        }

        switch identifier.rawValue {
        case "name":
            cell.textField?.stringValue = entry.displayName
            if let cloud = cell.subviews.first(where: { $0.identifier?.rawValue == "cloudIcon" }) {
                cloud.isHidden = !entry.isDataless
                cloud.constraints.first { $0.firstAttribute == .width }?.constant = entry.isDataless ? 14 : 0
            }
            let iconSide = AppSettings.shared.rowHeight - 8
            cell.imageView?.constraints.filter { $0.firstAttribute == .width || $0.firstAttribute == .height }
                .forEach { $0.constant = iconSide }
            // 平时不可编辑：只允许 beginRename() 临时打开，
            // 否则单击已选中的行会带着「显示名」（去掉扩展名）进入编辑，
            // 直接回车就把扩展名删掉了。
            cell.textField?.isEditable = row == editingRow
            cell.textField?.delegate = self
            cell.imageView?.image = IconCache.shared.icon(
                forKind: entry.kind, name: entry.name, path: entry.path
            )
            cell.textField?.textColor = entry.isHidden ? .secondaryLabelColor : .labelColor
            let dotColor = TagStore.shared.cachedTags(for: entry.path)?
                .first.flatMap { TagStore.color(for: $0.color) }
            cell.subviews
                .first { $0.identifier?.rawValue == "tagDot" }?
                .layer?.backgroundColor = (dotColor ?? .clear).cgColor
        case "modified":
            cell.textField?.stringValue = Self.formatDate(entry.modifiedMs)
        case "kind":
            cell.textField?.stringValue = Self.kindLabel(entry)
        case "size":
            cell.textField?.stringValue = sizeText(for: entry)
            cell.textField?.alignment = .right
        default:
            break
        }
        return cell
    }

    /// 大小列文字：文件夹显示算出来的大小，没算完显示「计算中…」。
    private func sizeText(for entry: FileRow) -> String {
        if entry.kind == .dir || entry.kind == .package {
            let mode = AppSettings.shared.folderSizeMode
            guard mode != .hidden, mode != .selected || selectedPaths.contains(entry.path) else { return "—" }
            if let bytes = FolderSizeStore.shared.sizes[entry.path] {
                return Self.formatSize(bytes)
            }
            if FolderSizeStore.shared.computing.contains(entry.path) {
                return "计算中…"
            }
            return "—"
        }
        return entry.size.map(Self.formatSize) ?? "—"
    }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        let view = FileRowView(isAlternate: row % 2 == 1)
        // 被剪切、还没粘贴的行画淡，跟 Finder 一致。
        let cutPaths = Clipboard.shared.cutPaths
        if let entry = loader?.row(at: row), cutPaths.contains(entry.path) {
            view.alphaValue = 0.5
        } else {
            view.alphaValue = 1
        }
        return view
    }

    // MARK: - 阶段 6：拖出

    /// 拖出：把行写成 file URL，Finder 与桌面都能接收。
    func tableView(_ tableView: NSTableView, pasteboardWriterForRow row: Int) -> NSPasteboardWriting? {
        guard let entry = loader?.row(at: row) else { return nil }
        return URL(fileURLWithPath: entry.path) as NSURL
    }

    // MARK: - 阶段 6：拖入

    /// 拖到文件夹行上时高亮该行并把落点设成它；否则落到当前目录。
    func tableView(
        _ tableView: NSTableView,
        validateDrop info: NSDraggingInfo,
        proposedRow row: Int,
        proposedDropOperation dropOperation: NSTableView.DropOperation
    ) -> NSDragOperation {
        let target: String
        if let entry = row >= 0 && row < tableView.numberOfRows ? loader?.row(at: row) : nil,
           entry.kind == .dir {
            target = entry.path
        } else {
            target = loader?.path ?? ""
        }
        // 不能把文件夹拖进它自己或它的子目录里。
        if dropWouldRecurse(info: info, target: target) {
            return []
        }
        guard let entry = row >= 0 && row < tableView.numberOfRows ? loader?.row(at: row) : nil,
              entry.kind == .dir
        else {
            // 落在空白处：整行高亮取消，接收为「放进当前目录」。
            tableView.setDropRow(-1, dropOperation: .on)
            return .copy
        }
        tableView.setDropRow(row, dropOperation: .on)
        return .copy
    }

    private func dragSourceDirs(_ info: NSDraggingInfo) -> [String] {
        if let cache = dragSourceDirsCache, cache.sequence == info.draggingSequenceNumber {
            return cache.dirs
        }
        let urls = info.draggingPasteboard.readObjects(
            forClasses: [NSURL.self],
            options: [.urlReadingFileURLsOnly: true]
        ) as? [URL] ?? []
        let dirs: [String] = urls.compactMap { url in
            let source = url.standardizedFileURL.path
            var isDir: ObjCBool = false
            guard FileManager.default.fileExists(atPath: source, isDirectory: &isDir),
                  isDir.boolValue
            else { return nil }
            return source
        }
        dragSourceDirsCache = (info.draggingSequenceNumber, dirs)
        return dirs
    }

    /// 拖入的源里是否有文件夹等于目标或包含目标（拖进自己里面会无限递归）。
    private func dropWouldRecurse(info: NSDraggingInfo, target: String) -> Bool {
        let dest = URL(fileURLWithPath: target).standardizedFileURL.path
        for source in dragSourceDirs(info) {
            if dest == source || dest.hasPrefix(source + "/") {
                return true
            }
        }
        return false
    }

    /// 接收拖入：把源路径交给包装层，由它按同卷/跨卷与修饰键决定复制还是移动。
    func tableView(
        _ tableView: NSTableView,
        acceptDrop info: NSDraggingInfo,
        row: Int,
        dropOperation: NSTableView.DropOperation
    ) -> Bool {
        let urls = info.draggingPasteboard.readObjects(
            forClasses: [NSURL.self],
            options: [.urlReadingFileURLsOnly: true]
        ) as? [URL] ?? []
        guard !urls.isEmpty else { return false }
        let target: String
        if row >= 0, let entry = loader?.row(at: row), entry.kind == .dir {
            target = entry.path
        } else {
            target = loader?.path ?? ""
        }
        guard !target.isEmpty else { return false }

        // ⌥ 强制复制、⌘ 强制移动；否则同卷移动、跨卷复制。
        let flags = NSEvent.modifierFlags.intersection(.deviceIndependentFlagsMask)
        let sources = urls.map(\.path)
        if flags.contains(.option) {
            onDropFiles?(sources, target, true)
        } else if flags.contains(.command) {
            onDropFiles?(sources, target, false)
        } else {
            VolumeResolver.sameVolume(sources[0], target) { [weak self] same in
                guard let self else { return }
                self.onDropFiles?(sources, target, !same)
            }
        }
        return true
    }

    func tableViewSelectionDidChange(_ notification: Notification) {
        if !isApplyingChanges {
            selectedPaths = selectedRows.map(\.path)
        }
        if AppSettings.shared.folderSizeMode == .selected {
            prefetchFolderSizesIfNeeded()
            reloadVisibleSizes()
        }
        onSelectionChanged?(selectedRows)
    }

    private func makeCell(identifier: NSUserInterfaceItemIdentifier) -> NSTableCellView {
        let cell = NSTableCellView()
        cell.identifier = identifier

        let textField = NSTextField(labelWithString: "")
        textField.translatesAutoresizingMaskIntoConstraints = false
        textField.lineBreakMode = .byTruncatingMiddle
        textField.font = .systemFont(ofSize: NSFont.systemFontSize)
        cell.addSubview(textField)
        cell.textField = textField

        if identifier.rawValue == "name" {
            // iCloud 云朵图标：占位文件（内容在云端）在名字前显示。
            let cloud = NSImageView()
            cloud.translatesAutoresizingMaskIntoConstraints = false
            cloud.identifier = NSUserInterfaceItemIdentifier("cloudIcon")
            cloud.imageScaling = .scaleProportionallyDown
            cloud.image = NSImage(systemSymbolName: "icloud.and.arrow.down", accessibilityDescription: "在 iCloud 中")
            cloud.isHidden = true
            cell.addSubview(cloud)

            // 访达标签色点：8×8，没有标签时透明但仍占位（避免文字跳动）。
            let dot = NSView()
            dot.translatesAutoresizingMaskIntoConstraints = false
            dot.identifier = NSUserInterfaceItemIdentifier("tagDot")
            dot.wantsLayer = true
            dot.layer?.cornerRadius = 3
            dot.layer?.backgroundColor = NSColor.clear.cgColor
            cell.addSubview(dot)

            let imageView = NSImageView()
            imageView.translatesAutoresizingMaskIntoConstraints = false
            imageView.imageScaling = .scaleProportionallyDown
            cell.addSubview(imageView)
            cell.imageView = imageView

            NSLayoutConstraint.activate([
                dot.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 2),
                dot.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
                dot.widthAnchor.constraint(equalToConstant: 6),
                dot.heightAnchor.constraint(equalToConstant: 6),
                imageView.leadingAnchor.constraint(equalTo: dot.trailingAnchor, constant: 4),
                imageView.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
                imageView.widthAnchor.constraint(equalToConstant: 16),
                imageView.heightAnchor.constraint(equalToConstant: 16),
                cloud.leadingAnchor.constraint(equalTo: imageView.trailingAnchor, constant: 4),
                cloud.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
                cloud.widthAnchor.constraint(equalToConstant: 14),
                cloud.heightAnchor.constraint(equalToConstant: 14),
                textField.leadingAnchor.constraint(equalTo: cloud.trailingAnchor, constant: 4),
                textField.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -2),
                textField.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
            ])
        } else {
            NSLayoutConstraint.activate([
                textField.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 2),
                textField.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -2),
                textField.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
            ])
        }
        return cell
    }

    // MARK: - 格式化

    static func formatDate(_ ms: Int64) -> String {
        guard ms > 0 else { return "—" }
        let date = Date(timeIntervalSince1970: Double(ms) / 1000)
        switch AppSettings.shared.dateStyle {
        case .relative: return relativeDate.string(from: date)
        case .full: return fullDate.string(from: date)
        case .numeric: return numericDate.string(from: date)
        }
    }

    private static let relativeDate: DateFormatter = {
        let formatter = DateFormatter()
        formatter.dateStyle = .medium
        formatter.timeStyle = .short
        formatter.doesRelativeDateFormatting = true
        return formatter
    }()
    private static let fullDate = formatter("yyyy年M月d日 HH:mm")
    private static let numericDate = formatter("yyyy-MM-dd HH:mm")
    private static func formatter(_ pattern: String) -> DateFormatter {
        let result = DateFormatter()
        result.dateFormat = pattern
        return result
    }

    static func formatSize(_ bytes: UInt64) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(clamping: bytes),
                                  countStyle: AppSettings.shared.sizeUnit == .binary ? .binary : .file)
    }

    private static var typeNames: [String: String] = [:]
    static func kindLabel(_ row: FileRow) -> String {
        let ext = (row.name as NSString).pathExtension.lowercased()
        if !ext.isEmpty && (row.kind == .file || row.kind == .package) {
            if let cached = typeNames[ext] { return cached }
            let name = UTType(filenameExtension: ext)?.localizedDescription ?? "\(ext.uppercased()) 文件"
            typeNames[ext] = name
            return name
        }
        switch row.kind {
        case .file: return "文件"
        case .dir: return "文件夹"
        case .symlink: return "符号链接"
        case .package: return "软件包"
        case .other: return "其他"
        }
    }
}

/// 拦截键盘事件：F2 / 回车重命名、Delete 进废纸篓、⇧Delete 永久删除。
///
/// 复制/剪切/粘贴走标准的 `copy:` / `cut:` / `paste:` 响应链，
/// 这样编辑菜单（⌘C ⌘X ⌘V）在表格获得焦点时落到这里，
/// 焦点在地址栏文本框时仍然由文本框自己处理。
final class FileListTableView: NSTableView {
    /// 由控制器注入的按键处理（F2、Delete 等表格特有快捷键）。
    var keyHandler: ((NSEvent) -> Bool)?
    var onCopy: (() -> Void)?
    var onCut: (() -> Void)?
    var onPaste: (() -> Void)?
    var onMoveHere: (() -> Void)?
    /// Quick Look：这三个是 NSObject 的 informal 方法，
    /// 面板沿响应链找到表格，表格再转发给 QuickLookPanelController。
    var acceptsPreviewControl: (() -> Bool)?
    var beginPreviewControl: (() -> Void)?
    var endPreviewControl: (() -> Void)?

    override var acceptsFirstResponder: Bool { true }

    override func acceptsPreviewPanelControl(_ panel: QLPreviewPanel!) -> Bool {
        acceptsPreviewControl?() ?? false
    }

    override func beginPreviewPanelControl(_ panel: QLPreviewPanel!) {
        beginPreviewControl?()
    }

    override func endPreviewPanelControl(_ panel: QLPreviewPanel!) {
        endPreviewControl?()
    }

    override func keyDown(with event: NSEvent) {
        if keyHandler?(event) == true { return }
        super.keyDown(with: event)
    }

    @objc func copy(_ sender: Any?) {
        onCopy?()
    }

    @objc func cut(_ sender: Any?) {
        onCut?()
    }

    /// ⌘⌥V：移动粘贴（不管剪贴板里是复制还是剪切）。
    ///
    /// 实际的粘贴在包装层（`FileListView`）里，通过回调转出去。
    @objc func moveHere(_ sender: Any?) {
        onMoveHere?()
    }

    @objc func paste(_ sender: Any?) {
        onPaste?()
    }
}

// MARK: - 行内重命名

extension FileListController: NSTextFieldDelegate {
    func controlTextDidEndEditing(_ notification: Notification) {
        guard let field = notification.object as? NSTextField else { return }
        let row = tableView.row(for: field)
        guard row >= 0, let entry = loader?.row(at: row) else { return }

        // Esc 是取消编辑（`NSTextMovement.cancel`），不该把输入框里的内容当新名字。
        let movement = (notification.userInfo?["NSTextMovement"] as? Int) ?? 0
        let cancelled = movement == NSTextMovement.cancel.rawValue

        let typed = field.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        let newName = Self.renamed(typed, from: entry.name, showingExtensions: AppSettings.shared.showExtensions)
        // 取消、名字没变、或只剩空白：都回填原值并重画这一行，
        // 否则单元格里会留着编辑框里的内容（按 Esc 时看起来像文件名变成了空格）。
        editingRow = -1
        if cancelled || newName.isEmpty || newName == entry.name {
            field.stringValue = entry.displayName
            tableView.reloadData(
                forRowIndexes: IndexSet(integer: row),
                columnIndexes: IndexSet(integer: 0)
            )
            return
        }
        onRename?(entry, newName)
        // 先按模型里的旧名字重画这一行：重命名是异步的，失败（名称非法、
        // 目标已存在）时没有文件变化事件，输入框里的新名字会一直留在表格上。
        // 成功后由 FSEvents 的增量刷新换成新名字。
        tableView.reloadData(
            forRowIndexes: IndexSet(integer: row),
            columnIndexes: IndexSet(integer: 0)
        )
    }
}

/// 只给真实存在的行画交替底色，列表下方的空白保持窗口背景色。
final class FileRowView: NSTableRowView {
    private let isAlternate: Bool

    init(isAlternate: Bool) {
        self.isAlternate = isAlternate
        super.init(frame: .zero)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) 未实现")
    }

    override func drawBackground(in dirtyRect: NSRect) {
        guard isAlternate else { return }
        NSColor.alternatingContentBackgroundColors.last?.setFill()
        dirtyRect.fill()
    }
}

// MARK: - SwiftUI 包装

struct FileListView: NSViewRepresentable {
    @ObservedObject var browser: BrowserState
    @ObservedObject var loader: DirectoryLoader
    let onEnterFolder: (String) -> Void
    let onOpenFile: (String) -> Void
    /// 阶段 4：文件操作走 Rust 队列。
    @ObservedObject var operations: OperationCenter
    /// 操作完成后重新读目录。
    let onRequestReload: () -> Void
    /// 阶段 6：选中项变化（预览窗格用）。
    var onSelectionChanged: (([FileRow]) -> Void)? = nil
    /// 阶段 7：文件夹大小算完要重画对应行。
    @ObservedObject private var folderSizes = FolderSizeStore.shared
    @ObservedObject private var settings = AppSettings.shared

    func makeCoordinator() -> FileListController {
        FileListController()
    }

    func makeNSView(context: Context) -> NSScrollView {
        let controller = context.coordinator
        configure(controller)
        controller.reload()
        return controller.scrollView
    }

    func updateNSView(_ nsView: NSScrollView, context: Context) {
        let controller = context.coordinator
        configure(controller)
        controller.refreshIfNeeded(
            revision: loader.revision,
            changes: loader.pendingChanges,
            modelVersion: loader.modelVersion
        )
        controller.applyFormat(settings)
        controller.refreshSizesIfNeeded(revision: folderSizes.revision)
    }

    private func configure(_ controller: FileListController) {
        controller.configure(
            loader: loader,
            sort: (browser.sortColumn, browser.sortAscending),
            onEnterFolder: onEnterFolder,
            onOpenFile: onOpenFile,
            onSort: { column, ascending in
                browser.sortColumn = column
                browser.sortAscending = ascending
                // 排序在 Rust 后台线程算；算完回调 .viewChanged 会走 refreshIfNeeded 整表重读。
                loader.sort(column: column, ascending: ascending)
            },
            onSelectionChanged: { rows in onSelectionChanged?(rows) },
            onCopy: { rows in
                browser.setClipboard(rows.map(\.path), cut: false)
            },
            onCut: { rows in
                browser.setClipboard(rows.map(\.path), cut: true)
            },
            onPaste: { paste() },
            onMoveHere: { paste(forceMove: true) },
            onRename: { row, newName in
                // 重命名前按路径复核一次，避免改到别的文件。
                DispatchQueue.global(qos: .userInitiated).async {
                    let alive = revalidatePaths(paths: [row.path]).first ?? false
                    DispatchQueue.main.async {
                        guard alive else {
                            onRequestReload()
                            return
                        }
                        operations.rename(row.path, to: newName)
                    }
                }
            },
            onTrash: { [weak controller] rows in
                guard let window = controller?.tableView.window else { return }
                FileDeletion(onRequestReload: onRequestReload).trash(rows.map(\.path), in: window)
            },
            onDeletePermanently: { [weak controller] rows in
                guard let window = controller?.tableView.window else { return }
                FileDeletion(onRequestReload: onRequestReload).confirmDelete(rows.map(\.path), in: window)
            },
            onNewFolder: { newFolder() },
            onDropFiles: { paths, destination, copy in
                if copy {
                    operations.copy(paths, to: destination)
                } else {
                    operations.move(paths, to: destination)
                }
                VolumeResolver.invalidate(paths: paths)
            }
        )
    }

    // MARK: - 操作

    /// 粘贴。`forceMove` 为真表示 ⌘⌥V（无论剪贴板是复制还是剪切都移动）。
    private func paste(forceMove: Bool = false) {
        let clipboard = Clipboard.shared
        let targets = clipboard.pasteboardPaths()
        guard !targets.isEmpty else { return }
        let destination = browser.currentPath
        if forceMove || clipboard.isCut {
            let originalWrite = clipboard.writeChangeCount
            operations.move(targets, to: destination) { outcome in
                // 等待期间用户可能又在 Ferry 里复制或剪切了其他文件。
                guard let originalWrite, originalWrite == clipboard.writeChangeCount else { return }
                switch outcome {
                case .done, .partiallyDone:
                    clipboard.clear()
                default:
                    break
                }
            }
        } else {
            operations.copy(targets, to: destination)
        }
    }

    private func newFolder() {
        let parent = browser.currentPath
        // 自动找一个不冲突的名字：新建文件夹、新建文件夹 2、…
        var candidate = "新建文件夹"
        var index = 2
        while FileManager.default.fileExists(atPath: parent + "/" + candidate) {
            candidate = "新建文件夹 \(index)"
            index += 1
        }
        operations.newFolder(in: parent, name: candidate)
    }
}

@MainActor
struct FileDeletion {
    let onRequestReload: () -> Void
    private let operations = OperationCenter.shared

    /// 操作前按路径复核：文件可能已被别的程序删掉或改名。
    ///
    /// `revalidatePaths` 是磁盘访问，放到后台队列；结果回主线程。
    /// 有项目已经不在时提示一次，只对还在的那些继续操作。
    private func revalidate(_ paths: [String], action: @escaping ([String]) -> Void) {
        guard !paths.isEmpty else { return }
        let reload = onRequestReload
        DispatchQueue.global(qos: .userInitiated).async {
            let alive = revalidatePaths(paths: paths)
            DispatchQueue.main.async {
                let surviving = zip(paths, alive).filter { $0.1 }.map { $0.0 }
                if surviving.count != paths.count {
                    let missing = paths.count - surviving.count
                    let alert = NSAlert()
                    alert.messageText = "有 \(missing) 个项目已经不在了"
                    alert.informativeText = "它们可能已被移动或删除，列表会刷新。"
                    alert.alertStyle = .informational
                    alert.addButton(withTitle: "好")
                    alert.runModal()
                    reload()
                }
                guard !surviving.isEmpty else { return }
                action(surviving)
            }
        }
    }

    func trash(_ paths: [String], in window: NSWindow) {
        guard !paths.isEmpty else { return }
        let proceed = {
            revalidate(paths) { surviving in performTrash(surviving, in: window) }
        }
        guard AppSettings.shared.confirmTrash else { proceed(); return }
        let alert = NSAlert()
        alert.messageText = "将所选的 \(paths.count) 个项目移到废纸篓吗？"
        alert.informativeText = "可以在「文件」菜单中撤销删除。"
        alert.addButton(withTitle: "取消")
        alert.addButton(withTitle: "移到废纸篓").hasDestructiveAction = true
        alert.beginSheetModal(for: window) { result in
            if result == .alertSecondButtonReturn { proceed() }
        }
    }

    /// 成功的移除靠 FSEvents 刷新，失败时只询问一次。
    private func performTrash(_ paths: [String], in window: NSWindow) {
        DispatchQueue.global(qos: .userInitiated).async { [weak window] in
            var moved: [TrashUndo.Entry] = []
            var failed: [TrashFailure] = []
            for path in paths {
                var resulting: NSURL?
                do {
                    try FileManager.default.trashItem(
                        at: URL(fileURLWithPath: path), resultingItemURL: &resulting
                    )
                    if let trashedPath = resulting?.path {
                        moved.append(TrashUndo.Entry(originalPath: path, trashedPath: trashedPath))
                    }
                } catch {
                    failed.append(TrashFailure(path: path, reason: error.localizedDescription))
                }
            }
            DispatchQueue.main.async { [moved, failed, weak window] in
                TrashUndo.shared.record(moved)
                guard !failed.isEmpty, let window else { return }
                TrashFailure.alert(for: failed).beginSheetModal(for: window) { response in
                    guard response == .alertSecondButtonReturn else { return }
                    confirmDelete(failed.map(\.path), in: window)
                }
            }
        }
    }

    func confirmDelete(_ paths: [String], in window: NSWindow) {
        guard !paths.isEmpty else { return }
        let alert = NSAlert()
        alert.messageText = paths.count == 1
            ? "确定要永久删除「\((paths[0] as NSString).lastPathComponent)」吗？"
            : "确定要永久删除这 \(paths.count) 个项目吗？"
        alert.informativeText = "此操作不可撤销，也不会移到废纸篓。"
        alert.alertStyle = .warning
        alert.addButton(withTitle: "永久删除").hasDestructiveAction = true
        alert.addButton(withTitle: "取消")
        alert.beginSheetModal(for: window) { response in
            guard response == .alertFirstButtonReturn else { return }
            revalidate(paths) { surviving in
                operations.deletePermanently(surviving)
            }
        }
    }

}

extension FileRow {
    @MainActor var displayName: String { AppSettings.shared.displayName(name, directory: kind == .dir) }
}
