import AppKit
import QuickLookThumbnailing
import SwiftUI

final class FileCollectionView: NSCollectionView {
    weak var controller: IconGridController?
    override func keyDown(with event: NSEvent) {
        if let action = AppSettings.shared.fileKey(event) { controller?.perform(action) }
        else { super.keyDown(with: event) }
    }
    override func mouseDown(with event: NSEvent) {
        super.mouseDown(with: event)
        if event.clickCount == 2, indexPathForItem(at: convert(event.locationInWindow, from: nil)) != nil {
            controller?.perform(.open)
        }
    }
}

/// 图标视图：NSCollectionView + QLThumbnailGenerator。
///
/// 缩略图只为可见项生成，滚出视野后取消，避免一次给上万个文件排队。
@MainActor
final class IconGridController: NSObject {
    let scrollView = NSScrollView()
    let collectionView = FileCollectionView()

    private var loader: DirectoryLoader?
    private var onEnterFolder: ((String) -> Void)?
    private var onOpenFile: ((String) -> Void)?
    private var onSelectionChanged: (([FileRow]) -> Void)?

    /// 已生成缩略图的行号 → 图片。
    private var thumbnails: [Int: NSImage] = [:]
    /// 正在生成的缩略图任务。
    private var pending: [Int: QLThumbnailGenerator.Request] = [:]
    /// 已应用到视图的数据版本。
    private var appliedRevision = -1
    private var appliedRowCount = -1

    static var thumbnailSize: NSSize {
        let size = CGFloat(AppSettings.shared.iconSize)
        return NSSize(width: size, height: size)
    }
    static var itemSize: NSSize { NSSize(width: thumbnailSize.width + 32, height: thumbnailSize.height + 48) }
    private var format: (Int, Bool) = (0, false)

    override init() {
        super.init()
        setup()
    }

    private func setup() {
        let layout = NSCollectionViewFlowLayout()
        layout.itemSize = Self.itemSize
        layout.minimumInteritemSpacing = 12
        layout.minimumLineSpacing = 12
        layout.sectionInset = NSEdgeInsets(top: 14, left: 14, bottom: 14, right: 14)
        collectionView.collectionViewLayout = layout
        FileListRegistry.shared.grid = self
        collectionView.controller = self
        collectionView.isSelectable = true
        collectionView.allowsMultipleSelection = true
        collectionView.dataSource = self
        collectionView.delegate = self
        collectionView.register(
            IconItem.self,
            forItemWithIdentifier: IconItem.identifier
        )
        collectionView.backgroundColors = [.clear]

        scrollView.documentView = collectionView
        scrollView.hasVerticalScroller = true
        scrollView.autohidesScrollers = true
        scrollView.drawsBackground = false
        scrollView.contentView.postsBoundsChangedNotifications = true
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(boundsDidChange),
            name: NSView.boundsDidChangeNotification,
            object: scrollView.contentView
        )
    }

    func configure(
        loader: DirectoryLoader,
        onEnterFolder: @escaping (String) -> Void,
        onOpenFile: @escaping (String) -> Void,
        onSelectionChanged: (([FileRow]) -> Void)?
    ) {
        self.loader = loader
        self.onEnterFolder = onEnterFolder
        self.onOpenFile = onOpenFile
        self.onSelectionChanged = onSelectionChanged
    }

    /// SwiftUI 每次更新都会调；数据版本变了才刷新。
    func refreshIfNeeded(revision: Int, rowCount: Int) {
        let next = (AppSettings.shared.iconSize, AppSettings.shared.showExtensions)
        guard revision != appliedRevision || rowCount != appliedRowCount || format != next else { return }
        format = next
        (collectionView.collectionViewLayout as? NSCollectionViewFlowLayout)?.itemSize = Self.itemSize
        collectionView.collectionViewLayout?.invalidateLayout()
        appliedRevision = revision
        appliedRowCount = rowCount
        // 行集合变了，旧缩略图可能对不上号，清掉重来。
        cancelAllThumbnails()
        thumbnails.removeAll()
        collectionView.reloadData()
        // 视图刚建好时窗口可能还没布局，等这一轮跑完再按可见范围取缩略图。
        DispatchQueue.main.async { [weak self] in
            self?.generateThumbnailsForVisibleItems()
        }
    }

    private func cancelAllThumbnails() {
        for request in pending.values {
            QLThumbnailGenerator.shared.cancel(request)
        }
        pending.removeAll()
    }

    /// 只给可见项生成缩略图。
    private func generateThumbnailsForVisibleItems() {
        let visible = collectionView.indexPathsForVisibleItems()
        for indexPath in visible {
            let row = indexPath.item
            guard thumbnails[row] == nil, pending[row] == nil,
                  let entry = loader?.row(at: row)
            else { continue }
            // 文件夹与软件包直接用系统图标，不必生成缩略图。
            if entry.kind == .dir || entry.kind == .package { continue }
            requestThumbnail(row: row, path: entry.path)
        }
    }

    private func requestThumbnail(row: Int, path: String) {
        // iCloud 占位文件的内容不在本地，生成缩略图会把文件下载下来，
        // 所以直接跳过，用类型图标代替。
        if let entry = loader?.row(at: row), entry.isDataless { return }
        let scale = collectionView.window?.backingScaleFactor ?? 2
        let request = QLThumbnailGenerator.Request(
            fileAt: URL(fileURLWithPath: path, isDirectory: false),
            size: Self.thumbnailSize,
            scale: scale,
            representationTypes: .thumbnail
        )
        let requestID = ObjectIdentifier(request)
        pending[row] = request
        QLThumbnailGenerator.shared.generateBestRepresentation(for: request) { [weak self] representation, _ in
            guard let self, let representation else {
                Task { @MainActor in if self?.pending[row].map(ObjectIdentifier.init) == requestID { self?.pending[row] = nil } }
                return
            }
            Task { @MainActor in
                guard self.pending[row].map(ObjectIdentifier.init) == requestID else { return }
                self.pending[row] = nil
                self.thumbnails[row] = representation.nsImage
                let indexPath = IndexPath(item: row, section: 0)
                if self.collectionView.indexPathsForVisibleItems().contains(indexPath) {
                    self.collectionView.reloadItems(at: [indexPath])
                }
            }
        }
    }

    @objc private func boundsDidChange() {
        scrollViewDidScroll()
    }

    /// 滚动后补生成新进入视野的缩略图，并取消已经滚出去的。
    func scrollViewDidScroll() {
        let visibleRows = Set(collectionView.indexPathsForVisibleItems().map(\.item))
        for (row, request) in pending where !visibleRows.contains(row) {
            QLThumbnailGenerator.shared.cancel(request)
            pending[row] = nil
        }
        generateThumbnailsForVisibleItems()
    }

    var selectedRows: [FileRow] {
        collectionView.selectionIndexPaths
            .sorted { $0.item < $1.item }
            .compactMap { loader?.row(at: $0.item) }
    }

    func perform(_ action: AppSettings.FileKey) {
        let rows = selectedRows
        guard let first = rows.first, let window = collectionView.window, let loader else { return }
        // 删除后靠 FSEvents 增量刷新，不再整目录重开（和列表视图一致）。
        let deletion = FileDeletion { }
        switch action {
        case .open: (first.kind == .dir ? onEnterFolder : onOpenFile)?(first.path)
        case .rename:
            guard rows.count == 1, let index = collectionView.selectionIndexPaths.first,
                  let cell = collectionView.item(at: index) as? IconItem else { return }
            cell.editName(first)
        case .trash: deletion.trash(rows.map(\.path), in: window)
        case .delete: deletion.confirmDelete(rows.map(\.path), in: window)
        }
    }

    var currentDirectory: String? { loader?.path }
}

// MARK: - 数据源与代理

extension IconGridController: NSCollectionViewDataSource {
    func collectionView(_ collectionView: NSCollectionView, numberOfItemsInSection section: Int) -> Int {
        loader?.rowCount ?? 0
    }

    func collectionView(
        _ collectionView: NSCollectionView,
        itemForRepresentedObjectAt indexPath: IndexPath
    ) -> NSCollectionViewItem {
        let item = collectionView.makeItem(
            withIdentifier: IconItem.identifier,
            for: indexPath
        )
        guard let cell = item as? IconItem else { return item }
        guard let entry = loader?.row(at: indexPath.item) else { return cell }
        cell.configure(entry: entry, thumbnail: thumbnails[indexPath.item])
        return cell
    }
}

extension IconGridController: NSCollectionViewDelegate {
    func collectionView(
        _ collectionView: NSCollectionView,
        didSelectItemsAt indexPaths: Set<IndexPath>
    ) {
        onSelectionChanged?(selectedRows)
    }

    func collectionView(
        _ collectionView: NSCollectionView,
        didDeselectItemsAt indexPaths: Set<IndexPath>
    ) {
        onSelectionChanged?(selectedRows)
    }
}

extension IconGridController: NSCollectionViewDelegateFlowLayout {
    func collectionView(
        _ collectionView: NSCollectionView,
        layout collectionViewLayout: NSCollectionViewLayout,
        sizeForItemAt indexPath: IndexPath
    ) -> NSSize {
        Self.itemSize
    }
}

/// 一个图标格子：缩略图 + 名字，选中样式跟 Finder 一致。
final class IconItem: NSCollectionViewItem, NSTextFieldDelegate {
    static let identifier = NSUserInterfaceItemIdentifier("IconItem")

    private let thumbView = NSImageView()
    private let nameLabel = NSTextField(labelWithString: "")
    private let selection = NSView()
    private var thumbWidth: NSLayoutConstraint!
    private var thumbHeight: NSLayoutConstraint!
    private var editing: FileRow?
    private var selectedLook = false { didSet { updateSelection() } }

    override func loadView() {
        view = NSView()
        selection.wantsLayer = true
        selection.layer?.cornerRadius = 8
        selection.isHidden = true
        selection.translatesAutoresizingMaskIntoConstraints = false
        thumbView.imageScaling = .scaleProportionallyUpOrDown
        thumbView.translatesAutoresizingMaskIntoConstraints = false
        thumbView.wantsLayer = true
        thumbView.layer?.borderWidth = 1
        thumbView.layer?.borderColor = NSColor.separatorColor.cgColor
        thumbView.layer?.cornerRadius = 4
        nameLabel.alignment = .center
        nameLabel.font = .systemFont(ofSize: 11)
        nameLabel.lineBreakMode = .byTruncatingMiddle
        nameLabel.maximumNumberOfLines = 2
        nameLabel.wantsLayer = true
        nameLabel.layer?.cornerRadius = 4
        nameLabel.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(selection)
        view.addSubview(thumbView)
        view.addSubview(nameLabel)
        thumbWidth = thumbView.widthAnchor.constraint(equalToConstant: IconGridController.thumbnailSize.width)
        thumbHeight = thumbView.heightAnchor.constraint(equalToConstant: IconGridController.thumbnailSize.height)
        NSLayoutConstraint.activate([
            thumbView.topAnchor.constraint(equalTo: view.topAnchor, constant: 8),
            thumbView.centerXAnchor.constraint(equalTo: view.centerXAnchor), thumbWidth, thumbHeight,
            selection.centerXAnchor.constraint(equalTo: thumbView.centerXAnchor),
            selection.centerYAnchor.constraint(equalTo: thumbView.centerYAnchor),
            selection.widthAnchor.constraint(equalTo: thumbView.widthAnchor, constant: 14),
            selection.heightAnchor.constraint(equalTo: thumbView.heightAnchor, constant: 14),
            nameLabel.topAnchor.constraint(equalTo: thumbView.bottomAnchor, constant: 6),
            nameLabel.leadingAnchor.constraint(greaterThanOrEqualTo: view.leadingAnchor, constant: 4),
            nameLabel.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            nameLabel.widthAnchor.constraint(lessThanOrEqualTo: view.widthAnchor, constant: -8),
        ])
    }

    func configure(entry: FileRow, thumbnail: NSImage?) {
        nameLabel.stringValue = entry.displayName
        let size = IconGridController.thumbnailSize.width
        if thumbWidth.constant != size { thumbWidth.constant = size; thumbHeight.constant = size }
        nameLabel.textColor = entry.isHidden ? .secondaryLabelColor : .labelColor
        thumbView.image = thumbnail ?? IconCache.shared.icon(forKind: entry.kind, name: entry.name, path: entry.path)
        updateSelection()
    }

    private func updateSelection() {
        let emphasized = view.window?.isKeyWindow ?? false
        selection.isHidden = !selectedLook
        selection.layer?.backgroundColor = emphasized
            ? NSColor.selectedContentBackgroundColor.withAlphaComponent(0.22).cgColor
            : NSColor.unemphasizedSelectedContentBackgroundColor.withAlphaComponent(0.22).cgColor
        nameLabel.drawsBackground = selectedLook
        nameLabel.backgroundColor = selectedLook
            ? (emphasized ? .selectedContentBackgroundColor : .unemphasizedSelectedContentBackgroundColor)
            : .clear
        nameLabel.textColor = selectedLook ? .alternateSelectedControlTextColor
            : (nameLabel.stringValue.isEmpty ? .labelColor : .labelColor)
    }

    func editName(_ row: FileRow) {
        editing = row
        nameLabel.stringValue = row.name
        nameLabel.isEditable = true
        nameLabel.delegate = self
        nameLabel.selectText(nil)
        nameLabel.currentEditor()?.selectedRange = NSRange(location: 0, length: (row.name as NSString).deletingPathExtension.utf16.count)
    }

    func controlTextDidEndEditing(_ notification: Notification) {
        guard let row = editing else { return }
        editing = nil
        nameLabel.isEditable = false
        let proposed = nameLabel.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        nameLabel.stringValue = row.displayName
        guard notification.userInfo?["NSTextMovement"] as? Int != NSTextMovement.cancel.rawValue,
              !proposed.isEmpty, proposed != row.name else { return }
        Task {
            let valid = await Task.detached { revalidatePaths(paths: [row.path]).first == true }.value
            if valid { OperationCenter.shared.rename(row.path, to: proposed) }
        }
    }

    override var isSelected: Bool {
        didSet { selectedLook = isSelected }
    }
}

/// SwiftUI 包装：滚动时补生成/取消缩略图。
struct IconGridView: NSViewRepresentable {
    @ObservedObject var loader: DirectoryLoader
    @ObservedObject private var settings = AppSettings.shared
    let onEnterFolder: (String) -> Void
    let onOpenFile: (String) -> Void
    var onSelectionChanged: (([FileRow]) -> Void)? = nil

    func makeCoordinator() -> IconGridController {
        IconGridController()
    }

    func makeNSView(context: Context) -> NSScrollView {
        let controller = context.coordinator
        controller.configure(
            loader: loader,
            onEnterFolder: onEnterFolder,
            onOpenFile: onOpenFile,
            onSelectionChanged: { rows in onSelectionChanged?(rows) }
        )
        controller.refreshIfNeeded(revision: loader.revision, rowCount: loader.rowCount)
        return controller.scrollView
    }

    func updateNSView(_ nsView: NSScrollView, context: Context) {
        let controller = context.coordinator
        controller.configure(
            loader: loader,
            onEnterFolder: onEnterFolder,
            onOpenFile: onOpenFile,
            onSelectionChanged: { rows in onSelectionChanged?(rows) }
        )
        controller.refreshIfNeeded(revision: loader.revision, rowCount: loader.rowCount)
    }
}
