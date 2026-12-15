# 决策：ChatGPT Chromium P0 发布与 P1 CEF 内嵌实验

日期：2026-12-15。状态：用户已确认；P0 获准随 1.2.19 正式发行，P1 仅获准作为单独实验方向。
关联：APP #42、#43、#44；Harness #5。依据：Harness ADR-0008、0010；Core 灵妙跨端架构决策。

## 背景和实机证据

已安装的 Harness Chromium 可复用以提供独立 ChatGPT App Mode。用户原 Chromium 119.0.6045.9 启动时曾闪退；Terminal 用临时和原 APP Profile 均成功登录。P0 改为 macOS NSWorkspace 启动受管原生浏览器实例后，用户确认独立窗口正常打开、正常使用，截图显示历史会话和登录态。启动上下文是最值得修复的差异，未证实底层崩溃机制。CI 使用 Chromium 159、原生生命周期测试及匿名页面通过；用户尚未单独验收主动退出账号再登录与全部功能。

## P0：当前版本

- 继续 Tauri 薄壳及默认系统 WebView，不改变 IAM、原有 ChatGPT 入口或工作区体验。
- macOS 显式实验入口复用 Harness runtime 发现清单，独立持久 Profile、正常生命周期管理。不打包 Chromium，不默认安装，不复制 Cookie，不关闭 sandbox 或启用调试端口。
- 本版 P0 独立窗口不等于内嵌，无需 CEF。缺失或不兼容的运行时仍回退 WebView。Windows 保留原生默认行为；P0 不宣称 Windows Chromium 已实现。
- 版本升级 1.2.19，在主干原生构建、正式发行校验成功后发布，不覆盖 1.2.18。

## P1：真正内嵌（尚未实现）

Tauri + 独立 CEF runtime，通过真实原生视图嵌入 APP 工作区而非跨进程浮窗或投屏。优先由 Harness 按需安装、版本管理、诊断；评估独立签名 OSS 清单下载、验证、升级和回滚。不默认打包 CEF 内核。现有 Playwright Chromium 继续用于 Agent 自动化，不能直接替代 CEF framework；额外本机存储空间是取舍。

优先查证稳定 Tauri/CEF 组合及 macOS ARM64 原生支持，单独评估 Windows，不为此整体迁移 Electron，也不将 alpha runtime 作为生产基线。保留原 WebView、CloudCLI 和 IAM，独立 Profile/生命周期、无调试端口/越权宿主桥或认证绕行。

独立 PR 和原生 CI，验收真实原生视图、工作区切换、窗口/Retina、焦点、中文输入、复制/上传/下载、登录及重启、进程和 Profile 回收、回落、CloudCLI/IAM 回归；测量额外下载/磁盘/内存/启动性能。用户重新批准后才正式启用。

跟踪工单：[P1 #44](https://github.com/Lingmiao-Agent-OS/agent-os-apps/issues/44)。
参考：[CEF](https://github.com/chromiumembedded/cef)、[Tauri WebView](https://v2.tauri.app/reference/webview-versions/)。
