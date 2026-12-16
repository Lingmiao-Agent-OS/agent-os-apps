# 决策：ChatGPT Chromium P0 与 Browser Supervisor 资源治理

日期：2026-12-15。状态：用户已确认方案 C；P0 保留，优先 Browser Supervisor 与资源治理，暂缓 CEF 内嵌。以下原 P0/P1 记录为历史证据，当前实施优先级见文末更新决策。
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

## 当前决策（2026-12-15，方案 C，用户已确认）

**以本节为当前权威，取代前文 P1 CEF 的近期优先级；前文保留为历史证据。** 暂缓 #44，不关闭或删除技术探索记录。下一阶段优先实现 [Browser Supervisor 与外部 Chromium 资源治理 #48](https://github.com/Lingmiao-Agent-OS/agent-os-apps/issues/48)。不实施 CEF/OSR/跨进程原生窗口内嵌，不迁移 Electron，不升级 Tauri 3 alpha，不改变现有 CloudCLI、企业 IAM 或发行版本。

### 架构与职责

- APP 继续使用 Tauri 2/WRY 作为桌面宿主，负责工作区、入口、显示和用户设置；保留已验收的 macOS 外部 Chromium 以及原系统 WebView 降级入口。Windows 现阶段仍用 WebView，外部 Chromium 另行验收后才启用。
- Browser Supervisor 是本机浏览器生命周期、资源采样和故障恢复的统一逻辑边界。优先从 APP 的 `chromium_poc.rs` 平滑抽离，保持现有 NSWorkspace 启动链完整；先建立清晰契约，再按测试证据演进为独立用户态进程，不新增中央服务或强制常驻系统服务。只管理已验证的本应用实例及后代，使用 PID、启动身份、可执行路径、用户及 Profile 锁核验，不能按进程名批量管理。
- Harness 依 ADR-0008 / 0010 负责 Runtime 发现、兼容性与安全版本检查、Doctor、按需显式安装、完整性验证、版本管理和签名分发。兼容现有非秘密 browser-runtime-v1.json；已满足要求的 Playwright Chromium 不重复安装，不静默降级或启动陈旧不安全的版本。Runtime 与 Profile 分离，用户交互与 Agent 自动化模式/profile/凭证/权限分离。APP 不复制 Cookie，不暴露用户浏览器调试接口、不关闭 sandbox、不忽略证书错误。共享同一 OS 用户下的目录分离不是强安全隔离。
- 使用跨平台能力契约；macOS 先完善进程统计、系统内存压力与受管应用生命周期；Windows 在独立外部浏览器 PoC 后验证进程统计、Job Object 与沙箱兼容，Linux cgroup v2 作为后续扩展。无数据明确显示未知；RSS 可能双计共享页，CPU 归一化口径明确，GPU 指标无法归属时标明不可用。

### 非中断原则与资源治理

- P0.1 (#46 / PR #47) 继续独立验收：2 GiB 可调软预警、均衡/节能/性能档、兼容登录模式不施加 Renderer 软上限、隐藏窗口不关闭浏览器、正常退出、可选 7 天缓存清理。不得把预览当作正式发行或实际性能验收。
- 状态分为前台、后台忙碌、后台状态未知、可确认空闲。外部 ChatGPT 无通用可靠的官方任务状态契约：后台、低 CPU、无流量均不等于完成。忙碌或未知时保活，不自动冻结、丢弃、刷新、退出、强杀或施加硬配额。先做监控与无损节能；无损效果仍需后台生成、上传和长任务实测。硬限制不进入默认交互浏览器策略。
- 清理仅在受管浏览器确认正常停止、独占 Profile 锁检查通过时按允许列表执行；拒绝符号链接和不明路径，绝不触碰身份/站点数据/历史/配置；升级或清退版本不打断活动浏览器。
- Supervisor/浏览器异常退出后应用工作区继续可用，提供受控重连/恢复及兼容入口。恢复不保证云端未完成回复或传输继续，不自动重发任何用户请求。

### 实施顺序与验收

1. 单独完成 #47 预览验收：原生 Mac/Windows CI、实际 Mac Chromium 版本/资源监控、登录退出重启、后台生成/长任务和上传下载、异常恢复、缓存安全及 CloudCLI/IAM 回归。未经实际测试不能宣称通过。
2. #48 抽离 Provider 与 Supervisor 本机生命周期/健康/遥测契约，先确保现有 P0 行为不变、单实例及 Profile 锁、受管作用域和失败回落。
3. 扩展资源治理、Harness Doctor/Runtime 契约以及 Windows 独立 Chromium 支持，按独立 CI + 真机及安全验收推进；未来 Linux 独立适配。
4. 跟踪 Tauri 官方稳定 CEF Runtime、Windows sandbox、独立分发及主窗口嵌入能力；有成熟证据时重开架构评审，另行批准 #44。暂不以原生嵌入为发布条件。

本段是已确认架构方向与待实施计划，不是已经实现的状态。新增具体接口、阈值或架构变更须以实现证据为准。此次仅文档与工单，不改业务代码，不合并 #47，不发版。
