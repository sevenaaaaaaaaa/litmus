#!/usr/bin/env bash
# Litmus 暂存区 / 待推送文件校验防线（由 deploy/deploy.sh 在 commit 与 push 前调用）。
# 防止 .mimosa/ 等工具本地产物、笔记/密钥、ops/、大二进制误上公开 GitHub 仓库。
#
# 用法：
#   ./deploy/check-staging.sh --worktree              # 校验 git add -A 将吸纳的全部变更（含未跟踪文件）
#   ./deploy/check-staging.sh --staged                # 校验当前暂存区（git diff --cached）
#   ./deploy/check-staging.sh --range <A..B>          # 校验待推送提交区间（如 origin/main..HEAD）
#
# 可调阈值（环境变量）：
#   DEPLOY_MAX_FILE_BYTES   单文件字节上限（默认 2097152 = 2 MiB）
#   DEPLOY_MAX_UNTRACKED    --worktree 未跟踪文件数量上限（默认 20）
set -euo pipefail

MODE=""
RANGE=""
while [ $# -gt 0 ]; do
  case "$1" in
    --worktree) MODE="worktree" ;;
    --staged) MODE="staged" ;;
    --range) shift; MODE="range"; RANGE="${1:?--range 需要提交区间，例如 origin/main..HEAD}" ;;
    -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
    *) echo "✗ 未知参数：$1（用法见 --help）" >&2; exit 2 ;;
  esac
  shift
done
if [ -z "$MODE" ]; then
  echo "✗ 必须指定模式：--worktree / --staged / --range <A..B>" >&2
  exit 2
fi

MAX_FILE_BYTES="${DEPLOY_MAX_FILE_BYTES:-2097152}"
MAX_UNTRACKED="${DEPLOY_MAX_UNTRACKED:-20}"
RANGE_END="${RANGE##*..}"
[ -n "$RANGE_END" ] || RANGE_END="HEAD"

VIOLATIONS=0
SHOWN=0
MAX_SHOW=30
UNTRACKED_COUNT=0
UNTRACKED_SAMPLE=""

report_violation() {
  VIOLATIONS=$((VIOLATIONS + 1))
  if [ "$SHOWN" -lt "$MAX_SHOW" ]; then
    printf "  ✗ %s\n" "$1" >&2
    SHOWN=$((SHOWN + 1))
  fi
}

file_size() {
  local p="$1"
  if [ "$MODE" = "staged" ]; then
    git cat-file -s ":$p" 2>/dev/null || echo 0
  elif [ "$MODE" = "range" ]; then
    git cat-file -s "${RANGE_END}:$p" 2>/dev/null || echo 0
  elif [ -f "$p" ] && [ ! -L "$p" ]; then
    stat -f '%z' "$p" 2>/dev/null || stat -c '%s' "$p" 2>/dev/null || echo 0
  else
    echo 0
  fi
}

check_path() {
  local p="$1"
  p="${p#./}"
  [ -n "$p" ] || return 0

  local lp
  lp="$(printf '%s' "$p" | tr '[:upper:]' '[:lower:]')"
  local base="${lp##*/}"

  # 1. 硬禁路径（笔记、本地库、ops/、密钥、签名、本地大包）—— 绝不入公开 GitHub
  case "$lp" in
    ops|ops/*)
      report_violation "禁止入库（使用工具产物仅留 ops/ 同步到 NAS）：$p"; return 0 ;;
    kb|kb/*|server-kb|server-kb/*|notes|notes/*)
      report_violation "禁止入库（真实笔记/知识库绝不进 GitHub）：$p"; return 0 ;;
    .litmus/local/*|*/.litmus/local/*)
      report_violation "禁止入库（.litmus/local 设备私有状态）：$p"; return 0 ;;
    .deploy-ssh|.deploy-ssh/*|deploy/.ssh_key|desktop/android-signing.properties)
      report_violation "禁止入库（部署密钥/签名口令）：$p"; return 0 ;;
    target/*|node_modules/*|*/node_modules/*|_cowork/*|sim-verify/*|dist/*)
      report_violation "禁止入库（构建/本地临时目录）：$p"; return 0 ;;
  esac

  case "$base" in
    machine.toml|remote-token|secrets*.json)
      report_violation "禁止入库（设备密钥/登录令牌/凭证文件）：$p"; return 0 ;;
    *.keystore|*.jks|*.pem|*.key|*.p12|*.pfx)
      report_violation "禁止入库（密钥/证书文件）：$p"; return 0 ;;
    .env.example)
      ;;
    .env|.env.*)
      report_violation "禁止入库（环境变量/密钥文件）：$p"; return 0 ;;
    *.ipa|*.dmg|*.apk|*.aab|*.xpi|*.db|*.sqlite|*.sqlite3)
      report_violation "禁止入库（安装包或数据库文件）：$p"; return 0 ;;
    .ds_store)
      report_violation "禁止入库（系统元数据）：$p"; return 0 ;;
  esac

  # 2. 顶层白名单（防 .mimosa/ 等未忽略工具目录或陌生顶层目录被 git add -A 误吞）
  if [ "${p#*/}" != "$p" ]; then
    local top="${p%%/*}"
    case "$top" in
      .cargo|.cursor|.github|cli|deploy|desktop|docs|examples|extension|extension-firefox|kernel|mcp|packaging|scripts|server|third_party)
        ;;
      .*)
        report_violation "未知顶层隐藏目录（疑似工具本地状态，请加入 .gitignore）：$p"; return 0 ;;
      *)
        report_violation "未登记的顶层目录（若非源码请移至 ops/ 或加入 .gitignore；若为新模块请登记到 deploy/check-staging.sh）：$p"; return 0 ;;
    esac
  else
    case "$p" in
      .android-env.sh|.env.example|.gitignore|CHANGELOG.md|CLAUDE.md|Cargo.lock|Cargo.toml|Dockerfile|LICENSE|README.md|docker-compose.yml)
        ;;
      .*)
        report_violation "未知顶层隐藏文件（疑似本地状态，请加入 .gitignore）：$p"; return 0 ;;
      *)
        report_violation "未登记的顶层文件（使用产物请移至 ops/；若为项目根文件请登记到 deploy/check-staging.sh）：$p"; return 0 ;;
    esac
  fi

  # 3. 单文件体积上限（防误把二进制/录像/导出包推上 GitHub）
  local sz
  sz="$(file_size "$p")"
  if [ "$sz" -gt "$MAX_FILE_BYTES" ]; then
    report_violation "单文件超过上限（${sz} > ${MAX_FILE_BYTES} 字节，确认需入库可设 DEPLOY_MAX_FILE_BYTES）：$p"
  fi
}

case "$MODE" in
  worktree)
    while IFS= read -r -d '' entry; do
      [ -n "$entry" ] || continue
      xy="${entry:0:2}"
      path="${entry:3}"
      # 重命名/复制在 -z 下紧跟一条旧路径，消费掉避免误解析
      case "$xy" in
        *R*|*C*) IFS= read -r -d '' _old_path || true ;;
      esac
      # 删除操作不引入内容到 GitHub，放行（允许删掉曾误提交的坏文件）
      case "$xy" in
        'D '|*'D') continue ;;
      esac
      if [ "$xy" = '??' ]; then
        UNTRACKED_COUNT=$((UNTRACKED_COUNT + 1))
        if [ "$UNTRACKED_COUNT" -le 8 ]; then
          UNTRACKED_SAMPLE="${UNTRACKED_SAMPLE}${UNTRACKED_SAMPLE:+, }${path}"
        fi
      fi
      check_path "$path"
    done < <(git -c core.quotePath=false status --porcelain=v1 -uall -z)

    if [ "$UNTRACKED_COUNT" -gt "$MAX_UNTRACKED" ]; then
      report_violation "未跟踪新文件过多（${UNTRACKED_COUNT} > ${MAX_UNTRACKED} 个，示例：${UNTRACKED_SAMPLE}…）；疑似工具批量落盘，请核对后手动 git add/commit，或设置 DEPLOY_MAX_UNTRACKED"
    fi
    ;;

  staged)
    while IFS= read -r -d '' path; do
      [ -n "$path" ] || continue
      check_path "$path"
    done < <(git -c core.quotePath=false diff --cached --name-only --diff-filter=ACMR -z)
    ;;

  range)
    while IFS= read -r -d '' path; do
      [ -n "$path" ] || continue
      check_path "$path"
    done < <(git -c core.quotePath=false diff --name-only --diff-filter=ACMR -z "$RANGE")
    ;;
esac

if [ "$VIOLATIONS" -gt 0 ]; then
  if [ "$VIOLATIONS" -gt "$SHOWN" ]; then
    echo "  … 另有 $((VIOLATIONS - SHOWN)) 条违规未展开" >&2
  fi
  echo "✗ 暂存区校验未通过（${MODE} 模式共 ${VIOLATIONS} 项拦截），已中止" >&2
  exit 1
fi
