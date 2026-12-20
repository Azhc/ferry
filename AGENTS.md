# Ferry 硬性规则

1. 界面线程不做任何磁盘 IO。读目录、复制、算大小全部在 Rust 后台线程完成。
2. Rust 回调到 Swift 时可能在任意线程，Swift 端统一切回主线程再更新界面。
3. 跨 FFI 的接口只写在 core/fm-ffi/src/lib.rs。要改它，先在 progress.md 写明原因。
4. 先写测试再写实现。Rust 测试在临时目录（tempfile crate）里造文件，不碰真实用户目录。
5. 不要编造 Apple API。不确定某个 API 是否存在，先查 Apple 官方文档或本机 SDK 头文件确认。
6. 只做当前阶段的事，不要提前实现后面阶段的功能。
7. 最低系统 macOS 14；Swift 语言模式用 5，不开 Swift 6 严格并发；不使用 App Sandbox。
8. 绝不删除、移动或修改真实目录里的文件做测试；测试文件只放在临时目录或 ferry/testdata/ 下。
