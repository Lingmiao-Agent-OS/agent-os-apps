# Desktop environment repair and release retention

Accepted by the user on 2026-12-15.

- Environment initialization is a permanent settings tab, for both initial installation and later health checks and repair. Read-only checks run sequentially; healthy components are not installed again during bulk repair. Individual destructive or reinstall actions require explicit confirmation. Preserve configuration and prior installation directories.
- System Git on macOS/Linux remains system-managed. Harness checks are delegated to the local CloudCLI Harness screen until a dedicated native diagnostic contract is available.
- The GitHub repository is authoritative for the desktop app. After successful stable dual-platform publication, retain the three latest stable product versions (both macOS and Windows release records). Remove older stable Release entries and their assets, not Git tags or commit history. Drafts, unrelated releases and previews are excluded from automatic stable cleanup.
- Release verification and artifact digest checks remain mandatory.
