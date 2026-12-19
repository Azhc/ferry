import AppKit

/// 访达标签缓存。
///
/// 读写在后台线程调 Rust（界面线程不做磁盘 IO），结果回到主线程再通知界面。
@MainActor
final class TagStore: ObservableObject {
    static let shared = TagStore()

    /// 标签变化后发出的通知（object 为 nil，界面刷新可见行的色点）。
    static let didChange = Notification.Name("FerryTagStoreDidChange")

    /// 路径 → 标签（空数组表示确认过没有标签；不在表里表示还没读过）。
    private var cache: [String: [FfiTag]] = [:]
    /// 正在读取的路径，避免重复请求。
    private var pending: Set<String> = []

    private init() {}

    /// 已经缓存过的标签；没读过返回 nil。
    func cachedTags(for path: String) -> [FfiTag]? {
        cache[path]
    }

    /// 补读还没缓存的路径（后台线程，不阻塞界面）。
    func prefetch(paths: [String]) {
        let missing = paths.filter { cache[$0] == nil && !pending.contains($0) }
        guard !missing.isEmpty else { return }
        for path in missing {
            pending.insert(path)
        }
        Task { [weak self] in
            let result = await Task.detached(priority: .utility) {
                readTagsMany(paths: missing)
            }.value
            self?.apply(result, for: missing)
        }
    }

    /// 写入标签（后台线程），缓存立刻更新，界面立即看到色点。
    func setTags(_ tags: [FfiTag], for paths: [String]) {
        guard !paths.isEmpty else { return }
        for path in paths {
            cache[path] = tags
        }
        NotificationCenter.default.post(name: Self.didChange, object: nil)
        Task { [weak self] in
            await Task.detached(priority: .utility) {
                for path in paths {
                    _ = writeTags(path: path, tags: tags)
                }
            }.value
            self?.refresh(paths: paths)
        }
    }

    /// 丢掉缓存重新读（写完标签后确认落盘结果）。
    private func refresh(paths: [String]) {
        for path in paths {
            cache.removeValue(forKey: path)
            pending.remove(path)
        }
        prefetch(paths: paths)
    }

    private func apply(_ result: [[FfiTag]], for paths: [String]) {
        for (index, path) in paths.enumerated() {
            cache[path] = index < result.count ? result[index] : []
            pending.remove(path)
        }
        NotificationCenter.default.post(name: Self.didChange, object: nil)
    }

    // MARK: - 颜色

    /// 访达标签的颜色序号：0 无颜色，1 灰、2 绿、3 紫、4 蓝、5 黄、6 红、7 橙。
    static func color(for index: UInt8) -> NSColor? {
        switch index {
        case 1: return .systemGray
        case 2: return .systemGreen
        case 3: return .systemPurple
        case 4: return .systemBlue
        case 5: return .systemYellow
        case 6: return .systemRed
        case 7: return .systemOrange
        default: return nil
        }
    }

    /// 右键菜单里可选的标签（名称, 颜色序号）。
    static let palette: [(name: String, color: UInt8)] = [
        ("红色", 6),
        ("橙色", 7),
        ("黄色", 5),
        ("绿色", 2),
        ("蓝色", 4),
        ("紫色", 3),
        ("灰色", 1),
    ]
}
