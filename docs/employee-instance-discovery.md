# 员工授权实例发现（候选）

- 新增企业实例卡片，配置可信 IAM issuer 与 Console HTTPS origin；本地模式及原有连接配置不迁移、不覆盖。
- 目录采用专用 Keycloak public device client。原生 Rust 请求设备授权，在系统浏览器人工输入一致的用户码；轮询遵守 interval / slow_down，可取消。设备码和访问凭证只存在原生内存，目录访问凭证仅用于已配置 Console 的精确只读路由，绝不进入 WebView、深链、URL 或持久化。
- 目录仅展示 Console 实时返回的授权实例。选择时检查 CloudCLI 企业登录能力，并复用原系统浏览器显式确认及 HttpOnly Cookie 交接；不复用目录 token，不自动授予实例权限。列表刷新只替换临时目录，原手工保存连接保留。
- 依赖 Console CNB !6（employee-instance-discovery）及 CloudCLI CNB !24（employee-session-renewal）。必须完成隔离 Keycloak 配置、A/B/C 员工和组授权/禁用/撤权测试、登录超五分钟、会话硬上限、macOS Apple Silicon 浏览器与 WKWebView 真机验证。未运行真实环境，不发布或部署生产。
