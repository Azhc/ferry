import AppKit
import SwiftUI

/// 地址栏：平时是面包屑，点空白或按 ⌘L 变成可输入路径的文本框。
struct AddressBarView: View {
    @ObservedObject var browser: BrowserState
    @Binding var isEditing: Bool

    @State private var inputText: String = ""
    @State private var errorText: String?
    @State private var completions: [String] = []
    @State private var completionIndex: Int = -1
    @FocusState private var focused: Bool

    private var components: [(name: String, path: String)] {
        Self.breadcrumbs(for: browser.currentPath)
    }

    var body: some View {
        Group {
            if isEditing {
                editingField
            } else {
                breadcrumbs
            }
        }
        .frame(height: 26)
        .onChange(of: isEditing) { _, editing in
            if editing {
                inputText = browser.currentPath
                completions = []
                completionIndex = -1
                errorText = nil
                focused = true
                // ⌘L 之后整段路径应该被选中（跟 Finder 一样），
                // 否则粘贴会把新路径接在旧路径后面。
                // SwiftUI 的 TextField 没有选择范围 API，只能给第一响应者发 selectAll:。
                DispatchQueue.main.async {
                    if let window = NSApp.keyWindow {
                        window.makeFirstResponder(window.firstResponder)
                        NSApp.sendAction(#selector(NSText.selectAll(_:)), to: nil, from: nil)
                    }
                }
            } else {
                focused = false
                errorText = nil
            }
        }
        .onChange(of: browser.currentPath) { _, _ in
            if isEditing { isEditing = false }
        }
    }

    // MARK: - 面包屑

    private var breadcrumbs: some View {
        HStack(spacing: 2) {
            ForEach(Array(components.enumerated()), id: \.offset) { index, item in
                if index > 0 {
                    Image(systemName: "chevron.compact.right")
                        .font(.system(size: 9))
                        .foregroundStyle(.tertiary)
                }
                Button {
                    NSLog("Ferry crumb tap: %@", item.path)
                    browser.go(to: item.path)
                } label: {
                    Text(item.name)
                        .font(.system(size: 12, weight: index == components.count - 1 ? .medium : .regular))
                        .lineLimit(1)
                        .padding(.vertical, 4)
                        .padding(.horizontal, 3)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(item.path)
            }
            // 只有面包屑右侧的空白区域响应「点一下进入编辑」，
            // 这样点某一级面包屑不会被误判成点空白。
            Color.clear
                .frame(maxWidth: .infinity, minHeight: 18)
                .contentShape(Rectangle())
                .onTapGesture { isEditing = true }
        }
        .padding(.horizontal, 6)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: 5)
                .fill(Color(nsColor: .controlBackgroundColor))
        )
    }

    // MARK: - 输入框

    private var editingField: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 4) {
                Image(systemName: "folder")
                    .foregroundStyle(.secondary)
                    .font(.system(size: 11))
                TextField("输入路径，Tab 补全", text: $inputText)
                    .textFieldStyle(.plain)
                    .font(.system(size: 12, design: .monospaced))
                    .focused($focused)
                    .onSubmit { commit() }
                    .onExitCommand { cancel() }
                    .onKeyPress(.tab) {
                        cycleCompletion()
                        return .handled
                    }
                    .onKeyPress(.return) {
                        commit()
                        return .handled
                    }
                    .onKeyPress(.escape) {
                        cancel()
                        return .handled
                    }
            }
            .padding(.horizontal, 6)
            .frame(height: 26)
            .background(
                RoundedRectangle(cornerRadius: 5)
                    .fill(Color(nsColor: .controlBackgroundColor))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 5)
                    .stroke(errorText == nil ? Color.accentColor : Color.red, lineWidth: 1)
            )

            if let errorText {
                Text(errorText)
                    .font(.system(size: 10))
                    .foregroundStyle(.red)
                    .padding(.leading, 6)
            }
        }
    }

    private func commit() {
        let raw = inputText.trimmingCharacters(in: .whitespaces)
        // SwiftUI 的 TextField 在 macOS 上可能把 "~" 自动补成 "～"（全角波浪号），
        // 两种都按 `~` 处理。
        let normalized = raw.replacingOccurrences(of: "～", with: "~")
        inputText = normalized
        let target = expandPath(normalized)
        NSLog("Ferry 地址栏提交: raw=%@ target=%@", raw, target)
        guard FileManager.default.fileExists(atPath: target) else {
            errorText = "路径不存在"
            return
        }
        var isDir: ObjCBool = false
        FileManager.default.fileExists(atPath: target, isDirectory: &isDir)
        guard isDir.boolValue else {
            errorText = "不是文件夹"
            return
        }
        errorText = nil
        isEditing = false
        browser.go(to: target)
    }

    private func cancel() {
        errorText = nil
        isEditing = false
    }

    /// Tab：取下一个补全候选填进输入框。
    private func cycleCompletion() {
        if completions.isEmpty {
            // 第一次按 Tab 才向 Rust 要候选（避免每次按键都读盘）。
            // 读目录是磁盘访问，放到后台队列，回来后再填。
            let input = inputText
            let cwd = browser.currentPath
            DispatchQueue.global(qos: .userInitiated).async {
                let paths = completePath(input: input, cwd: cwd, limit: 50)
                DispatchQueue.main.async {
                    completions = paths
                    completionIndex = -1
                    advanceCompletion()
                }
            }
            return
        }
        advanceCompletion()
    }

    /// 在候选里前进一格并填进输入框。
    private func advanceCompletion() {
        guard !completions.isEmpty else { return }
        completionIndex = (completionIndex + 1) % completions.count
        inputText = completions[completionIndex]
        errorText = nil
    }

    // MARK: - 工具

    /// `~` 展开成主目录。
    private func expandPath(_ input: String) -> String {
        let trimmed = input.trimmingCharacters(in: .whitespaces)
        let expanded: String
        if trimmed == "~" {
            expanded = FileManager.default.homeDirectoryForCurrentUser.path
        } else if trimmed.hasPrefix("~/") {
            expanded = FileManager.default.homeDirectoryForCurrentUser.path
                + String(trimmed.dropFirst(1))
        } else if trimmed.hasPrefix("/") {
            expanded = trimmed
        } else {
            expanded = browser.currentPath + "/" + trimmed
        }
        return (expanded as NSString).standardizingPath
    }

    /// 启动磁盘的显示名（Finder 面包屑第一级）。
    private static let cachedVolumeName: String = {
        let volumes = FileManager.default.mountedVolumeURLs(
            includingResourceValuesForKeys: [.volumeNameKey],
            options: []
        ) ?? []
        for url in volumes where url.path == "/" {
            if let name = try? url.resourceValues(forKeys: [.volumeNameKey]).volumeName,
               !name.isEmpty {
                return name
            }
        }
        let display = FileManager.default.displayName(atPath: "/")
        return display.isEmpty ? "/" : display
    }()

    private static func startupVolumeName() -> String {
        cachedVolumeName
    }

    /// 把路径拆成逐级面包屑。第一级是启动磁盘名（Finder 的做法）。
    static func breadcrumbs(for path: String) -> [(name: String, path: String)] {
        let standardized = (path as NSString).standardizingPath
        let volumeName = Self.startupVolumeName()
        var parts: [(String, String)] = [(volumeName, "/")]
        var accumulated = ""
        for component in standardized.split(separator: "/", omittingEmptySubsequences: true) {
            accumulated += "/" + component
            parts.append((String(component), accumulated))
        }
        return parts
    }
}
