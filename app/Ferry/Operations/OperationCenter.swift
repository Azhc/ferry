import AppKit
import Foundation
import os

/// 一次文件操作的界面状态。
struct OperationItem: Identifiable {
    enum State {
        case running
        case paused
        case done(copied: UInt64, skipped: UInt64)
        case cancelled
        case failed(String)
    }

    let id = UUID()
    /// Rust 侧的任务 ID（`submit` 的返回值），回调靠它对应。
    var taskID: UInt64 = 0
    var title: String
    var doneBytes: UInt64 = 0
    var totalBytes: UInt64 = 0
    var current: String = ""
    var bytesPerSecond: UInt64 = 0
    var state: State = .running
    /// 额外说明（例如「冲突已自动跳过」）。
    var note: String?
    var keptBoth = 0
    var autoSkipped = 0
    var conflictSummary: String? {
        var messages: [String] = []
        if keptBoth > 0 { messages.append("已按设置保留两者（\(keptBoth) 个同名项目）") }
        if autoSkipped > 0 { messages.append("已按设置跳过 \(autoSkipped) 个同名项目") }
        return messages.isEmpty ? nil : messages.joined(separator: "，")
    }

    /// 按最近速度估算的剩余秒数（速度为 0 时返回 nil）。
    var estimatedSecondsRemaining: Double? {
        guard bytesPerSecond > 0, totalBytes > doneBytes else { return nil }
        return Double(totalBytes - doneBytes) / Double(bytesPerSecond)
    }

    var fraction: Double {
        guard totalBytes > 0 else { return state.isTerminal ? 1 : 0 }
        return min(1, Double(doneBytes) / Double(totalBytes))
    }

    var isFinished: Bool { state.isTerminal }
}

extension OperationItem.State {
    var isTerminal: Bool {
        switch self {
        case .running, .paused: return false
        case .done, .cancelled, .failed: return true
        }
    }
}

/// 包装 Rust 的 `OperationQueue`：发任务、收进度、弹冲突对话框。
///
/// Rust 的回调来自后台线程，这里统一切回主线程再改 @Published 状态。
@MainActor
final class OperationCenter: ObservableObject {
    static let shared = OperationCenter()

    @Published private(set) var items: [OperationItem] = []
    /// 有未完成的操作时显示底部进度条。
    @Published private(set) var hasActiveWork = false

    private var queue: OperationQueue?
    private var observerBox: OperationObserverBox?
    private let signposter = OSSignposter(subsystem: "dev.ferry.app", category: "operations")

    private init() {
        let box = OperationObserverBox()
        observerBox = box
        queue = OperationQueue(observer: box)
        box.attach { [weak self] event in
            Task { @MainActor in
                self?.handle(event)
            }
        }
    }

    // MARK: - 发起任务

    /// 任务结束时的回调（主线程，按 taskID 存）。
    private var finishCallbacks: [UInt64: (FfiOpOutcome) -> Void] = [:]

    func copy(_ paths: [String], to destination: String) {
        submit(.copy(sources: paths, destination: destination), title: "复制")
    }

    /// `onFinish` 在主线程、任务结束时调用（带结果）。
    func move(_ paths: [String], to destination: String, onFinish: ((FfiOpOutcome) -> Void)? = nil) {
        let taskID = submit(.move(sources: paths, destination: destination), title: "移动")
        if let onFinish {
            finishCallbacks[taskID] = onFinish
        }
    }

    func rename(_ path: String, to newName: String) {
        submit(.rename(from: path, toName: newName), title: "重命名")
    }

    func batchRename(in directory: String, pairs: [(String, String)]) {
        let changes = pairs.map { FfiRenamePair(oldName: $0.0, newName: $0.1) }
        submit(.batchRename(directory: directory, pairs: changes), title: "批量重命名")
    }

    func newFolder(in parent: String, name: String) {
        submit(.newFolder(parent: parent, name: name), title: "新建文件夹")
    }

    func deletePermanently(_ paths: [String]) {
        submit(.delete(targets: paths), title: "删除")
    }

    func cancelCurrent() {
        queue?.cancelCurrent()
    }

    /// 取消指定任务（排队中的也能取消）。
    func cancel(taskID: UInt64) {
        queue?.cancel(taskId: taskID)
        if let index = items.firstIndex(where: { $0.taskID == taskID }),
           !items[index].isFinished {
            items[index].state = .cancelled
            hasActiveWork = items.contains { !$0.isFinished }
        }
    }

    func pauseCurrent() {
        queue?.pause()
    }

    func resumeCurrent() {
        queue?.resume()
    }

    func clearFinished() {
        items.removeAll { $0.isFinished }
        hasActiveWork = items.contains { !$0.isFinished }
    }

    @discardableResult
    private func submit(_ task: FfiOpTask, title: String) -> UInt64 {
        let taskID = queue?.submit(task: task) ?? 0
        items.append(OperationItem(taskID: taskID, title: title))
        hasActiveWork = true
        return taskID
    }

    // MARK: - 回调

    private func handle(_ event: OperationEvent) {
        switch event {
        case .started(let taskID, let title, let total):
            if let index = index(of: taskID) {
                items[index].title = title
                items[index].totalBytes = total
            } else {
                items.append(OperationItem(taskID: taskID, title: title, totalBytes: total))
            }
            hasActiveWork = true

        case .progress(let taskID, let progress):
            guard let index = index(of: taskID) else { return }
            items[index].doneBytes = progress.doneBytes
            items[index].totalBytes = progress.totalBytes
            items[index].current = progress.current
            items[index].bytesPerSecond = progress.bytesPerSecond

        case .conflict(let taskID, let source, let destination, let reply):
            guard let index = index(of: taskID) else { reply(.cancel); return }
            switch AppSettings.shared.conflictDefault {
            case .ask:
                presentConflict(taskID: taskID, source: source, destination: destination, reply: reply)
            case .keepBoth:
                items[index].keptBoth += 1
                reply(.keepBoth)
            case .skip:
                items[index].autoSkipped += 1
                reply(.skip)
            }

        case .note(let taskID, let text):
            if let index = index(of: taskID) {
                items[index].note = text
            }

        case .finished(let taskID, let outcome):
            guard let index = index(of: taskID) else { return }
            switch outcome {
            case .done(let copied, let skipped):
                items[index].state = .done(copied: copied, skipped: skipped)
                items[index].doneBytes = items[index].totalBytes
            case .partiallyDone(let copied, let skipped, let warnings):
                items[index].state = .done(copied: copied, skipped: skipped)
                items[index].doneBytes = items[index].totalBytes
                items[index].note = warnings.joined(separator: "；")
            case .cancelled:
                items[index].state = .cancelled
            case .failed(let message):
                items[index].state = .failed(message)
            }
            hasActiveWork = items.contains { !$0.isFinished }
            if let callback = finishCallbacks.removeValue(forKey: taskID) {
                callback(outcome)
            }
        }
    }

    private func index(of taskID: UInt64) -> Int? {
        items.firstIndex { $0.taskID == taskID }
    }

    /// 冲突对话框：挂在主窗口上的 sheet（不阻塞主线程，其他窗口/标签仍可操作）。
    ///
    /// Rust 侧在后台线程等回复；用户在 sheet 里点完按钮后，通过 `reply` 把选择送回去。
    /// 没有可用窗口时退回同步弹框。
    private func presentConflict(
        taskID: UInt64,
        source: String,
        destination: String,
        reply: @escaping @Sendable (FfiConflictChoice) -> Void
    ) {
        if let index = index(of: taskID) {
            items[index].note = nil
        }
        let alert = NSAlert()
        alert.messageText = "「\((destination as NSString).lastPathComponent)」已存在"
        alert.informativeText = "目标文件夹中已经有同名项目。要如何处理？\n\n来源：\(source)"
        alert.alertStyle = .warning
        alert.addButton(withTitle: "替换")
        alert.addButton(withTitle: "跳过")
        alert.addButton(withTitle: "保留两者")
        alert.addButton(withTitle: "取消")
        alert.showsSuppressionButton = true
        alert.suppressionButton?.title = "对后续所有冲突执行同样操作"

        let finish: (NSApplication.ModalResponse) -> Void = { response in
            let sticky = alert.suppressionButton?.state == .on
            let choice: FfiConflictChoice
            switch response {
            case .alertFirstButtonReturn:
                choice = sticky ? .replaceAll : .replace
            case .alertSecondButtonReturn:
                choice = sticky ? .skipAll : .skip
            case .alertThirdButtonReturn:
                choice = sticky ? .keepBothAll : .keepBoth
            default:
                choice = .cancel
            }
            reply(choice)
        }

        if let window = NSApp.keyWindow ?? NSApp.mainWindow ?? NSApp.windows.first(where: { $0.isVisible }) {
            alert.beginSheetModal(for: window, completionHandler: finish)
        } else {
            finish(alert.runModal())
        }
    }
}

/// Rust 回调事件。
enum OperationEvent: Sendable {
    case started(taskID: UInt64, title: String, totalBytes: UInt64)
    case progress(taskID: UInt64, progress: FfiOpProgress)
    case conflict(
        taskID: UInt64,
        source: String,
        destination: String,
        reply: @Sendable (FfiConflictChoice) -> Void
    )
    case finished(taskID: UInt64, outcome: FfiOpOutcome)
    /// 给某个任务的进度面板加一行说明。
    case note(taskID: UInt64, text: String)
}

/// 把 UniFFI 的 `OpObserver` 回调转成事件，并切回主线程。
final class OperationObserverBox: OpObserver, @unchecked Sendable {
    private let lock = NSLock()
    private var handler: (@Sendable (OperationEvent) -> Void)?

    func attach(_ handler: @escaping @Sendable (OperationEvent) -> Void) {
        lock.lock()
        self.handler = handler
        lock.unlock()
    }

    private var current: (@Sendable (OperationEvent) -> Void)? {
        lock.lock()
        defer { lock.unlock() }
        return handler
    }

    func onStarted(taskId: UInt64, title: String, totalBytes: UInt64) {
        current?(.started(taskID: taskId, title: title, totalBytes: totalBytes))
    }

    func onProgress(taskId: UInt64, progress: FfiOpProgress) {
        current?(.progress(taskID: taskId, progress: progress))
    }

    /// 冲突询问必须同步返回，所以这里用信号量等主线程弹完对话框。
    func onConflict(taskId: UInt64, source: String, destination: String) -> FfiConflictChoice {
        guard let handler = current else { return .skip }
        let semaphore = DispatchSemaphore(value: 0)
        let box = ChoiceBox()
        handler(.conflict(
            taskID: taskId,
            source: source,
            destination: destination
        ) { choice in
            box.set(choice)
            semaphore.signal()
        })
        // 给用户 5 分钟处理冲突，超时按跳过处理，避免永久卡住队列。
        if semaphore.wait(timeout: .now() + 300) == .timedOut {
            // 在进度面板写明「已自动跳过」，否则用户会以为文件被悄悄丢了。
            handler(.note(
                taskID: taskId,
                text: "冲突对话框超时，已自动跳过「\((destination as NSString).lastPathComponent)」"
            ))
            return .skip
        }
        return box.get()
    }

    func onFinished(taskId: UInt64, outcome: FfiOpOutcome) {
        current?(.finished(taskID: taskId, outcome: outcome))
    }
}

/// 跨线程传冲突选择。
final class ChoiceBox: @unchecked Sendable {
    private let lock = NSLock()
    private var value: FfiConflictChoice = .skip

    func set(_ choice: FfiConflictChoice) {
        lock.lock()
        value = choice
        lock.unlock()
    }

    func get() -> FfiConflictChoice {
        lock.lock()
        defer { lock.unlock() }
        return value
    }
}
