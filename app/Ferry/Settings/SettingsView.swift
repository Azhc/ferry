import SwiftUI

struct SettingsView: View {
    @ObservedObject private var settings = AppSettings.shared
    @State private var page = 0
    @State private var confirmReset = false
    @ObservedObject private var access = FullDiskAccess.shared
    @ObservedObject private var search = SearchStore.shared
    @ObservedObject private var sizes = FolderSizeStore.shared

    var body: some View {
        TabView(selection: $page) {
            general.tabItem { Label("通用", systemImage: "gearshape") }.tag(0)
            display.tabItem { Label("显示", systemImage: "eye") }.tag(1)
            sidebar.tabItem { Label("边栏", systemImage: "sidebar.left") }.tag(2)
            operations.tabItem { Label("文件操作", systemImage: "doc.on.doc") }.tag(3)
            advanced.tabItem { Label("高级", systemImage: "gearshape.2") }.tag(4)
        }
        .formStyle(.grouped)
        .frame(width: 540, height: [settings.startupMode == .custom ? 335 : 290, 610, 490, 220, 415][page])
    }

    private var general: some View {
        Form {
            Section {
                Picker("启动时打开", selection: $settings.startupMode) {
                    Text("上次的标签").tag(AppSettings.Startup.restore)
                    Text("个人目录").tag(AppSettings.Startup.home)
                    Text("指定文件夹").tag(AppSettings.Startup.custom)
                }
                if settings.startupMode == .custom {
                    LabeledContent("启动文件夹") {
                        Text(settings.startupPath.isEmpty ? "尚未选取" : settings.startupPath)
                            .lineLimit(1).truncationMode(.middle).foregroundStyle(.secondary)
                        Button("选取…") { chooseFolder() }
                    }
                }
                Picker("新标签打开", selection: $settings.newTabTarget) {
                    Text("当前文件夹").tag(AppSettings.NewTab.current)
                    Text("个人目录").tag(AppSettings.NewTab.home)
                    Text("启动文件夹").tag(AppSettings.NewTab.startup)
                }
                Toggle("只有一个标签时也显示标签栏", isOn: $settings.alwaysShowTabBar)
            }
            Section {
                Picker("回车键", selection: $settings.returnKeyAction) {
                    Text("打开").tag(AppSettings.ReturnKey.open)
                    Text("重命名").tag(AppSettings.ReturnKey.rename)
                }
                Toggle("单按 Delete 键移到废纸篓", isOn: $settings.bareDeleteTrashes)
            } footer: {
                Text("始终可以用 F2 重命名、⌘↓ 打开、⌘⌫ 移到废纸篓。")
                    .font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    private func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = "选取"
        panel.begin { result in
            if result == .OK, let url = panel.url { settings.startupPath = url.path }
        }
    }

    private var display: some View {
        Form {
            Section {
                Picker("外观", selection: $settings.appearance) {
                    Text("跟随系统").tag(AppSettings.Appearance.system)
                    Text("浅色").tag(AppSettings.Appearance.light)
                    Text("深色").tag(AppSettings.Appearance.dark)
                }
                Picker("默认视图", selection: $settings.iconView) {
                    Text("列表").tag(false)
                    Text("图标").tag(true)
                }
                Toggle("显示隐藏文件", isOn: $settings.showHidden)
                Toggle("显示文件扩展名", isOn: $settings.showExtensions)
                Toggle("文件夹排在前面", isOn: $settings.foldersFirst)
            }
            Section {
                Picker("列表行高", selection: $settings.rowDensity) {
                    Text("紧凑").tag(AppSettings.Density.compact)
                    Text("标准").tag(AppSettings.Density.standard)
                    Text("宽松").tag(AppSettings.Density.spacious)
                }
                Picker("日期格式", selection: $settings.dateStyle) {
                    Text("相对").tag(AppSettings.DateStyle.relative)
                    Text("完整").tag(AppSettings.DateStyle.full)
                    Text("数字").tag(AppSettings.DateStyle.numeric)
                }
                Picker("文件大小单位", selection: $settings.sizeUnit) {
                    Text("1000 进制（Mac）").tag(AppSettings.SizeUnit.decimal)
                    Text("1024 进制（Windows）").tag(AppSettings.SizeUnit.binary)
                }
                Picker("文件夹大小", selection: $settings.folderSizeMode) {
                    Text("自动计算").tag(AppSettings.FolderSizes.automatic)
                    Text("只算选中的文件夹").tag(AppSettings.FolderSizes.selected)
                    Text("不显示").tag(AppSettings.FolderSizes.hidden)
                }
                LabeledContent("图标大小") {
                    Slider(value: Binding(get: { Double(settings.iconSize) }, set: { settings.iconSize = Int($0) }),
                           in: 48...160, step: 16).frame(width: 185).accessibilityLabel("图标大小")
                    Text("\(settings.iconSize) 点").monospacedDigit().frame(width: 54, alignment: .trailing)
                }
            }
            Section {
                Toggle("显示状态栏", isOn: $settings.showStatusBar)
                Toggle("显示预览窗格", isOn: $settings.showPreview)
                Toggle("预览窗格显示文件信息", isOn: $settings.previewShowInfo)
                Picker("自动预览文件大小上限", selection: $settings.previewMaxMB) {
                    Text("不限").tag(0)
                    Text("100 MB").tag(100)
                    Text("500 MB").tag(500)
                    Text("2 GB").tag(2000)
                }
            }
        }
    }

    private var sidebar: some View {
        Form {
            Section("个人收藏") {
                ForEach(SidebarItem.defaults()) { item in
                    Toggle(isOn: Binding(get: { settings.sidebarFavorites.contains(item.id) }, set: { show in
                        if show { settings.sidebarFavorites.append(item.id) }
                        else { settings.sidebarFavorites.removeAll { $0 == item.id } }
                    })) { Label(item.title, systemImage: item.systemImage) }
                }
            }
            Section {
                Toggle("显示外接磁盘和网络卷", isOn: $settings.sidebarShowVolumes)
                Toggle("显示文件夹树", isOn: $settings.sidebarShowTree)
                Toggle("文件夹树跟随当前位置展开", isOn: $settings.treeAutoReveal)
                    .disabled(!settings.sidebarShowTree)
            }
        }
    }

    private var operations: some View {
        Form {
            Section {
                Toggle("移到废纸篓前询问", isOn: $settings.confirmTrash)
            } footer: {
                Text("永久删除无法撤销，所以总是会先询问。").font(.caption).foregroundStyle(.secondary)
            }
            Section {
                Picker("遇到同名项目时", selection: $settings.conflictDefault) {
                    Text("每次询问").tag(AppSettings.Conflict.ask)
                    Text("保留两者").tag(AppSettings.Conflict.keepBoth)
                    Text("跳过").tag(AppSettings.Conflict.skip)
                }
            } footer: {
                Text("保留两者会给新副本添加序号。跳过会保留原有项目。").font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    private var advanced: some View {
        Form {
            Section {
                LabeledContent {
                    Button("重新检测") { access.refresh() }
                    Button("打开系统设置") { access.openSettings() }
                } label: {
                    HStack {
                        Circle().fill(access.granted == true ? Color.green : Color.secondary).frame(width: 8, height: 8)
                        Text(access.granted.map { $0 ? "已开启" : "未开启" } ?? "检测中…")
                    }
                }
                if access.dismissed { Button("重新显示提示") { access.showAgain() } }
            } header: { Text("完全磁盘访问") } footer: {
                Text("根据受保护文件夹的可读性判断。授权后可能需要重新启动应用。")
                    .font(.caption).foregroundStyle(.secondary)
            }
            Section("搜索索引") {
                LabeledContent {
                    Button("重建索引") { search.build() }.disabled(search.isBuilding || search.isLoading)
                } label: {
                    Text("个人目录")
                    Text(search.isLoading ? "正在读取…" : (search.isBuilding ? "正在建立 · " : "已收录 ") + "\(search.entryCount) 项")
                        .font(.caption).foregroundStyle(.secondary)
                }
                if let date = search.lastBuilt {
                    LabeledContent("上次建立", value: date.formatted(date: .abbreviated, time: .shortened))
                }
            }
            Section {
                LabeledContent("文件夹大小缓存（\(sizes.sizes.count) 项）") {
                    Button("清除缓存") { sizes.clear() }.disabled(sizes.sizes.isEmpty && sizes.computing.isEmpty)
                }
                Button("恢复默认设置…") { confirmReset = true }
            }
        }
        .onAppear {
            access.refresh()
            search.prepare(buildIfMissing: false)
        }
        .alert("恢复默认设置？", isPresented: $confirmReset) {
            Button("取消", role: .cancel) {}
            Button("恢复默认设置", role: .destructive) { settings.resetAll() }
        } message: { Text("已保存的标签页、列宽和文件不会改变。") }
    }
}
