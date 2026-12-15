# P0：灵妙 APP / Harness Chromium 运行时复用实验
日期：2026-12-15。状态：P0 用户已确认独立窗口正常使用，获准随 1.2.19 正式发行（仍为可选实验入口）；P1 独立实验。
关联 APP GitHub #42、CNB #7；Harness GitHub #5。
依据：Harness ADR-0008、0010；Core 灵妙跨端架构决策。

## 决策与范围
- P0 经用户批准：保留 Tauri 2.13、系统 WebView、CloudCLI/企业 IAM；仅新增显式 ChatGPT Chromium 实验入口。普通 ChatGPT 入口不变。
- 独立 Chromium App Mode 窗口不是嵌入视图，切换至实验入口时保留原工作区。重复点击只复用受管活进程，不生成新窗口；需由系统窗口切换返回。原生激活与生命周期通过 macOS CI；异常退出及其精确根因仍需额外真机验证。
- Harness browser provider 已支持路径发现、版本探测、显式安装；新增非秘密 v1 清单导出，通过本机用户目录文件交接路径。APP 不扫描 Playwright 缓存，不下载 Chromium、不使用 Playwright 自动化 profile、系统浏览器 profile 或 CDP。
- 仅 macOS 原生架构完整 Chromium/Chrome for Testing；拒绝 Headless Shell、普通 Chrome/Edge。Profile 保存在 APP data 目录下 chatgpt-chromium-poc-profile，独立于 WKWebView 的 chatgpt-profile。
- 不修改发布渠道、版本、签名、公证、凭据和 IAM；无运行时/失败时可选择原 WebView。
- 当前 CNB APP 主干 1.2.4 与 GitHub 1.2.18 不等价。各自从本地主干分支作小范围实验移植，不同步旧 IAM 文件；不得合并 CNB 分支到新版基线。

## 本机运行（Apple Silicon）
1. 使用 Harness 已发布 v3.0.6（main commit `be31e9b9bf14444954c829c9ff3291440e9f46e6`）或其后兼容版本；确认原生 node（`node -p process.arch`，应为 arm64）。源码检查目录可放外置盘，避免占用用户主目录；例如 `/Volumes/DevSpace/Agent-OS/harness-chromium-poc`，不是强制路径。
2. 执行现有 Browser Doctor 检测。若缺失完整 Chromium，按 Doctor 返回的显式安装方案操作，随后重试，禁止默认重复下载。
3. 从 Harness 根目录运行下列命令。`PLAYWRIGHT_BROWSERS_PATH` 使用用户既有缓存位置（例为外置盘，不使用硬编码 revision）。只在明确提示缺失兼容版本时执行安装命令，再重新导出；`PLAYWRIGHT_SKIP_BROWSER_GC=1` 防止官方安装器自动回收旧缓存。导出成功才启动实验；如果导出失败，旧记录可能仍存在，不应继续用旧记录登录。

```bash
export PLAYWRIGHT_BROWSERS_PATH=/Volumes/DevSpace/Relocated/ms-playwright
export PLAYWRIGHT_SKIP_BROWSER_GC=1
node plugins/lingmiao-ai-bridge/providers/browser/export-browser-runtime.mjs
# 仅当检测提示必须安装匹配运行时时：
# playwright-cli install-browser chromium
# node plugins/lingmiao-ai-bridge/providers/browser/export-browser-runtime.mjs
```

    导出打印路径、版本、架构和类型，写入 `~/.lingmiao/browser-runtime-v1.json`（小型非秘密记录）；缓存升级/删除后重新导出。不自动安装/更新，不代表已完成浏览器安全更新检查。CloudCLI #94 的 Linux CNB 实际测试证实 CLI 0.1.25 对应该驱动清单版本 159.0.8154.6、revision 1255；不将此 revision 硬编码至 APP。
4. 在 APP 源码根目录运行 `cargo test --locked --manifest-path apps/desktop/src-tauri/Cargo.toml`，然后 `cargo run --locked --manifest-path apps/desktop/src-tauri/Cargo.toml`（或现有预览构建产物）。源码/预览用于开发验收；正式发行按获批的主干双平台流水线。
5. 点击工作空间 ChatGPT · Chromium（实验），或常规设置打开/复用实验窗口。直接在 ChatGPT 官方页面正常登录；首次登录需要用户完成，禁止从其它 profile 复制登录态。验证重复点击不新增窗口，正常关闭后重开，退出灵妙后重启；用户主动退出登录不得恢复旧会话。

## 验收状态与后续任务
- [x] Apple Silicon 真实 Harness Chromium 119 原 Profile 实机启动及正常使用；CI Chromium 159 原生生命周期验证通过。
- [ ] 同一可脱敏对话分别对比 WKWebView、Chrome/Edge、Chromium POC：彩色标签、链接、下划线、表格、代码复制、富文本、长对话滚动；保存实际截图并检查浏览器 console/资源加载；不得预设差异只由 WebKit 引起。
- [ ] 中文输入法、文件上传下载、深浅色、外链策略（浏览器原生行为；不是 WKWebView 桥）。
- [ ] APP 重启登录状态、主动退出、模式重复切换、浏览器独立关窗及进程回收 / 异常退出后的 Profile 锁恢复；验证 CloudCLI、IAM、离线授权无回归。
- [ ] 对照安装包大小、已有运行时占用、冷/热启动时间、主进程及子进程 RSS；P0 不引入新的打包依赖，不等于测量已完成。
- [ ] 真机通过后再讨论默认/自动/系统 WebView/Chromium 渲染引擎设置、安装进度与回落。P0 显式入口不改稳定默认。
- [ ] P1 真正嵌入 PoC 验证后独立提交决策。禁止把独立窗口或截图投屏称为原生嵌入。

## P1 已确认实验方向（尚未实现）
独立决策：[P0 发布与 P1 CEF 内嵌实验](chatgpt-chromium-decision.md)，跟踪 #44。
Tauri 2 系统 WebView 与普通 Chromium 可执行程序并无可直接嵌入 NSView 的公共接口。Playwright 管理的浏览器可执行程序并不等于 CEF framework。CEF 需要独立 framework、子进程/Helper、生命周期、原生视图及 Chromium 安全更新；macOS ARM64 需验证签名、公证、动态载入与窗口/输入/Retina。Tauri 官方已出现 3.0 alpha CEF runtime，但不作为生产升级依据。可选 CEF runtime 由 Harness 管理、通过签名 OSS 清单独立下载是待评估路线，不替换当前 Tauri 栈。
官方参考：
- https://v2.tauri.app/reference/webview-versions/
- https://playwright.dev/docs/browsers
- https://github.com/tauri-apps/tauri/releases
- https://github.com/chromiumembedded/cef

## CI 运行时契约接续（2026-12-15）
原生 macOS 实验此前以 Playwright 1.61.1 / revision 1228 完成进程生命周期测试。本轮验证改用 Harness 3.0.6 官方主干提交、Playwright CLI 0.1.25 与隔离 runner 缓存；实际 exporter 的 JSON 被原生测试读取，测试同时交叉核对浏览器实际版本。原生启动失败不再被标记为可忽略；真实匿名 ChatGPT 公网探测仍单独保留证据，无法正常访问不算通过真实页面验收。

## 当前环境证据
初始开发环境为 Linux x86_64，非 Apple Silicon 桌面；Playwright Python 包存在但其 Chromium 可执行文件不存在，系统 chromium 包装器也缺真实二进制；没有显示服务或 Rust 编译器。本地只能进行源代码/JS 检查，不能将其记作真机、ChatGPT 登录或真实渲染通过。

## 2026-12-15 发布批准与实机验收
用户确认新预览包可以正常使用独立 Chromium 窗口，授权发版。真实登录已在 Terminal 原 Profile 验证；APP 复用登录状态正常。未单独确认主动退出后重新登录、重启保持与全面功能验收；实验入口默认不变。CI 65 项单测和真实 Chromium 生命周期、Mac/Windows 预览构建均通过。正式发行需要从 1.2.19 主干重新构建并校验，不使用 1.2.18 预览包冒充正式版。
