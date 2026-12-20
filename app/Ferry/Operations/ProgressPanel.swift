import SwiftUI

/// 窗口底部的操作进度条。点「详情」展开所有任务。
struct ProgressPanel: View {
    @ObservedObject var center: OperationCenter
    @State private var expanded = false

    private var active: [OperationItem] { center.items.filter { !$0.isFinished } }
    private var current: OperationItem? { active.first }

    var body: some View {
        if center.items.isEmpty {
            EmptyView()
        } else {
            VStack(spacing: 0) {
                Divider()
                if expanded {
                    expandedList
                } else {
                    compactBar
                }
            }
        }
    }

    private var compactBar: some View {
        HStack(spacing: 8) {
            if let current {
                ProgressView(value: current.fraction)
                    .progressViewStyle(.linear)
                    .frame(width: 160)
                Text(current.title)
                    .font(.system(size: 11))
                    .lineLimit(1)
                Text(current.conflictSummary ?? speedText(current))
                    .font(.system(size: 10))
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
            } else if let last = center.items.last {
                Image(systemName: lastIcon(last))
                    .foregroundStyle(lastIconColor(last))
                Text(lastSummary(last))
                    .font(.system(size: 11))
                    .lineLimit(1)
            }

            Spacer(minLength: 0)

            if current != nil {
                Button {
                    center.pauseCurrent()
                } label: {
                    Image(systemName: "pause.fill")
                }
                .buttonStyle(.borderless)
                .help("暂停")
                .accessibilityLabel("暂停")
                Button {
                    center.cancelCurrent()
                } label: {
                    Image(systemName: "xmark")
                }
                .buttonStyle(.borderless)
                .help("取消")
                .accessibilityLabel("取消")
            }

            Button(expanded ? "收起" : "详情") {
                expanded.toggle()
            }
            .buttonStyle(.borderless)
            .font(.system(size: 11))

            if center.items.allSatisfy({ $0.isFinished }) {
                Button("清除") { center.clearFinished() }
                    .buttonStyle(.borderless)
                    .font(.system(size: 11))
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
    }

    private var expandedList: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(center.items) { item in
                        HStack(spacing: 8) {
                            Image(systemName: lastIcon(item))
                                .foregroundStyle(lastIconColor(item))
                            VStack(alignment: .leading, spacing: 1) {
                                Text(item.title)
                                    .font(.system(size: 11))
                                if !item.current.isEmpty, !item.isFinished {
                                    Text((item.current as NSString).lastPathComponent)
                                        .font(.system(size: 10))
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                }
                            }
                            Spacer(minLength: 0)
                            if !item.isFinished {
                                ProgressView(value: item.fraction)
                                    .frame(width: 100)
                                Text(item.conflictSummary ?? item.note ?? speedText(item))
                                    .font(.system(size: 10))
                                    .foregroundStyle(.secondary)
                                    .monospacedDigit()
                            } else {
                                Text(lastSummary(item))
                                    .font(.system(size: 10))
                                    .foregroundStyle(.secondary)
                            }
                        }
                        .padding(.vertical, 2)
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
            }
            .frame(maxHeight: 140)

            HStack {
                Button("收起") { expanded = false }
                    .buttonStyle(.borderless)
                    .font(.system(size: 11))
                Spacer()
                Button("清除已完成") { center.clearFinished() }
                    .buttonStyle(.borderless)
                    .font(.system(size: 11))
            }
            .padding(.horizontal, 12)
            .padding(.bottom, 6)
        }
    }

    // MARK: - 文本

    private func speedText(_ item: OperationItem) -> String {
        guard item.bytesPerSecond > 0 else { return "" }
        let speed = ByteCountFormatter.string(
            fromByteCount: Int64(item.bytesPerSecond), countStyle: .file
        )
        var text = "\(speed)/s"
        // 剩余时间按当前速度估算，超过 1 小时就只说「约 N 小时」。
        if let remaining = item.estimatedSecondsRemaining {
            text += " · 剩余 " + Self.remainingText(remaining)
        }
        return text
    }

    private static func remainingText(_ seconds: Double) -> String {
        if seconds < 60 {
            return "\(Int(seconds.rounded(.up))) 秒"
        }
        if seconds < 3600 {
            return "\(Int((seconds / 60).rounded(.up))) 分钟"
        }
        return "\(Int((seconds / 3600).rounded(.up))) 小时"
    }

    private func lastSummary(_ item: OperationItem) -> String {
        switch item.state {
        case .running, .paused:
            return item.title
        case .done(let copied, let skipped):
            let summary = [item.note, item.conflictSummary].compactMap({ $0 }).joined(separator: " · ")
            if !summary.isEmpty { return summary }
            if skipped > 0 {
                return "完成（\(copied) 项，跳过 \(skipped) 项）"
            }
            return "完成（\(copied) 项）"
        case .cancelled:
            return "已取消"
        case .failed(let message):
            return "失败：\(message)"
        }
    }

    private func lastIcon(_ item: OperationItem) -> String {
        switch item.state {
        case .running: return "arrow.triangle.2.circlepath"
        case .paused: return "pause.circle"
        case .done: return "checkmark.circle"
        case .cancelled: return "xmark.circle"
        case .failed: return "exclamationmark.triangle"
        }
    }

    private func lastIconColor(_ item: OperationItem) -> Color {
        switch item.state {
        case .running, .paused: return .accentColor
        case .done: return .green
        case .cancelled: return .secondary
        case .failed: return .red
        }
    }
}
