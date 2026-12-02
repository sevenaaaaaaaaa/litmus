# CLAUDE.md — Litmus

## 项目简介

Litmus（林下 Understory 出品）：本地优先的「知识操作系统」，品牌承诺是“透过信息噪声，还原知识真相”。数据是磁盘上的普通 Markdown/HTML/附件，Rust 内核负责存储与索引，`litmus serve` 为守护进程，提供 Web UI（知识场 `server/web/field.html`：整库按意思铺开，一行输入问 / 找 / 记 / 令 / 办）、HTTP API + MCP、CLI、Tauri 桌面/移动客户端、浏览器扩展。远端 `github.com/sevenaaaaaaaaa/litmus`，许可 AGPL-3.0。

## 技术栈

- Rust workspace（edition 2021，Rust 1.85+），`Cargo.lock`；axum + tokio、rusqlite（bundled）、automerge、reqwest（rustls）
- 桌面/移动：Tauri v2（`desktop/`，productName `Litmus`，自更新走 GitHub Releases `latest.json`）
- 前端：纯静态 `server/web/`（无 Node 构建）；唯一的壳是 `field.html`（0.14 起经典 `index.html` 退役）
- 浏览器扩展：`extension/`（Chrome/Safari）、`extension-firefox/`

## 目录结构

- `kernel/crates/` — 内核 crates（kernel-core / md / store / sync / design / browser / a2ui / deploy / backup / convert / soul）
- `server/` — `litmus` 二进制（serve 守护进程 + Web UI `server/web/`）
- `cli/`、`mcp/` — CLI 与 MCP server；`desktop/` — Tauri 应用（`desktop/gen/` 为生成物）
- `packaging/macos/` — DMG 打包脚本与 Gatekeeper 打开助手模板
- `deploy/` — 服务器部署脚本、systemd unit、Apache 反代配置、R2 同步
- `scripts/` — 每日 Nightly `daily-release.sh`、正式发版 `release.sh`、性能门禁 `perf-check.sh`、各类一次性 patch 脚本
- `docs/` — 产品/设计规范（`docs/spec/`）、ADR、性能契约 `docs/PERF.md`；`CHANGELOG.md` 为用户可见更新日志；过程文档（审计、计划、简报）在 gitignored 的 `ops/`
- `third_party/swift-rs` — vendored 补丁；`_cowork/` — 本地补丁/bundle（gitignored）

## 常用命令

```bash
# 构建 / 运行
cargo build --release -p litmus
./target/release/litmus init ./kb MyKnowledge
./target/release/litmus serve ./kb --addr 127.0.0.1:7700
docker compose up -d                       # 7700 端口

# 测试（同 CI kernel.yml）
cargo test -p kernel-core -p kernel-store -p kernel-md -p kernel-a2ui -p kernel-sync -p kernel-design -p kernel-deploy -p kernel-browser -p kernel-soul
cargo check -p kernel-md -p kernel-a2ui --target wasm32-unknown-unknown
cargo test -p litmus-server --test craft --test palette --test field   # 前端壳工艺/配色纪律（改 server/web 必跑）
node --test server/tests/field.mjs        # 壳里的纯函数
node --test server/tests/sticky.mjs       # 便利贴的纯函数
bash scripts/perf-check.sh                 # 性能预算门禁

# 桌面 / 移动
cd desktop && cargo tauri build
source .android-env.sh && cd desktop && cargo tauri android build --apk --target aarch64
```

lint：无专门配置（可用 `cargo clippy`）。

## 部署方式

- **服务端**：家里飞牛 NAS（Debian 12, x86_64），Tailscale 地址 `100.98.241.72`（主机名 `nas`），SSH `agent@…:22` + 部署密钥 `.deploy-ssh/nas_ed25519`（agent 有 NOPASSWD sudo）。目录 `/www/wwwroot/litmus`（`bin/` + `src/` + `kb/`），systemd 服务 `litmus` 监听 `127.0.0.1:7700`；对外经 **Cloudflare Tunnel**（NAS 上 cloudflared → `127.0.0.1:18080` 反代）挂到 https://nownexts.com/litmus/ 。前提：本机 Tailscale 在线。
  - **唯一入口（双轨）**：`./deploy/deploy.sh (-m "提交信息") (--prebuilt <musl二进制> | --fetch-ci | --skip-bin) [--server-only] [--dry-run]`
    - GitHub 轨（公开仓库，只放干净代码）：gitleaks 扫描 → `git add -A`（`.gitignore` 已排除 keystore、签名口令、`server-kb/`、`.deploy-ssh/`、`.mimosa/` 等）→ commit → `git push origin main`；无变更则跳过 commit
    - 服务器轨：rsync 工作区到 NAS `src/`（`--delete`，排除 `/kb`、`server-kb`、`.litmus/local`、`.mimosa` 等）→ 安装 musl 静态二进制 → sudo 重启 systemd
    - **NAS 上不编译**（旧服务器曾因 2G 内存 cargo OOM 弃生产编译；NAS 也没装 Rust）：二进制三选一 `--prebuilt`（本机 musl 产物）、`--fetch-ci`（取 GitHub Actions server.yml 最近成功 run 的 `litmus-linux-x86_64-musl` 产物）、`--skip-bin`（不动二进制）
    - `--server-only` 跳过 git；`--dry-run` 只做 `rsync -n` 预演，不提交/推送/上传/重启
    - 只允许从 `main` 部署（含 `--server-only`）；其他分支直接拒绝，`--dry-run` 仅告警
    - 仓库根 `ops/` 不进 `src/`（rsync `--exclude '/ops'`），单独同步到 NAS `/www/ops/litmus/`（见「开发工具 vs 使用工具」）
  - 本地 `.git/hooks/pre-commit` 会跑 gitleaks，发现密钥即阻止提交
  - Android 签名口令：环境变量 `TAURI_KEYSTORE_PASSWORD` / `TAURI_KEY_PASSWORD`，或 gitignored 的 `desktop/android-signing.properties`；keystore `desktop/litmus-release.keystore` 仅本地保存（已移出 git 跟踪）
  - 旧服务器遗留脚本 `/www/wwwroot/litmus/update.sh`（拉 GitHub 构建）在 NAS 上无 cargo **不可用**；NAS 升级一律走 `deploy.sh --fetch-ci`
  - 历史源站：宝塔服务器 `root@172.96.253.73:28766`（2026-11 前），已由 NAS 接替；`deploy/native.sh`、`deploy/litmus.conf`（Apache）为旧路线存档
- **桌面发版**：每日构建用 `scripts/daily-release.sh`（Nightly，见下文）；正式版用 `scripts/release.sh X.Y.0`。推 `v*` / `nightly` tag 触发 `.github/workflows/desktop.yml`（Windows/Linux 产物 + `latest.json` → GitHub Release，可选同步 R2）；macOS 因 runner 不可用改由本地构建（DMG 由 `release.sh`/`daily-release.sh` 上传，更新归档与 darwin 条目用 `release.sh --updater-only` 补）。Android 需手动构建上传。详见 `.cursor/rules/release.mds`。
- CI：`kernel.yml`、`server.yml` 在 push `main` 时触发（server 限相关路径），`desktop.yml` 由 tag 或手动触发。

## 版本与发版

- **唯一版本源**：`Cargo.toml` `[workspace.package].version`（`desktop/tauri.conf.json` 不写 version，Tauri CLI 从 desktop crate 继承）。
- **正式版**只发主版本 `X.Y.0`（`X.Y.Z` 仅用于正式版紧急修复），用户可见说明写在根目录 `CHANGELOG.md`（新在上；未发布内容放 `## Unreleased`）。
- **Nightly**：每日构建是唯一滚动预发布 `nightly`（tag 强制移动、prerelease、`--latest=false`），版本 `X.(Y+1).0-nightly.YYYYMMDD` 只在构建时注入、绝不提交；semver 预发布排序保证它低于下一个正式版。应用内更新读 `releases/latest/download/latest.json`，GitHub 的 latest 不含预发布，所以 Nightly 永远不会推给用户。

### 每日 Nightly

**硬性规则：每天开发结束跑一次 daily-release（或由全局 launchd 调度）。**

```bash
scripts/daily-release.sh              # Nightly 构建 + 发布
scripts/daily-release.sh --dry-run    # 只测试 + 本地打 app/DMG，不打 tag/推送/发布/安装
scripts/daily-release.sh --no-install # 发布但不替换本机 /Applications/Litmus.app
scripts/daily-release.sh --force      # 自上次 Nightly 无新提交也重建
```

- 流程：必须在 `main`、工作区干净、与 `origin/main` 同步（脏或本地领先则打印原因并以 skipped 退出 0，绝不替你提交/推送）→ 自 `nightly` tag 所在提交以来无新提交则跳过 → 内核测试（同 `kernel.yml`）→ 以注入版本本地 `cargo tauri build --bundles app`（`-ld_classic`，CFBundleVersion 取纯数字 `X.Y.Z`）+ `packaging/macos/make-dmg.sh` 打 DMG → 附注 tag `nightly`（首行 `nightly <version>`，CI 据此取版本）强制移到 HEAD 并推送 → 更新唯一预发布「Nightly · YYYY-MM-DD」（说明 = 上个正式 `vX` 以来的提交标题 + 安装说明，删除旧日期资产，DMG `--clobber`）→ 优雅退出本机 Litmus、`ditto` 替换 `/Applications/Litmus.app`、去隔离、原来在运行则重启。
- 不改版本号、不提交、不打 `vX` tag。中途失败可直接重跑（HEAD 已是 `nightly` 时续跑未完成步骤）；单实例锁；日志 `~/Library/Logs/litmus-daily-release.log`。
- 最后一行输出结果标记：`RESULT: built nightly <version> <sha>` / `RESULT: skipped <原因>` / `RESULT: dry-run …` / `RESULT: failed <step>`，全局调度据此判定。
- CI 分工：`nightly` tag 推送后 `desktop.yml` 以 prerelease 模式构建 Windows/Linux 包与 `latest.json`，附到 Nightly 预发布（Linux 跳过 RPM；macOS 不在矩阵内，DMG 由本地脚本上传）。

### 正式版

```bash
scripts/release.sh 0.2.0               # 先在 CHANGELOG.md 写好「## 0.2.0 — 日期 · 主题」一节并提交
scripts/release.sh 0.2.0 --no-install
scripts/release.sh 0.2.0 --updater-only  # CI 挂掉时本地补 macOS 更新归档 + latest.json
```

- 流程：main + 干净 + 同步 → 读取 CHANGELOG 对应一节（缺失即中止）→ 内核测试 → 写 `Cargo.toml`/`Cargo.lock` → 提交 `chore(release): vX.Y.Z` + 附注 tag → 本地 app + DMG → push main + tag（CI 出 Windows/Linux + `latest.json`，tag 必须等于版本源，否则 CI 报错）→ `gh release create vX.Y.Z --latest`（说明 = CHANGELOG 该节 + 安装说明）并上传 DMG → 更新本机应用 → 等 CI 跑完后 `scripts/release.sh X.Y.Z --updater-only` 补 macOS 更新归档与 darwin 条目。可重跑续跑。

### 通用

- **macOS 打开助手**：本机只有 Apple Development 证书，无 Developer ID / 公证，DMG 为 ad-hoc 签名。每个 DMG 内含 `Litmus.app`、`Applications` 链接、`打不开？双击我.command`（去 `com.apple.quarantine`，签名损坏时 ad-hoc 重签，然后打开应用）、`安装说明.txt`。模板在 `packaging/macos/`（`open-helper.command`、`install-readme.txt`，`@APP_NAME@` 打包时替换）。
- 共用构建函数在 `scripts/lib/macos-build.sh`，上传（含 DNS 绕行）在 `scripts/lib/gh-upload.sh`。
- 定时：由全局 launchd `com.nownexts.daily-release-all` 统一调度（`~/.local/bin/daily-release-all.sh`，依次跑 Litmus → Liana → LinkTo，按 `RESULT:` 行判定）。

## 笔记数据（硬性规则）

- 本地主力笔记库：`~/Documents/Litmus`；服务器笔记库：`/www/wwwroot/litmus/kb`（systemd `litmus serve` 打开的 vault）。两边由 Litmus 自身的同步能力保持双向最新，不要另起 rsync/cron 去覆盖任何一侧。
- 冲突策略：两边都保留，同名不同内容另存冲突副本，绝不静默覆盖。
- **GitHub（公开仓库 `sevenaaaaaaaaa/litmus`）上一篇真实笔记都不能有**：代码仓库里的 `kb/`、`server-kb/` 已 gitignore；部署脚本排除 `/kb`、`server-kb`、`.litmus/local`，且只同步到服务器 `src/`，不碰服务器 `kb/`。笔记库的 git 远端只能指向自己的服务器，禁止指向 GitHub。
- 笔记库里的 `.litmus/local/`（op-log、索引、`machine.toml` 设备密钥）永不出设备；`gitops::ensure_repo` 会自动写入 `.gitignore` 保证这一点。
- 2026-10-14 已核查：代码仓库历史中不含真实笔记（仅 `examples/plugins` 示例）。

## 开发工具 vs 使用工具（硬性规则）

| 类别 | 例子 | 放哪 | GitHub | 服务器 |
|---|---|---|---|---|
| 开发工具（产品代码） | 源码、测试、部署脚本、文档 | 原目录 | ✅ | ✅（部署同步） |
| 使用工具的产物 | 用 Litmus 干活时写的批处理/一次性修复脚本、批次文件、导出数据 | **`ops/`** | ❌ | ✅ 仅 `/www/ops/litmus/`（web 根之外，`--update` 只增不删） |

- `/ops/` 已 gitignore；`deploy/deploy.sh` 把 `ops/` 单独同步到服务器 `/www/ops/litmus/`（不进 web 根、不进 GitHub；`ops/` 为空时跳过）。
- 拿不准时按第二类处理（放 `ops/`，不进 GitHub），再问用户。

## 注意事项

- 环境变量（仅名称）：`LITMUS_VAULT`、`LITMUS_LISTEN`、`LITMUS_HOST`、`LITMUS_AI_API_KEY`、`LITMUS_BACKUP_PASSPHRASE`、`LITMUS_WEBDAV_USER`、`LITMUS_WEBDAV_PASS`（或 `WEBDAV_USER`/`WEBDAV_PASS`）、`LITMUS_CHROME`、`LITMUS_PYTHON`、`LITMUS_EXTRACT_SCRIPT`；CI Secrets：`TAURI_SIGNING_PRIVATE_KEY`、`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`、`R2_ACCESS_KEY_ID`、`R2_SECRET_ACCESS_KEY`、`R2_ENDPOINT`、`R2_BUCKET`。
- 勿读取/提交：`.deploy-ssh/`、`deploy/.ssh_key`、`server-kb/`（含登录 token）、`kb/.litmus/local/machine.toml`、`desktop/litmus-release.keystore`、`desktop/android-signing.properties`、`~/.tauri/litmus-updater.key`。
- 本机新版 ld 会导致 proc-macro dylib 不对齐，本地构建可能需 `-ld_classic`；本机 DNS 拦截 `uploads.github.com` 等（见 release 规则）。
- 存在本地分支 `design/5-craft-bold`、`integrate/seveno`。
