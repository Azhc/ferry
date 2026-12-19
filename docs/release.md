# 发布（不签名版）

Ferry 目前不签名、不上架 App Store，用 **临时签名（ad-hoc）+ DMG** 分发。
以后拿到 Developer ID 证书，脚本里已经留好位置，设两个环境变量就能切过去，不用改代码。

## 一条命令出 DMG

```bash
./scripts/release.sh
```

脚本做的事：

1. `xcodebuild -configuration Release` 构建（Run Script 阶段会自动编 Rust 静态库并生成 UniFFI 绑定）。
2. 把 `Ferry.app` 拷到 `build/release/`。
3. `codesign --force --deep --options runtime -s -` 做 ad-hoc 签名（带 Hardened Runtime）。
4. `hdiutil create` 打包成 `build/Ferry.dmg`（内含 `Applications` 快捷方式）。

产物：`build/Ferry.dmg`（约 12 MB）。

## 首次打开的两种办法

DMG 拷到另一台 Mac、把 `Ferry.app` 拖进「应用程序」后，第一次双击会被 Gatekeeper 拦住（未签名）。

**办法一（推荐给普通用户）**

1. 双击 `Ferry.app`，弹窗说「无法打开」。
2. 打开 **系统设置 → 隐私与安全性**，滚到底部，点 **仍要打开**。
3. 再双击一次，输入管理员密码即可。

**办法二（命令行）**

```bash
xattr -dr com.apple.quarantine /Applications/Ferry.app
open /Applications/Ferry.app
```

## 完全磁盘访问权限

macOS 把 `~/Library/Safari`、`~/Library/Mail`、`~/Library/Messages`、`~/Library/Cookies` 这些目录
保护起来，任何 App（包括 Ferry）默认都读不了。要浏览这些位置需要用户手动授权：

1. 首次启动时 Ferry 顶部会出现提示条，点「打开系统设置」。
2. 系统设置 → 隐私与安全性 → **完全磁盘访问权限** → 点 `+`，选中 `Ferry.app`，打开开关。
3. 回到 Ferry，提示条会自动消失（下次启动也会保持）。

检测实现见 `core/fm-core/src/permission.rs`：逐个试读上面四个目录，任一能列出即认为已授权。
macOS 没有公开的查询 API，这是业界通行做法。

## 换成正式签名 + 公证（以后）

买好开发者账号后，不用改脚本，只设环境变量：

```bash
# 1. 一次性：把公证凭据存进钥匙串
xcrun notarytool store-credentials "ferry-notary" \
    --apple-id "you@example.com" \
    --team-id "TEAMID1234" \
    --password "app-specific-password"

# 2. 每次发布
DEVELOPER_ID="Developer ID Application: Your Name (TEAMID1234)" \
NOTARY_PROFILE="ferry-notary" \
./scripts/release.sh
```

设了 `DEVELOPER_ID` 后脚本改走 `codesign --options runtime --timestamp --sign "$DEVELOPER_ID"`；
同时设了 `NOTARY_PROFILE` 会再跑 `xcrun notarytool submit --wait` + `xcrun stapler staple`，
签完的 App 用户双击就能开，不用任何手动放行。

证书名与 Apple ID 一律从环境变量读，**不写进仓库**。

## 工程里的发布相关设置

| 设置 | 值 | 位置 |
| --- | --- | --- |
| `ENABLE_HARDENED_RUNTIME` | `YES` | `app/Ferry.xcodeproj/project.pbxproj`（Debug/Release 各一处） |
| `ENABLE_APP_SANDBOX` | `NO` | 同上（文件管理器要访问任意目录，不能开沙盒） |
| `INFOPLIST_KEY_NSDesktopFolderUsageDescription` 等 5 条 | 中文说明 | 同上（桌面、文稿、下载、可移除卷、网络卷） |
| `CODE_SIGN_IDENTITY` | `-`（ad-hoc） | 同上；正式发布由 `scripts/release.sh` 覆盖 |

`ENABLE_HARDENED_RUNTIME` 在阶段 0 曾临时设为 `NO`（当时 Run Script 阶段被沙箱拦住），阶段 8 已改回 `YES` 并验证 Release 构建与 ad-hoc 签名都通过。
