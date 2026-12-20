import AppKit

// xcrun swiftc -swift-version 5 app/Ferry/Services/Clipboard.swift app/Ferry/Operations/TrashUndo.swift app/Tests/main.swift -o /tmp/ferry-tests
@MainActor
func checkClipboard() {
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    let clipboard = Clipboard(pasteboard: board)
    let first = "/tmp/Ferry-A.txt"
    let second = "/tmp/Ferry-B.txt"
    var failures: [String] = []
    func check(_ condition: Bool, _ scenario: String) {
        if !condition { failures.append(scenario) }
    }

    clipboard.set([first], cut: true)
    check(clipboard.pasteboardPaths() == [first] && clipboard.isCut, "剪切未变化时仍应移动")
    board.clearContents()
    board.writeObjects([NSURL(fileURLWithPath: second, isDirectory: false)])
    check(clipboard.pasteboardPaths() == [second], "应读取外部复制的 B")
    check(!clipboard.isCut && clipboard.cutPaths.isEmpty, "新文件不应沿用 A 的剪切状态")

    clipboard.set([first], cut: true)
    board.clearContents()
    board.setString("外部文本", forType: .string)
    clipboard.clear()
    check(board.string(forType: .string) == "外部文本", "移动完成应保留新文本")
    check(clipboard.paths.isEmpty && !clipboard.isCut, "旧剪切应取消")

    clipboard.set([first], cut: true)
    board.clearContents()
    board.setString("不应当作文件", forType: .string)
    clipboard.discardIfChanged()
    check(clipboard.cutPaths.isEmpty && clipboard.pasteboardPaths().isEmpty, "返回 Ferry 时应恢复被剪切行")
    clipboard.clear()
    check(board.string(forType: .string) == "不应当作文件", "无所有权时不应清空系统剪贴板")

    clipboard.set([first], cut: true)
    clipboard.clear()
    check(clipboard.pasteboardPaths().isEmpty, "移动完成应清除原文件 URL")
    if !failures.isEmpty {
        print(failures.joined(separator: "\n"))
        exit(1)
    }
}

@MainActor
func checkTrashAlert() {
    let failures = (1...7).map { TrashFailure(path: "/tmp/file-\($0).txt", reason: "reason-\($0)") }
    let alert = TrashFailure.alert(for: failures)
    precondition(alert.buttons.map(\.title) == ["保留", "永久删除"])
    precondition(alert.buttons[0].keyEquivalent == "\r" && !alert.buttons[0].hasDestructiveAction)
    precondition(alert.buttons[1].hasDestructiveAction && alert.buttons[1].keyEquivalent != "\r")
    for index in 1...5 {
        precondition(alert.informativeText.contains("file-\(index).txt"))
        precondition(alert.informativeText.contains("reason-\(index)"))
    }
    precondition(!alert.informativeText.contains("file-6.txt") && alert.informativeText.contains("等 7 个"))
    precondition(!TrashFailure.alert(for: Array(failures.prefix(5))).informativeText.contains("等 5 个"))
}

MainActor.assumeIsolated {
    _ = NSApplication.shared
    checkClipboard()
    checkTrashAlert()
}
