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
