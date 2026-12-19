import SwiftUI

/// 全局搜索面板：⌘F 打开，输入文件名搜个人目录，双击跳到所在文件夹。
struct SearchSheet: View {
    /// 选中一条结果后跳到它所在的文件夹并选中它。
    let onReveal: (String) -> Void

    @ObservedObject private var store = SearchStore.shared
    @Environment(\.dismiss) private var dismiss
    @State private var text: String = ""
    @FocusState private var focused: Bool

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            resultList
            Divider()
            footer
        }
        .frame(minWidth: 620, idealWidth: 720, minHeight: 380, idealHeight: 480)
        .onAppear {
            store.prepare()
            focused = true
        }
        .onChange(of: text) { _, newValue in
            store.updateQuery(newValue)
        }
    }

    private var header: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass")
                .foregroundStyle(.secondary)
            TextField("搜索个人目录里的文件名", text: $text)
                .textFieldStyle(.plain)
                .font(.system(size: 15))
                .focused($focused)
                .onSubmit { revealFirst() }
            if !text.isEmpty {
                Button {
                    text = ""
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.borderless)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    @ViewBuilder
    private var resultList: some View {
        if store.isBuilding {
            VStack(spacing: 10) {
                ProgressView()
                Text("正在建立文件名索引…已收录 \(store.entryCount) 项")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                Text("第一次搜索需要遍历个人目录（跳过隐藏目录与 Library），之后会直接用缓存。")
                    .font(.caption)
                    .foregroundStyle(.tertiary)
                Button("取消建立索引") { store.cancelBuild() }
                    .controlSize(.small)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if store.results.isEmpty {
            Text(text.isEmpty ? "输入关键字开始搜索" : "没有找到匹配的文件名")
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            List(store.results, id: \.path) { hit in
                resultRow(hit)
            }
            .listStyle(.inset)
        }
    }

    private func resultRow(_ hit: FfiSearchHit) -> some View {
        HStack(spacing: 8) {
            Image(systemName: hit.isDir ? "folder" : "doc")
                .foregroundStyle(hit.isDir ? Color.accentColor : Color.secondary)
            VStack(alignment: .leading, spacing: 1) {
                Text(hit.name)
                Text(shortPath(hit.path))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Spacer(minLength: 0)
        }
        .contentShape(Rectangle())
        .onTapGesture(count: 2) {
            reveal(hit)
        }
    }

    private var footer: some View {
        HStack(spacing: 8) {
            Text("已收录 \(store.entryCount) 项")
                .font(.caption)
                .foregroundStyle(.secondary)
            Spacer()
            Button("重建索引") { store.build() }
                .controlSize(.small)
                .disabled(store.isBuilding)
            Button("关闭") { dismiss() }
                .controlSize(.small)
                .keyboardShortcut(.escape, modifiers: [])
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
    }

    /// 把家目录替换成 `~`，结果里更好读。
    private func shortPath(_ path: String) -> String {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        if path == home { return "~" }
        if path.hasPrefix(home + "/") {
            return "~" + path.dropFirst(home.count)
        }
        return path
    }

    private func reveal(_ hit: FfiSearchHit) {
        onReveal(hit.path)
        dismiss()
    }

    private func revealFirst() {
        guard let first = store.results.first else { return }
        reveal(first)
    }
}
