import SwiftUI

/// 完全磁盘访问权限提示条。
///
/// 只在没有权限、且用户还没选「稍后」时出现；权限拿全了会自动消失。
struct FullDiskAccessBanner: View {
    @ObservedObject private var access = FullDiskAccess.shared

    var body: some View {
        if access.needsPrompt {
            HStack(spacing: 10) {
                Image(systemName: "lock.shield").foregroundStyle(.secondary)
                Text("Ferry 需要「完全磁盘访问权限」才能浏览所有文件夹。").font(.callout)
                Spacer(minLength: 8)
                Button("打开系统设置") { access.openSettings() }
                    .accessibilityLabel("打开完全磁盘访问设置")
                Button("以后再说") { access.dismiss() }.buttonStyle(.borderless)
                    .foregroundStyle(.secondary).accessibilityLabel("以后再说")
            }
            .padding(.horizontal, 12).padding(.vertical, 8)
            .background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
            .padding(.horizontal, 10).padding(.top, 8)
        }
    }
}
