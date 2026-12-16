# Desktop environment repair and release retention

Accepted by the user on 2026-12-15.

- Environment initialization is a permanent settings tab, for both initial installation and later health checks and repair. Read-only checks run sequentially; healthy components are not installed again during bulk repair. Individual destructive or reinstall actions require explicit confirmation. Preserve configuration and prior installation directories.
- System Git on macOS/Linux remains system-managed. Harness checks are delegated to the local CloudCLI Harness screen until a dedicated native diagnostic contract is available.
- The GitHub repository is authoritative for the desktop app. After successful stable dual-platform publication, retain the three latest stable product versions (both macOS and Windows release records). Remove older stable Release entries and their assets, not Git tags or commit history. Drafts, unrelated releases and previews are excluded from automatic stable cleanup.
- Release verification and artifact digest checks remain mandatory.

## CloudCLI 的 SQLite 预编译包

- 灵妙按实际运行的 Node ABI、系统、架构和锁定的 `better-sqlite3` 版本选择文件。缓存缺失时先访问灵妙依赖镜像，再访问 GitHub 官方发行页。两个来源均用客户端内置的 SHA-256 校验，下载结果保存到应用数据目录下的 `cloudcli/native-prebuilds/`。
- 镜像对象路径为 `dependencies/better-sqlite3/v<版本>/<官方文件名>`。更新 CloudCLI 依赖版本时，在 `native_prebuild.cjs` 中核对上游平台文件及摘要，并在发布前验证镜像 URL 可下载对应的原始文件。
- 默认安装在候选目录中验证并加载预编译模块。文件不可用时报告原因并保留已启用的版本。开发人员可显式设置 `LINGMIAO_CLOUDCLI_ALLOW_SOURCE_BUILD=1`，让本地开发环境沿用 npm 的源码编译回退。
