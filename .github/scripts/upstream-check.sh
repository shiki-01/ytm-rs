#!/usr/bin/env bash
# upstream.yml の check job 用。本家 (grapedjuice/ytm-rs) の安定版タグを sync/vX.Y.Z に
# merge し、結果を $GITHUB_OUTPUT に書く。コンフリクトのときは $GITHUB_STEP_SUMMARY に詳細を
# 出し、issue 作成を試みる（GH_TOKEN/GH_REPO が要る）。
#
#   bash .github/scripts/upstream-check.sh            # 最新の未取り込み安定版
#   bash .github/scripts/upstream-check.sh v0.4.1     # 版を指定 (workflow_dispatch の inputs.tag)
#
# 実行前に origin/main を fetch-depth: 0 で checkout 済みであること。
#
# 出力 ($GITHUB_OUTPUT):
#   status=noop                                  未取り込みの安定版が無い（指定した版も含めて取り込み済み）
#   status=merged tag=.. branch=.. sha=..        merge・push 成功。sync/<tag> に反映済み
#   status=already_open tag=.. branch=..         同じ (origin/main, 本家タグ) の組み合わせを含む
#                                                 sync/<tag> が既にリモートにある (schedule のみ)
#   status=conflict tag=..                       コンフリクトで中止
#
# merge 自体が成功しても、push に失敗した場合は status=merged を出力せずに失敗終了する
# （.github/workflows/ を本家が変更していて GITHUB_TOKEN の workflows 権限が無いときなど）。
#
# FORCE_RETRY=true (workflow_dispatch) なら already_open の重複チェックをしない。
# GH_TOKEN/GH_REPO があれば、コンフリクト時に issue 作成を試みる。issue が作成できた
# （または重複で不要だった）ときだけ正常終了し、作成に失敗したときはこのスクリプトも
# 失敗終了する（schedule 実行が毎回赤くならないように、かつ未解決が分かるように）。
set -euo pipefail

UPSTREAM_URL=https://github.com/grapedjuice/ytm-rs
TAG_NS=refs/upstream-tags

cd "$(git rev-parse --show-toplevel)"
out=${GITHUB_OUTPUT:-/dev/stdout}
summary=${GITHUB_STEP_SUMMARY:-/dev/null}
force_retry=${FORCE_RETRY:-false}

git config user.email "actions@github.com" >/dev/null
git config user.name "github-actions[bot]" >/dev/null

if ! git remote get-url upstream >/dev/null 2>&1; then
  git remote add upstream "$UPSTREAM_URL"
fi
git config remote.upstream.tagOpt --no-tags
if ! git fetch --quiet --no-tags upstream "+refs/tags/*:$TAG_NS/*" >&2; then
  echo "本家の fetch に失敗しました。" >&2
  echo "status=noop" >> "$out"
  exit 1
fi

stable_tags() {
  git for-each-ref --format='%(refname:strip=2)' "$TAG_NS/" |
    grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | grep -v '^v2\.0\.' | sort -V -r
}

# stable_tags は grep の no-match で非 0 を返しうる。pipefail + 直後の grep -q の早期終了が
# upstream の producer に SIGPIPE を送る可能性もあるので、一度変数に取り込んでから使う。
tags=$(stable_tags || true)

tag=${1:-}
if [ -z "$tag" ]; then
  tag=$(printf '%s\n' "$tags" | head -n 1)
fi
if [ -z "$tag" ]; then
  echo "本家の安定版タグが見つかりません。"
  echo "status=noop" >> "$out"
  exit 0
fi
if ! grep -qxF "$tag" <<< "$tags"; then
  echo "$tag は本家の安定版タグ (vX.Y.Z、v2.0.x を除く) ではありません。" >&2
  echo "status=noop" >> "$out"
  exit 1
fi

commit=$(git rev-parse "$TAG_NS/$tag^{commit}")
main_sha=$(git rev-parse origin/main)

if git merge-base --is-ancestor "$commit" origin/main; then
  echo "$tag は取り込み済みです。"
  echo "status=noop" >> "$out"
  exit 0
fi

branch="sync/$tag"
git branch -D "$branch" >/dev/null 2>&1 || true
git switch -c "$branch" origin/main >/dev/null

if ! git merge --no-ff --no-edit -m "Merge upstream $tag" "$commit" >/tmp/upstream-merge.log 2>&1; then
  conflicts=$(git diff --name-only --diff-filter=U)
  git merge --abort >/dev/null 2>&1 || true

  echo "tag=$tag" >> "$out"
  echo "status=conflict" >> "$out"
  {
    echo "### 本家 $tag の取り込みでコンフリクト"
    echo
    echo "本家リリース: https://github.com/grapedjuice/ytm-rs/releases/tag/$tag"
    echo
    echo "コンフリクトしたファイル:"
    echo
    echo '```'
    echo "$conflicts"
    echo '```'
    echo
    echo "手元で解決する場合 (FORK.md の「本家の取り込みからリリース公開まで」を参照):"
    echo
    echo '```sh'
    echo "scripts/sync-upstream.sh $tag"
    echo '```'
  } >> "$summary"
  echo "コンフリクトしたファイル:" >&2
  echo "$conflicts" >&2

  issue_status=0
  if command -v gh >/dev/null 2>&1 && [ -n "${GH_TOKEN:-}" ]; then
    title="本家 $tag の取り込みでコンフリクト"
    if gh issue list --state all --limit 1000 --json title --jq '.[].title' 2>/dev/null | grep -qxF "$title"; then
      echo "「$title」の issue は作成済みです。"
    else
      body_file=$(mktemp)
      {
        echo "本家 [$tag](https://github.com/grapedjuice/ytm-rs/releases/tag/$tag) の取り込みでコンフリクトしました。"
        echo
        echo "コンフリクトしたファイル:"
        echo
        echo '```'
        echo "$conflicts"
        echo '```'
        echo
        echo "手元で解決する場合:"
        echo
        echo '```sh'
        echo "scripts/sync-upstream.sh $tag"
        echo '```'
      } > "$body_file"
      if ! gh issue create --title "$title" --body-file "$body_file"; then
        echo "issue の作成に失敗しました（Issues が無効など）。$GITHUB_STEP_SUMMARY を確認してください。" >&2
        issue_status=1
      fi
      rm -f "$body_file"
    fi
  else
    echo "GH_TOKEN が無いため issue を作成できません。" >&2
    issue_status=1
  fi
  exit $issue_status
fi

sha=$(git rev-parse HEAD)

# 同じ (origin/main, 本家タグ) の組み合わせを含む sync/$tag が既にリモートにあれば、強制 push
# で上書きしない。remote_sha が main_sha と commit の両方を祖先に持てば、人が追加の修正
# コミットを積んでいても (remote_sha != 今回の merge commit sha でも) 対象は同じなので、
# schedule の重複実行とみなしてスキップする。
git fetch --quiet origin "+refs/heads/$branch:refs/remotes/origin/$branch" 2>/dev/null || true
if [ "$force_retry" != true ] && git rev-parse -q --verify "refs/remotes/origin/$branch" >/dev/null; then
  remote_sha=$(git rev-parse "refs/remotes/origin/$branch")
  if git merge-base --is-ancestor "$main_sha" "$remote_sha" && git merge-base --is-ancestor "$commit" "$remote_sha"; then
    echo "$branch は同じ組み合わせ (origin/main=$main_sha, $tag=$commit) を含んでおり既に開いています（人の修正コミットを保護するため上書きしません）。"
    echo "tag=$tag" >> "$out"
    echo "branch=$branch" >> "$out"
    echo "status=already_open" >> "$out"
    exit 0
  fi
fi

if ! git push --force origin "HEAD:refs/heads/$branch" 2>/tmp/upstream-push.log; then
  push_err=$(cat /tmp/upstream-push.log)
  echo "$push_err" >&2
  changed=$(git diff --name-only "$main_sha" HEAD || true)
  {
    echo "### $branch への push に失敗しました"
    echo
    echo '```'
    echo "$push_err"
    echo '```'
    if grep -q '^\.github/workflows/' <<< "$changed"; then
      echo
      echo "本家が \`.github/workflows/\` を変更しています。既定の \`GITHUB_TOKEN\` は workflow ファイルを"
      echo "含む push を許可されていないことがあります（GitHub Actions の仕様）。手元で取り込んでください。"
      echo
      echo '```sh'
      echo "scripts/sync-upstream.sh $tag"
      echo '```'
    fi
  } >> "$summary"
  exit 1
fi

echo "tag=$tag" >> "$out"
echo "branch=$branch" >> "$out"
echo "sha=$sha" >> "$out"
echo "status=merged" >> "$out"
