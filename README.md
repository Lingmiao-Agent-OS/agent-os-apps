# Lingmiao App

本仓库是灵妙桌面客户端和钉钉小程序的开发主仓。旧版源代码保存在已归档仓库的[历史备份分支](https://github.com/ripotala2024/lingmiao/tree/backup/legacy-main-2026-12-08)。

## Product design

- [桌面版产品设计基线](docs/desktop-product-design.md)
- [钉钉小程序产品设计基线](docs/dingtalk-product-design.md)
- [Agent-OS 跨端客户端架构决策](https://github.com/Lingmiao-Agent-OS/agent-os-core/blob/main/docs/lingmiao-cloudcli-multi-client-decision.md)

当前阶段：联合原型已批准，首期桌面版与钉钉小程序进入实施。Android/iOS 独立 App 与飞书小程序暂缓。

- [已批准的 V0.1 联合原型](prototypes/v0.1/index.html)
- [运行说明与实际验收状态](docs/v0.1-implementation.md)

## 桌面安装包

从 [GitHub Releases](https://github.com/Lingmiao-Agent-OS/agent-os-apps/releases) 下载对应平台的独立版本。Mac 为 Apple Silicon ARM64 DMG（Ad-hoc 签名，未公证）；Windows 为 x64 NSIS setup.exe（默认当前用户安装，WebView2 缺失时联网获取，未配置商业签名）。两个平台分别使用带平台后缀的 tag，保持应用版本一致，每个版本附 SHA256 与中文安装说明。真实设备首启和企业认证仍需验收。

发布流水线由 main 中的 `.github/desktop-release.json` 显式触发，固定已在主干中的源码提交及对应 macOS 构建 run；Windows 在原生 Windows CI 编译并验证安装/卸载后才发布。未通过时不生成空 Release，也不覆盖已有版本资产。日常预览构建不会自动发布正式 Release。

从 1.2.4 起支持独立选择灵妙 APP 和本机工作台的正式版或预览版（Beta / RC）。后续设置分区中分别从「APP 更新」与「本机工作台」管理。工作台只显示该企业授权允许的渠道。详见[更新渠道、发行及回退约定](docs/environment-update-center.md)。

## 桌面版 1.2.4 功能

- 用管理中心创建的用户名独立登录企业账号，切换或退出后重新核验实例权限。
- APP 公开更新。定向工作台使用企业授权、设备激活和签名清单，支持按权限切换正式版与 Beta / RC。
- 本机服务操作核验确认时的实例身份。模型检测使用最终回复，区分超时、权限、认证和额度错误。
- 从设置进入工作区禅道，在系统浏览器打开受支持的 CNB 预览和构建链接。需要配套 CloudCLI。

### 本机工具

在设置里选择 Claude Code 或 Codex，查看安装位置和版本。即使没有连接 CloudCLI，也可以检查、编辑用户配置。当前连接实例的依赖从「实例工具」进入相应工作区。托管安装使用当前用户的 `~/.lingmiao/agents`，不修改终端启动文件。可识别的原生 Claude 和同一 Node 目录下的 npm 安装支持原地更新，只有托管安装提供重装和卸载。

- 保存前检查文件是否被其他程序改过。保存时在同目录保留一份 `.lingmiao.bak`，恢复时交换两个版本。
- 密钥留空时保留已有值。新密钥将以明文进入工具配置，备份也可能包含密钥。不要共享这两个文件。
- Codex 显示当前供应商及官方 CLI 登录状态。选择「自定义 API Key」，填写地址和密钥并保存后启用 lingmiao 供应商。切回「官方登录」保留自定义供应商，不改写 auth.json。已有外部认证或自定义请求头的供应商请在原配置调整。
- 打开工具页只读取安装信息和用户配置。「检测模型连接」会调用本机 Claude Code（Haiku）或 Codex（gpt-6-luna），使用 CLI 当前生效的认证和配置，可能产生费用。请先保存修改。只有 CLI 成功退出且返回 OK 才算通过，检测最长 30 秒。

### 本机服务管理

在「本机工作台」可以停止或重启已运行的托管 CloudCLI，无需先升级。重启使用已安装版本，更新本身不会中断服务。请先保存任务，尤其是 Windows 会直接结束目标进程。灵妙会核对本机服务记录、安装目录、版本、启动命令和监听端口，无法确认归属时请使用原启动方式管理。

### 本机登录

配套 CloudCLI 需包含 [桌面启动验证](https://cnb.cool/lingmiaoai.com/AGENTOS/cloud-cli/-/pulls/32)。首次由灵妙启动并验证本机托管实例后，空数据库会创建 lingmiao 账号。随机密码保存在 macOS 钥匙串或 Windows 凭据管理器。请保留该凭据，尤其在更换设备或系统前。

已有账号请从「连接管理」编辑本机连接，输入账号密码并主动勾选「记住本机登录」。退出工作区账号后，使用「恢复本机登录」再次进入。未升级、外部启动、验证失败、凭据库不可用或企业模式的实例保留原登录流程。不会重置已有密码或自动停止运行中的旧服务。
