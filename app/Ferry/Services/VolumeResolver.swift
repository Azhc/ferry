import Foundation

/// 判断两个路径是否在同一卷。
///
/// 拖拽的默认操作是「同卷移动、跨卷复制」，这需要 `stat` 取设备号；
/// 磁盘访问不能放在界面线程，所以统一走后台队列，并把结果缓存起来。
enum VolumeResolver {
    private static let queue = DispatchQueue(label: "dev.ferry.app.volume", qos: .userInitiated)
    private static let lock = NSLock()
    private static var cache: [String: UInt64] = [:]
    private static var missing: Set<String> = []

    /// 异步比较两个路径是否同卷；回调固定回到主线程。
    static func sameVolume(_ first: String, _ second: String, completion: @escaping (Bool) -> Void) {
        queue.async {
            let firstID = volumeID(for: first)
            let secondID = volumeID(for: second)
            let same = firstID != nil && firstID == secondID
            DispatchQueue.main.async { completion(same) }
        }
    }

    private static func volumeID(for path: String) -> UInt64? {
        lock.lock()
        if let cached = cache[path] {
            lock.unlock()
            return cached
        }
        if missing.contains(path) {
            lock.unlock()
            return nil
        }
        lock.unlock()

        let id = volumeId(path: path)

        lock.lock()
        if let id {
            cache[path] = id
        } else {
            missing.insert(path)
        }
        lock.unlock()
        return id
    }

    /// 目录内容变了（路径被删除/重建）时清掉缓存。
    static func invalidate(paths: [String]) {
        lock.lock()
        for path in paths {
            cache.removeValue(forKey: path)
            missing.remove(path)
        }
        lock.unlock()
    }
}
