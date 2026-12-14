# P0-01 本机基础运行时自动准备

本次包含首次启动向导及基础运行时准备。参照 Agent-OS Core 的 `docs/lingmiao-first-run-environment-decision.md`。

- Node/npm 缺失、版本不符或 npm 无法运行时，点击「自动安装 / 修复 Node.js」；已授权的 CloudCLI 安装和本机 Claude Code / Codex 安装也会自动准备运行时。仅远程连接、启动检测和更新检查不会触发安装。
- 第一版固定 Node.js v22.24.0 LTS，官方发布地址与 SHA-256 固化在 Rust 安装器中。支持 Windows x64 / ARM64、macOS ARM64 / x64 的安装包选择；不从可变在线清单执行代码，不自动跟随最新版本。后续由企业签名清单统一管理版本和镜像。
- 用户目录 `~/.lingmiao/runtime/node/` 内分版本安装；先下载和校验、再解压到临时目录，实际执行 Node 与 npm 版本检测，最后原子移动。采用系统自带 tar（Windows 11 / macOS），不修改全局 PATH，不要求管理员权限，不覆盖外部安装。原有运行中的 CloudCLI 不被停止。
- 兼容外部 Node/npm 已存在时复用；若兼容 Node 配套 npm 不可用，继续寻找其他有效安装，避免坏路径阻断。
- 自动安装仅在用户明确请求本机安装时触发，原有企业发行授权、校验及回退规则不变。远程 Webview 不具备原生调用权限。

## 待验证及后续范围

- CNB 浏览器测试以 IPC fixture 覆盖首次安装、缺依赖时的直接安装、失败与重试，以及授权后安装 CloudCLI 的路径；Rust 测试覆盖候选运行时选择。
- 必须在无预装 Node/npm 的 Windows 11 普通用户实机完成下载、校验、解压、路径含中文/空格、CloudCLI 健康检查、CLI 安装、失败重试、重开 APP；macOS Apple Silicon 同样要求真实验收。
- 首次启动向导可为 Windows 本机自动准备 Git/Git Bash 和选中的 Agent，启动工作台后交接 Harness 设置。Harness 的实例内工具准备由 CloudCLI 管理；企业镜像及签名运行时清单、其他系统 Git 安装及真实认证仍需单独验证。不能以本次代码合入或模拟 UI 测试替代全专项验收。
