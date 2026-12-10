#!/usr/bin/env bash
# Litmus 双轨部署（唯一入口）。2026-12 起生产源站为家里飞牛 NAS（Debian 12, x86_64），
# 经 Cloudflare Tunnel（cloudflared → 127.0.0.1:18080 反代）对外服务；SSH 走 Tailscale 内网。
#   GitHub 轨：暂存区校验防线 → git add -A → 二次校验 + gitleaks 扫描 → commit → 推送区间校验 → push origin main
#   服务器轨：rsync 工作区 → 上传 musl 静态二进制 → sudo 重启 systemd
# 用法：./deploy/deploy.sh (--prebuilt <二进制> | --fetch-ci | --skip-bin) [--server-only] [--dry-run] [-m "提交信息"]
#   --prebuilt     上传本机已有的 x86_64 Linux（musl 静态）二进制并安装
#   --fetch-ci     从 GitHub Actions 最近一次成功的 server.yml run 下载 litmus-linux-x86_64-musl 并安装（需 gh 登录）
#   --skip-bin     不动远端二进制，只同步源码/ops 并重启（NAS 无 cargo，服务器编译路线已废止：
#                  2G 内存机器 cargo 极慢且易 OOM，一律用 CI 的 musl 产物）
#   --server-only  跳过 git，只同步服务器
#   --dry-run      rsync -n 预演；不 commit/push、不上传/重启
# 前提：本机 Tailscale 在线（NAS 地址 100.98.241.72 只在 tailnet 内可达）；
#       SSH 免密钥 .deploy-ssh/nas_ed25519（公钥已装到 NAS agent 账号；agent 有 NOPASSWD sudo）
# 分支约束：正式部署（含 --server-only）只允许在 main 上进行；--dry-run 任意分支可跑（仅告警）
# ops/（使用工具产生的脚本/批次，gitignored）不进 src/，单独同步到 /www/ops/litmus/（--update，只增不删）
set -euo pipefail
cd "$(dirname "$0")/.."

SSH_KEY="./.deploy-ssh/nas_ed25519"
SSH_PORT="22"; USER_="agent"; HOST="100.98.241.72"   # 飞牛 NAS，经 Tailscale
REMOTE_DIR="/www/wwwroot/litmus"
OPS_DIR="/www/ops/litmus"   # outside any web root; never --delete
SSH_OPTS="ssh -i ${SSH_KEY} -p ${SSH_PORT} -o StrictHostKeyChecking=accept-new -o ConnectTimeout=15"
SSH_CMD="${SSH_OPTS} ${USER_}@${HOST}"
GITLEAKS="${GITLEAKS:-$HOME/.local/bin/gitleaks}"
STAGING_GUARD="./deploy/check-staging.sh"
REPO_SLUG="${REPO_SLUG:-sevenaaaaaaaaa/litmus}"

PREBUILT=""; FETCH_CI=0; SKIP_BIN=""; SERVER_ONLY=0; DRY_RUN=0
MSG="chore: sync $(date '+%Y-%m-%d %H:%M')"
while [ $# -gt 0 ]; do
  case "$1" in
    --prebuilt) shift; PREBUILT="${1:?--prebuilt 需要二进制路径}" ;;
    --fetch-ci) FETCH_CI=1 ;;
    --skip-bin) SKIP_BIN=1 ;;
    --server-only) SERVER_ONLY=1 ;;
    --dry-run) DRY_RUN=1 ;;
    -m) shift; MSG="${1:?-m 需要提交信息}" ;;
    -h|--help) sed -n '2,17p' "$0"; exit 0 ;;
    *) echo "未知参数: $1（用法见 --help）"; exit 1 ;;
  esac
  shift
done
if [ -z "$SKIP_BIN" ] && [ -z "$PREBUILT" ] && [ "$FETCH_CI" != 1 ]; then
  echo "✗ 必须三选一：--prebuilt <二进制> / --fetch-ci / --skip-bin（NAS 上不编译，见 --help）"; exit 1
fi

step() { printf "\n\033[1;36m=== %s ===\033[0m\n" "$*"; }

# Deploy only from main (dry-run: warn only)
BRANCH="$(git rev-parse --abbrev-ref HEAD)"
if [ "$BRANCH" != main ]; then
  if [ "$DRY_RUN" = 1 ]; then
    echo "⚠ 当前分支 ${BRANCH}，部署只允许从 main 进行；功能分支请先合并（dry-run 仅预演，继续）"
  else
    echo "✗ 当前分支 ${BRANCH}，部署只允许从 main 进行；功能分支请先合并"; exit 1
  fi
fi

# ─── 1. GitHub 轨 ───
if [ "$SERVER_ONLY" = 1 ]; then
  echo "--server-only：跳过 git"
elif [ "$DRY_RUN" = 1 ]; then
  step "git（dry-run：校验待提交变更与待推送区间，不 commit/push）"
  git status --short
  "$STAGING_GUARD" --worktree
  if git rev-parse --verify origin/main >/dev/null 2>&1; then
    "$STAGING_GUARD" --range origin/main..HEAD
  fi
  "$GITLEAKS" git --pre-commit --redact --no-banner || { echo "gitleaks 发现泄漏（未暂存变更），中止"; exit 1; }
else
  step "暂存区校验 + gitleaks 扫描 + git 提交推送"
  if [ -n "$(git status --porcelain)" ]; then
    "$STAGING_GUARD" --worktree
    git add -A
    if ! "$STAGING_GUARD" --staged; then
      echo "暂存区校验失败，已中止（变更仍在暂存区，请核对或 git reset 后重试）"; exit 1
    fi
    if ! "$GITLEAKS" git --pre-commit --staged --redact --no-banner; then
      echo "gitleaks 发现泄漏，已中止（变更仍在暂存区，请修复或 git reset 后重试）"; exit 1
    fi
    git commit -m "$MSG" | head -2
  else
    echo "无未提交变更（跳过 commit）"
  fi
  if git rev-parse --verify origin/main >/dev/null 2>&1; then
    "$STAGING_GUARD" --range origin/main..HEAD
  fi
  git push origin main
fi

# ─── 2. 服务器轨：rsync 源码（--delete 沿用旧脚本） ───
step "rsync → ${HOST} (Tailscale):${REMOTE_DIR}/src/"
RSYNC_FLAGS="-az"; [ "$DRY_RUN" = 1 ] && RSYNC_FLAGS="-azn --itemize-changes"
rsync $RSYNC_FLAGS --delete -e "${SSH_OPTS}" \
  --exclude '.git' --exclude 'target' --exclude '.litmus/local' --exclude '.thirdc' \
  --exclude 'server-kb' --exclude '.deploy-ssh' \
  --exclude 'desktop/gen' --exclude '.v2c' --exclude '.video_agent' \
  --exclude '.DS_Store' --exclude '.mimosa' \
  --exclude '*.keystore' --exclude 'desktop/android-signing.properties' \
  --exclude '.gradle-mobile' --exclude '.venv*' --exclude '_cowork' --exclude 'node_modules' --exclude '/kb' \
  --exclude '/ops' \
  ./ "${USER_}@${HOST}:${REMOTE_DIR}/src/"

# ops/ → ${OPS_DIR}/ (outside web root, --update, no delete). Skips when ops/ is empty.
if [ -d ops ] && [ -n "$(ls -A ops 2>/dev/null)" ]; then
  step "rsync ops/ → ${HOST}:${OPS_DIR}/"
  rsync $RSYNC_FLAGS --update -e "${SSH_OPTS}" --exclude '.DS_Store' \
    --rsync-path="sudo mkdir -p ${OPS_DIR} && sudo chown ${USER_} ${OPS_DIR} && rsync" \
    ./ops/ "${USER_}@${HOST}:${OPS_DIR}/"
fi

if [ "$DRY_RUN" = 1 ]; then
  echo "dry-run 完成：未上传二进制、未重启"; exit 0
fi

# ─── 3. 二进制：本机已有 / CI 产物 / 保持不动 ───
if [ -n "$PREBUILT" ]; then
  [ -f "$PREBUILT" ] || { echo "✗ 找不到二进制：$PREBUILT"; exit 1; }
  step "上传预编译 musl 二进制 → ${HOST}"
  scp -q -i ${SSH_KEY} -P ${SSH_PORT} -o StrictHostKeyChecking=accept-new "$PREBUILT" "${USER_}@${HOST}:/tmp/litmus.new"
  $SSH_CMD "chmod +x /tmp/litmus.new && /tmp/litmus.new --version && sudo cp -f ${REMOTE_DIR}/bin/litmus ${REMOTE_DIR}/bin/litmus.bak-\$(date +%Y%m%d-%H%M) && sudo mv -f /tmp/litmus.new ${REMOTE_DIR}/bin/litmus"
elif [ "$FETCH_CI" = 1 ]; then
  step "从 GitHub Actions 下载 musl 产物 → ${HOST}"
  RUN_ID="$(gh run list --repo ${REPO_SLUG} --workflow server.yml --status success --limit 1 --json databaseId --jq '.[0].databaseId')"
  [ -n "$RUN_ID" ] || { echo "✗ 找不到成功的 server.yml run"; exit 1; }
  ART_ID="$(gh api repos/${REPO_SLUG}/actions/runs/${RUN_ID}/artifacts --jq '.artifacts[] | select(.name=="litmus-linux-x86_64-musl") | .id')"
  [ -n "$ART_ID" ] || { echo "✗ run ${RUN_ID} 里没有 litmus-linux-x86_64-musl 产物"; exit 1; }
  WORK="$(mktemp -d /tmp/litmus-deploy.XXXXXX)"; trap 'rm -rf "$WORK"' EXIT
  gh api repos/${REPO_SLUG}/actions/artifacts/${ART_ID}/zip > "$WORK/artifact.zip"
  (cd "$WORK" && unzip -oq artifact.zip && tar xzf litmus-linux-x86_64-musl.tar.gz)
  step "上传 musl 二进制 → ${HOST}"
  scp -q -i ${SSH_KEY} -P ${SSH_PORT} -o StrictHostKeyChecking=accept-new "$WORK/litmus" "${USER_}@${HOST}:/tmp/litmus.new"
  $SSH_CMD "chmod +x /tmp/litmus.new && /tmp/litmus.new --version && sudo cp -f ${REMOTE_DIR}/bin/litmus ${REMOTE_DIR}/bin/litmus.bak-\$(date +%Y%m%d-%H%M) && sudo mv -f /tmp/litmus.new ${REMOTE_DIR}/bin/litmus"
elif [ -n "$SKIP_BIN" ]; then
  echo "skip-bin：保留 NAS 现有二进制"
fi

# ─── 4. 重启（agent 有 NOPASSWD sudo） ───
step "安装 unit + 重启 litmus"
$SSH_CMD "sudo cp ${REMOTE_DIR}/src/deploy/litmus.service /etc/systemd/system/litmus.service && sudo systemctl daemon-reload && sudo systemctl enable litmus && sudo systemctl restart litmus && sleep 2 && systemctl is-active litmus && curl -sf -o /dev/null http://127.0.0.1:7700/ && echo local-ok"
echo "Litmus: https://nownexts.com/litmus/  (NAS via cloudflared → 127.0.0.1:18080 → 127.0.0.1:7700)"
