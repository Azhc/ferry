import SwiftUI

/// 完全磁盘访问权限提示条。
///
/// 只在没有权限、且用户还没选「稍后」时出现；权限拿全了会自动消失。
struct FullDiskAccessBanner: View {
    @ObservedObject private var access = FullDiskAccess.shared

    var body: some View {
        if access.needsPrompt {
            HStack(spacing: 10) {
                Image(systemName: "lock.shield")
                    .foregroundStyle(.orange)
                Text("Ferry 需要「完全磁盘访问权限」才能浏览所有文件夹。")
                    .font(.callout)
                Spacer()
                Button("打开系统设置") { access.openSettings() }
                Button("稍后") { access.dismiss() }
                    .buttonStyle(.borderless)
                    .foregroundStyle(.secondary)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(Color(nsColor: .windowBackgroundColor))
            Divider()
        }
    }
}
