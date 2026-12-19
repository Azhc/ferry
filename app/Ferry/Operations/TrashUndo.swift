import Foundation

/// 记录「移到废纸篓」的操作，支持 ⌘Z 撤销（把项目从废纸篓移回原位置）。
///
/// 设计文档第七节阶段 4：废纸篓在 Swift 端调用 FileManager.trashItem，
/// 并记录原位置，支持 ⌘Z 撤销删除。
@MainActor
final class TrashUndo {
    struct Entry {
        let originalPath: String
        let trashedPath: String
    }

    static let shared = TrashUndo()

    /// 撤销栈：每次「移到废纸篓」压一组（一次可以删多个项目）。
    private var stack: [[Entry]] = []
    /// 当前是否可撤销（供菜单项启用/禁用）。
    private(set) var canUndo: Bool = false

    private init() {}

    func record(_ entries: [Entry]) {
        guard !entries.isEmpty else { return }
        stack.append(entries)
        canUndo = true
    }

    /// 撤销最近一次移到废纸篓。返回成功移回的项目数。
    @discardableResult
    func undoLast() -> Int {
        guard let entries = stack.popLast() else { return 0 }
        var restored = 0
        for entry in entries {
            let from = URL(fileURLWithPath: entry.trashedPath)
            var to = URL(fileURLWithPath: entry.originalPath)
            // 原位置已经有同名项目：加序号避开，不覆盖用户现有文件。
            if FileManager.default.fileExists(atPath: to.path) {
                to = uniqueDestination(for: to)
            }
            do {
                try FileManager.default.moveItem(at: from, to: to)
                restored += 1
            } catch {
                NSLog("Ferry 撤销删除失败 %@: %@", entry.originalPath, error.localizedDescription)
            }
        }
        canUndo = !stack.isEmpty
        return restored
    }

    private func uniqueDestination(for url: URL) -> URL {
        let dir = url.deletingLastPathComponent()
        let ext = url.pathExtension
        let base = url.deletingPathExtension().lastPathComponent
        var index = 2
        while true {
            let name = ext.isEmpty ? "\(base) \(index)" : "\(base) \(index).\(ext)"
            let candidate = dir.appendingPathComponent(name)
            if !FileManager.default.fileExists(atPath: candidate.path) {
                return candidate
            }
            index += 1
        }
    }
}
