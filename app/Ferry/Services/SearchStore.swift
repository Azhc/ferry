import Foundation

/// 全局文件名搜索：Rust 在后台建索引，这里只持有状态。
///
/// 索引文件在 `~/Library/Application Support/Ferry/index.txt`，
/// 第一次打开时如果为空就后台建一次（约 3 秒，47 万条）。
@MainActor
final class SearchStore: ObservableObject {
    static let shared = SearchStore()

    @Published private(set) var results: [FfiSearchHit] = []
    @Published private(set) var isBuilding = false
    @Published private(set) var entryCount: UInt64 = 0
    @Published private(set) var query: String = ""

    private let index = SearchIndex()
    private var observerBox: IndexObserverBox?
    private var didStart = false
    /// 输入防抖，避免每敲一个字符就搜一次全表。
    private var searchTask: Task<Void, Never>?

    private init() {}

    /// 第一次调用时准备索引：已有就绪的索引直接用，没有就后台建。
    func prepare() {
        guard !didStart else { return }
        didStart = true
        let status = index.status()
        entryCount = status.entries
        if status.ready {
            return
        }
        build()
    }

    /// 重建索引（后台线程，界面显示「正在建立索引…」）。
    func build() {
        guard !isBuilding else { return }
        isBuilding = true
        let box = IndexObserverBox { [weak self] event in
            Task { @MainActor in
                self?.receive(event)
            }
        }
        observerBox = box
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        index.build(root: home, observer: box)
    }

    /// 取消建索引。
    func cancelBuild() {
        index.cancel()
        isBuilding = false
        observerBox = nil
    }

    /// 输入变化：防抖 120 ms 后搜。
    func updateQuery(_ text: String) {
        query = text
        searchTask?.cancel()
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            results = []
            return
        }
        searchTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 120_000_000)
            guard !Task.isCancelled, let self else { return }
            self.results = self.index.search(query: trimmed, limit: 200)
        }
    }

    private func receive(_ event: IndexEvent) {
        switch event {
        case let .progress(entries):
            entryCount = entries
        case let .ready(entries):
            entryCount = entries
            isBuilding = false
            observerBox = nil
            // 建完索引后如果输入框里已经有词，立刻补搜一次。
            if !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                results = index.search(
                    query: query.trimmingCharacters(in: .whitespacesAndNewlines),
                    limit: 200
                )
            }
        }
    }
}

enum IndexEvent: Sendable {
    case progress(UInt64)
    case ready(UInt64)
}

/// Rust 回调来自后台线程，这里只转发。
final class IndexObserverBox: IndexObserver, @unchecked Sendable {
    private let handler: @Sendable (IndexEvent) -> Void

    init(handler: @escaping @Sendable (IndexEvent) -> Void) {
        self.handler = handler
    }

    func onProgress(entries: UInt64) {
        handler(.progress(entries))
    }

    func onReady(entries: UInt64) {
        handler(.ready(entries))
    }
}
