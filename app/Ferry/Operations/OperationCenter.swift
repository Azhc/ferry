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
    var title: String
    var doneBytes: UInt64 = 0
    var totalBytes: UInt64 = 0
    var current: String = ""
    var bytesPerSecond: UInt64 = 0
    var state: State = .running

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

    func copy(_ paths: [String], to destination: String) {
        submit(.copy(sources: paths, destination: destination), title: "复制")
    }

    func move(_ paths: [String], to destination: String) {
        submit(.move(sources: paths, destination: destination), title: "移动")
    }

    func rename(_ path: String, to newName: String) {
        submit(.rename(from: path, toName: newName), title: "重命名")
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

    private func submit(_ task: FfiOpTask, title: String) {
        items.append(OperationItem(title: title))
        hasActiveWork = true
        queue?.submit(task: task)
    }

    // MARK: - 回调

    private func handle(_ event: OperationEvent) {
        switch event {
        case .started(let title, let total):
            if let index = lastRunningIndex() {
                items[index].title = title
                items[index].totalBytes = total
            } else {
                items.append(OperationItem(title: title, totalBytes: total))
            }
            hasActiveWork = true

        case .progress(let progress):
            guard let index = lastRunningIndex() else { return }
            items[index].doneBytes = progress.doneBytes
            items[index].totalBytes = progress.totalBytes
            items[index].current = progress.current
            items[index].bytesPerSecond = progress.bytesPerSecond

        case .conflict(let source, let destination, let reply):
            let choice = askConflict(source: source, destination: destination)
            reply(choice)

        case .finished(let outcome):
            guard let index = lastRunningIndex() else { return }
            switch outcome {
            case .done(let copied, let skipped):
                items[index].state = .done(copied: copied, skipped: skipped)
                items[index].doneBytes = items[index].totalBytes
            case .cancelled:
                items[index].state = .cancelled
            case .failed(let message):
                items[index].state = .failed(message)
            }
            hasActiveWork = items.contains { !$0.isFinished }
        }
    }

    private func lastRunningIndex() -> Int? {
        items.lastIndex { !$0.isFinished }
    }

    /// 同步弹冲突对话框（Rust 在后台线程等这个返回值）。
    ///
    /// 注意：这里必须用 `runModal()`，不能用异步回调，否则 Rust 侧无法返回选择。
    private func askConflict(source: String, destination: String) -> FfiConflictChoice {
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

        let response = alert.runModal()
        let sticky = alert.suppressionButton?.state == .on

        switch response {
        case .alertFirstButtonReturn:
            return sticky ? .replaceAll : .replace
        case .alertSecondButtonReturn:
            return sticky ? .skipAll : .skip
        case .alertThirdButtonReturn:
            return sticky ? .keepBothAll : .keepBoth
        default:
            return .cancel
        }
    }
}

/// Rust 回调事件。
enum OperationEvent: Sendable {
    case started(String, UInt64)
    case progress(FfiOpProgress)
    case conflict(source: String, destination: String, reply: @Sendable (FfiConflictChoice) -> Void)
    case finished(FfiOpOutcome)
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

    func onStarted(title: String, totalBytes: UInt64) {
        current?(.started(title, totalBytes))
    }

    func onProgress(progress: FfiOpProgress) {
        current?(.progress(progress))
    }

    /// 冲突询问必须同步返回，所以这里用信号量等主线程弹完对话框。
    func onConflict(source: String, destination: String) -> FfiConflictChoice {
        guard let handler = current else { return .skip }
        let semaphore = DispatchSemaphore(value: 0)
        let box = ChoiceBox()
        handler(.conflict(source: source, destination: destination) { choice in
            box.set(choice)
            semaphore.signal()
        })
        // 给用户 5 分钟处理冲突，超时按跳过处理，避免永久卡住队列。
        if semaphore.wait(timeout: .now() + 300) == .timedOut {
            return .skip
        }
        return box.get()
    }

    func onFinished(outcome: FfiOpOutcome) {
        current?(.finished(outcome))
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
