import SwiftUI

/// 批量重命名面板：左边设规则，下面实时预览，有冲突就不让执行。
struct BatchRenameSheet: View {
    /// 要重命名的文件名（不含路径）。
    let names: [String]
    /// 它们所在的目录。
    let directory: String
    /// 执行：把「旧名 → 新名」交给操作队列。
    let onApply: ([(String, String)]) -> Void

    @Environment(\.dismiss) private var dismiss

    private enum Mode: String, CaseIterable, Identifiable {
        case replace = "查找替换"
        case sequence = "加序号"
        case letterCase = "改大小写"
        var id: String { rawValue }
    }

    @State private var mode: Mode = .replace
    @State private var find = ""
    @State private var replacement = ""
    @State private var useRegex = false
    @State private var caseSensitive = false
    @State private var start = 1
    @State private var step = 1
    @State private var padding = 3
    @State private var separator = "_"
    @State private var beforeName = false
    @State private var upper = true

    @State private var preview: [FfiRenamePreview] = []
    @State private var scanner: BatchRename?

    private var hasProblem: Bool { preview.contains { $0.problem != nil } }
    private var changedCount: Int { preview.filter { $0.oldName != $0.newName }.count }

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            ruleForm
            Divider()
            previewTable
            Divider()
            footer
        }
        .frame(minWidth: 720, idealWidth: 820, minHeight: 460, idealHeight: 540)
        .onAppear {
            scanner = BatchRename(dir: directory)
            refresh()
        }
        .onChange(of: mode) { _, _ in refresh() }
        .onChange(of: find) { _, _ in refresh() }
        .onChange(of: replacement) { _, _ in refresh() }
        .onChange(of: useRegex) { _, _ in refresh() }
        .onChange(of: caseSensitive) { _, _ in refresh() }
        .onChange(of: start) { _, _ in refresh() }
        .onChange(of: step) { _, _ in refresh() }
        .onChange(of: padding) { _, _ in refresh() }
        .onChange(of: separator) { _, _ in refresh() }
        .onChange(of: beforeName) { _, _ in refresh() }
        .onChange(of: upper) { _, _ in refresh() }
    }

    private var header: some View {
        HStack {
            Text("批量重命名")
                .font(.headline)
            Text("\(names.count) 项")
                .foregroundStyle(.secondary)
            Spacer()
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    @ViewBuilder
    private var ruleForm: some View {
        VStack(alignment: .leading, spacing: 10) {
            Picker("规则", selection: $mode) {
                ForEach(Mode.allCases) { item in
                    Text(item.rawValue).tag(item)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()

            switch mode {
            case .replace:
                HStack(spacing: 8) {
                    TextField("查找", text: $find)
                    TextField("替换为", text: $replacement)
                }
                HStack(spacing: 14) {
                    Toggle("正则表达式", isOn: $useRegex)
                    Toggle("区分大小写", isOn: $caseSensitive)
                    Spacer()
                }
                .toggleStyle(.checkbox)
            case .sequence:
                HStack(spacing: 10) {
                    Stepper("起始 \(start)", value: $start, in: 0...999_999)
                    Stepper("步长 \(step)", value: $step, in: 1...999)
                    Stepper("补零 \(padding) 位", value: $padding, in: 0...8)
                    TextField("分隔符", text: $separator)
                        .frame(width: 70)
                    Toggle("序号在前", isOn: $beforeName)
                        .toggleStyle(.checkbox)
                    Spacer()
                }
            case .letterCase:
                Picker("", selection: $upper) {
                    Text("全大写").tag(true)
                    Text("全小写").tag(false)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(width: 220)
            }
        }
        .textFieldStyle(.roundedBorder)
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
    }

    private var previewTable: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(Array(preview.enumerated()), id: \.offset) { _, row in
                    HStack(spacing: 10) {
                        Text(row.oldName)
                            .frame(width: 240, alignment: .leading)
                            .foregroundStyle(.secondary)
                        Image(systemName: "arrow.right")
                            .font(.system(size: 9))
                            .foregroundStyle(.tertiary)
                        Text(row.newName)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .foregroundStyle(row.problem == nil ? .primary : Color.red)
                        if let problem = row.problem {
                            Text(problem)
                                .font(.caption)
                                .foregroundStyle(.red)
                        }
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 4)
                    .background(row.problem == nil ? Color.clear : Color.red.opacity(0.08))
                    Divider()
                }
            }
        }
        .frame(maxHeight: .infinity)
    }

    private var footer: some View {
        HStack(spacing: 8) {
            if hasProblem {
                Image(systemName: "exclamationmark.triangle.fill")
                    .foregroundStyle(.orange)
                Text("有冲突，先改规则再执行")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                Text("将重命名 \(changedCount) 项")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            Button("取消") { dismiss() }
                .keyboardShortcut(.escape, modifiers: [])
            Button("执行") {
                let pairs = preview
                    .filter { $0.problem == nil && $0.oldName != $0.newName }
                    .map { ($0.oldName, $0.newName) }
                onApply(pairs)
                dismiss()
            }
            .keyboardShortcut(.defaultAction)
            .disabled(hasProblem || changedCount == 0)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private func refresh() {
        guard let scanner else { return }
        var rule: FfiRenameRule
        switch mode {
        case .replace:
            rule = .replace(
                find: find,
                replacement: replacement,
                useRegex: useRegex,
                caseSensitive: caseSensitive
            )
        case .sequence:
            rule = .sequence(
                start: UInt64(start),
                step: UInt64(step),
                padding: UInt32(padding),
                separator: separator,
                beforeName: beforeName
            )
        case .letterCase:
            // `case` 是 Swift 关键字，生成的枚举成员带反引号。
            rule = .`case`(upper: upper)
        }
        preview = scanner.preview(names: names, rule: rule)
    }
}
