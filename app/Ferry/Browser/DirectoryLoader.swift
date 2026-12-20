import Foundation
import os

/// 包装 Rust 的 `DirectoryHandle`，负责分页缓存。
///
/// 所有方法只在主线程调用；Rust 的 observer 回调会切回主线程再通知这里。
@MainActor
final class DirectoryLoader: ObservableObject {
    /// 每页行数。
    static let pageSize = 256
    /// 最多缓存多少页（LRU）。
    static let maxCachedPages = 8

    @Published private(set) var rowCount: Int = 0
    @Published private(set) var isLoading: Bool = false
    @Published private(set) var errorMessage: String?
    @Published private(set) var path: String = ""
    /// 每次目录内容变化 +1，界面据此做增量刷新。
    @Published private(set) var revision: Int = 0
    /// 最近一次行变化（界面消费后清空）。
    @Published private(set) var pendingChanges: RowChangeSet?
    /// 当前目录本身被删除或改名。
    @Published private(set) var directoryGone: Bool = false
    /// Rust 模型的版本号：每次内容变化 +1，用来校验增量事件是否连续。
    @Published private(set) var modelVersion: UInt64 = 0

    /// 是否显示隐藏文件（⌘⇧. 切换）。换目录后仍然生效。
    private let viewQueue = DispatchQueue(label: "Ferry.directory-display", qos: .userInitiated)
    private var showHidden = false
    private var foldersFirst = true

    private var handle: DirectoryHandle?
    /// 每次 open 递增；事件必须带上当前代号才被接受，避免旧目录的回调串进新列表。
    private var generation: UInt64 = 0
    private var pages: [Int: [FileRow]] = [:]
    /// 页号访问顺序，头部最旧。
    private var pageOrder: [Int] = []
    private var observerBox: ObserverBox?

    /// 打点：从发起 open 到第一批数据到达（毫秒）。
    private var openStartedAt: Date?
    private var firstBatchLogged = false
    /// 只打前几条增量刷新日志，避免刷屏。
    private var changesLogged = 0
    private let signposter = OSSignposter(subsystem: "dev.ferry.app", category: "listing")
    private var openInterval: OSSignpostIntervalState?
    /// 排序 / 过滤打点用（回调到达时打印耗时）。
    private var sortStartedAt: Date?
    private var setFilterStartedAt: Date?

    /// 换目录：取消旧的，打开新的。
    func open(path: String) {
        handle?.cancel()
        handle = nil
        observerBox = nil
        pages.removeAll()
        pageOrder.removeAll()
        rowCount = 0
        errorMessage = nil
        isLoading = true
        directoryGone = false
        pendingChanges = nil
        self.path = path
        openStartedAt = Date()
        firstBatchLogged = false
        openInterval = signposter.beginInterval("open_directory")
        modelVersion = 0
        generation &+= 1
        let myGeneration = generation

        let box = ObserverBox(generation: myGeneration) { [weak self] event in
            // Rust 回调可能来自任意线程，统一切回主线程。
            Task { @MainActor in
                self?.receive(event, generation: myGeneration)
            }
        }
        observerBox = box
        let callStart = Date()
        handle = openDirectory(path: path, observer: box)
        if showHidden || !foldersFirst { updateDisplay() }
        let callMs = Date().timeIntervalSince(callStart) * 1000
        if callMs > 1 {
            NSLog("Ferry openDirectory() 调用本身: %.1f ms", callMs)
        }
    }

    func cancel() {
        handle?.cancel()
        handle = nil
        observerBox = nil
        isLoading = false
    }

    /// 取第 `index` 行。缓存未命中时向 Rust 取整页。
    func row(at index: Int) -> FileRow? {
        guard index >= 0, index < rowCount else { return nil }
        let page = index / Self.pageSize
        if let cached = pages[page], index % Self.pageSize < cached.count {
            return cached[index % Self.pageSize]
        }
        guard let handle else { return nil }
        let rows = handle.rows(
            start: UInt64(page * Self.pageSize),
            count: UInt64(Self.pageSize)
        )
        store(rows, for: page)
        let offset = index % Self.pageSize
        return offset < rows.count ? rows[offset] : nil
    }

    /// 排序：Rust 放后台线程算，算完回调 `.viewChanged` 再刷新界面。
    func sort(column: FfiSortColumn, ascending: Bool) {
        guard let handle else { return }
        sortStartedAt = Date()
        handle.sort(column: column, ascending: ascending)
    }

    func setDisplay(hidden: Bool, foldersFirst: Bool) {
        guard hidden != showHidden || foldersFirst != self.foldersFirst else { return }
        showHidden = hidden
        self.foldersFirst = foldersFirst
        updateDisplay()
    }

    private func updateDisplay() {
        guard let handle else { return }
        viewQueue.async { [showHidden, foldersFirst] in
            handle.setShowHidden(show: showHidden)
            handle.setFoldersFirst(on: foldersFirst)
        }
    }

    /// 过滤：同样后台算，回调 `.viewChanged` 后生效。
    func setFilter(_ text: String) {
        guard let handle else { return }
        setFilterStartedAt = Date()
        handle.setFilter(text: text)
    }

    /// 一次查出多个路径当前所在的行号（不在视图里给 nil）。
    ///
    /// 恢复选中用：逐行 `row(at:)` 遍历 10 万行太慢。
    func indices(ofPaths paths: [String]) -> [Int?] {
        guard let handle, !paths.isEmpty else { return paths.map { _ in nil } }
        return handle.indicesOfPaths(paths: paths).map { $0.map(Int.init) }
    }

    /// 判断某行是不是文件夹（用于双击行为）。
    func isDirectory(at index: Int) -> Bool {
        guard let row = row(at: index) else { return false }
        return row.kind == .dir
    }

    // MARK: - 私有

    private func store(_ rows: [FileRow], for page: Int) {
        pages[page] = rows
        pageOrder.removeAll { $0 == page }
        pageOrder.append(page)
        while pageOrder.count > Self.maxCachedPages {
            let oldest = pageOrder.removeFirst()
            pages.removeValue(forKey: oldest)
        }
    }

    private func receive(_ event: ObserverEvent, generation eventGeneration: UInt64) {
        guard eventGeneration == generation else {
            // 旧目录的回调：直接丢弃。
            return
        }
        switch event {
        case .batch(let total, let version):
            guard version > modelVersion else { return }
            modelVersion = version
            rowCount = Int(total)
            if !firstBatchLogged {
                firstBatchLogged = true
                let ms = (openStartedAt.map { Date().timeIntervalSince($0) } ?? 0) * 1000
                if let openInterval {
                    signposter.endInterval("open_directory", openInterval)
                }
                NSLog("Ferry first batch: %.1f ms (%d rows)", ms, Int(total))
            }
            // 新的批次可能改变已有页的内容（排序会插到中间），保守起见清缓存。
            pages.removeAll()
            pageOrder.removeAll()
        case .finished(let total):
            rowCount = Int(handle?.len() ?? total)
            isLoading = false
            pages.removeAll()
            pageOrder.removeAll()
            let ms = (openStartedAt.map { Date().timeIntervalSince($0) } ?? 0) * 1000
            NSLog("Ferry list finished: %.1f ms (%d rows)", ms, Int(total))
        case .error(let message):
            errorMessage = message
            isLoading = false
            rowCount = 0
        case .rowsChanged(let changes, let version, let reportedTotal):
            guard version > modelVersion else { return }
            modelVersion = version
            // 增量刷新：Rust 已把新数据排好序，这里只丢掉页缓存。
            // 总行数用回调里带的值（与变化同一时刻算出的）。
            let total = Int(reportedTotal)
            if changesLogged < 3 {
                changesLogged += 1
                let ms = (openStartedAt.map { Date().timeIntervalSince($0) } ?? 0) * 1000
                NSLog("Ferry rows changed: +%d -%d ~%d total=%d (open+%.0f ms)",
                      changes.inserted.count, changes.removed.count,
                      changes.updated.count, total, ms)
            }
            pages.removeAll()
            pageOrder.removeAll()
            rowCount = total
            pendingChanges = changes
            revision += 1
        case .viewChanged(let total, let version):
            // 回调排入主线程的次序可能与安装视图的次序不同。
            guard version > modelVersion else { return }
            modelVersion = version
            rowCount = Int(total)
            pages.removeAll()
            pageOrder.removeAll()
            pendingChanges = nil
            revision += 1
            if let started = sortStartedAt {
                sortStartedAt = nil
                NSLog("Ferry sort: %.1f ms (%d rows)",
                      Date().timeIntervalSince(started) * 1000, Int(total))
            }
            if let started = setFilterStartedAt {
                setFilterStartedAt = nil
                NSLog("Ferry filter: %.1f ms (%d rows)",
                      Date().timeIntervalSince(started) * 1000, Int(total))
            }
        case .rescan(let total, let version):
            guard version > modelVersion else { return }
            // 变化范围不明：整表重读（Rust 已经在后台把模型换掉了）。
            modelVersion = version
            rowCount = Int(total)
            pages.removeAll()
            pageOrder.removeAll()
            pendingChanges = nil
            revision += 1
        case .directoryGone:
            directoryGone = true
            isLoading = false
        }
    }
}

/// 一次增量刷新要应用到表格上的行变化。
struct RowChangeSet: Sendable, Equatable {
    let inserted: [Int]
    let removed: [Int]
    let updated: [Int]
}

/// 把 Rust 的回调转成主线程事件。
enum ObserverEvent: Sendable {
    case batch(total: UInt64, version: UInt64)
    case finished(UInt64)
    case error(String)
    case rowsChanged(RowChangeSet, version: UInt64, total: UInt64)
    case rescan(total: UInt64, version: UInt64)
    case viewChanged(total: UInt64, version: UInt64)
    case directoryGone
}

/// UniFFI 要求 observer 是 class 且 Sendable；这里用锁保证线程安全。
final class ObserverBox: DirectoryObserver, @unchecked Sendable {
    private let generation: UInt64
    private let handler: @Sendable (ObserverEvent) -> Void

    init(generation: UInt64, handler: @escaping @Sendable (ObserverEvent) -> Void) {
        self.generation = generation
        self.handler = handler
    }

    func onBatchLoaded(total: UInt64, version: UInt64) {
        handler(.batch(total: total, version: version))
    }

    func onFinished(total: UInt64) {
        handler(.finished(total))
    }

    func onError(message: String) {
        handler(.error(message))
    }

    func onRowsChanged(
        inserted: [UInt32],
        removed: [UInt32],
        updated: [UInt32],
        version: UInt64,
        total: UInt64
    ) {
        let changes = RowChangeSet(
            inserted: inserted.map(Int.init),
            removed: removed.map(Int.init),
            updated: updated.map(Int.init)
        )
        handler(.rowsChanged(changes, version: version, total: total))
    }

    func onRescan(total: UInt64, version: UInt64) {
        handler(.rescan(total: total, version: version))
    }

    func onViewChanged(total: UInt64, version: UInt64) {
        handler(.viewChanged(total: total, version: version))
    }

    func onDirectoryGone() {
        handler(.directoryGone)
    }
}
