import Foundation

/// 文件夹大小：后台算、可取消、按路径缓存。
///
/// 界面线程只读内存里的 `sizes`；真正的遍历在 Rust 后台线程里做，
/// 每算完一个目录回调一次 `onSize`。
@MainActor
final class FolderSizeStore: ObservableObject {
    static let shared = FolderSizeStore()

    /// 已算出的文件夹大小（字节）。
    @Published private(set) var sizes: [String: UInt64] = [:]
    /// 正在计算的路径。
    @Published private(set) var computing: Set<String> = []
    /// 每算出一个大小 +1，界面据此只重画可见行。
    @Published private(set) var revision: Int = 0

    private var handle: FolderSizeHandle?
    private var observerBox: SizeObserverBox?
    private var watchedPath: String = ""

    private init() {}

    /// 换目录：取消上一批计算，清掉「计算中」状态（大小缓存保留）。
    func prepare(for path: String) {
        if watchedPath != path {
            cancel()
            watchedPath = path
        }
    }

    /// 发起一批计算。已算过的路径直接跳过。
    func request(paths: [String]) {
        let wanted = paths.filter { sizes[$0] == nil && !computing.contains($0) }
        guard !wanted.isEmpty else { return }
        computing.formUnion(wanted)

        let box = SizeObserverBox { [weak self] event in
            Task { @MainActor in
                self?.receive(event)
            }
        }
        observerBox = box
        handle = computeFolderSizes(paths: wanted, observer: box)
    }

    /// 取消当前计算（已算出的结果保留）。
    func cancel() {
        handle?.cancel()
        handle = nil
        observerBox = nil
        computing.removeAll()
        // 让界面把「计算中…」改回「—」。
        revision += 1
    }

    /// 目录内容变化后让指定路径失效（FSEvents 的增量通知）。
    func invalidate(paths: [String]) {
        guard !paths.isEmpty else { return }
        for path in paths {
            sizes.removeValue(forKey: path)
        }
        revision += 1
    }

    private func receive(_ event: SizeEvent) {
        switch event {
        case let .size(path, bytes):
            sizes[path] = bytes
            computing.remove(path)
            revision += 1
        case .done:
            handle = nil
            observerBox = nil
            computing.removeAll()
        }
    }
}

enum SizeEvent: Sendable {
    case size(String, UInt64)
    case done
}

/// Rust 回调可能来自任意线程，这里只做一次转发。
final class SizeObserverBox: SizeObserver, @unchecked Sendable {
    private let handler: @Sendable (SizeEvent) -> Void

    init(handler: @escaping @Sendable (SizeEvent) -> Void) {
        self.handler = handler
    }

    func onSize(path: String, size: UInt64) {
        handler(.size(path, size))
    }

    func onDone() {
        handler(.done)
    }
}
