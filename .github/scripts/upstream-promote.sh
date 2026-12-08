#!/usr/bin/env bash
# upstream.yml の promote job 用。CI 検証を通った sync/$SYNC_TAG を origin/main に
# fast-forward で昇格し、フォークのリリースタグ v<Cargo.toml の版>.<連番> を作って push する。
#
#   SYNC_TAG=v0.4.1 SHA=<merge commit sha> DRY_RUN=false bash .github/scripts/upstream-promote.sh
#
# 実行前に、$SHA を fetch-depth: 0 で checkout 済みであること。
#
# 出力 ($GITHUB_OUTPUT): release_tag=v<版>.<連番>、release_sha=$SHA
# dry-run か、main が並行で進んでいて昇格を見送ったとき、あるいは main・タグいずれかの
# push に失敗したときは release_tag を出力しない（main push 成功 → タグ作成 → タグ push の
# 両方が成功したあとにだけ release_tag/release_sha を出力し、sync ブランチを削除する）。
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
out=${GITHUB_OUTPUT:-/dev/stdout}
summary=${GITHUB_STEP_SUMMARY:-/dev/null}

sync_tag=${SYNC_TAG:?SYNC_TAG が未設定です}
sha=${SHA:?SHA が未設定です}
branch="sync/$sync_tag"
dry_run=${DRY_RUN:-false}

git config user.email "actions@github.com" >/dev/null
git config user.name "github-actions[bot]" >/dev/null

next_fork_tag() {
  local cargo_ver=$1 esc n
  esc=${cargo_ver//./\\.}
  # 初回リリース（既存タグ 0 件）では grep が非 0 を返す。pipefail 下でも落ちないよう || true。
  n=$(git tag -l "v$cargo_ver.*" | grep -E "^v${esc}\.[0-9]+$" | sed -E 's/.*\.([0-9]+)$/\1/' | sort -n | tail -1 || true)
  n=$((${n:-0} + 1))
  echo "v$cargo_ver.$n"
}

cargo_ver=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2 || true)
if [ -z "$cargo_ver" ]; then
  echo "Cargo.toml から version を読み取れませんでした。" >&2
  echo "release_tag=" >> "$out"
  exit 1
fi

if [ "$dry_run" = true ]; then
  would_be=$(next_fork_tag "$cargo_ver")
  git push origin --delete "$branch" >/dev/null 2>&1 || true
  {
    echo "### Dry run: 本家 $sync_tag の取り込みを検証しました"
    echo
    echo "Tests / iOS build は通過しました。想定されるフォークのリリースタグ: \`$would_be\`"
    echo
    echo "main への昇格、タグ作成、リリース公開は行っていません。"
  } >> "$summary"
  echo "release_tag=" >> "$out"
  exit 0
fi

git fetch --quiet --tags origin main
main_sha=$(git rev-parse origin/main)

if ! git merge-base --is-ancestor "$main_sha" "$sha"; then
  pr_status=0
  title="Merge upstream $sync_tag"
  body="本家 $sync_tag の取り込み ($sha) は Tests / iOS build を通過しましたが、main が並行で進んでいたため自動昇格を見送りました。レビューして手元で merge してください。"
  if command -v gh >/dev/null 2>&1 && [ -n "${GH_TOKEN:-}" ]; then
    existing=$(gh pr list --head "$branch" --base main --state open --json number --jq '.[0].number // ""' 2>/dev/null || true)
    if [ -n "$existing" ]; then
      gh pr edit "$existing" --body "$body" >/dev/null 2>&1 || pr_status=1
    else
      gh pr create --head "$branch" --base main --draft --title "$title" --body "$body" >/dev/null 2>&1 || pr_status=1
    fi
  else
    pr_status=1
  fi
  {
    echo "### main が並行で進んでいたため、昇格を中止しました"
    echo
    echo "sync/$sync_tag ($sha) のベースが現在の origin/main ($main_sha) より古くなっています。"
    if [ "$pr_status" = 0 ]; then
      echo "ドラフト pull request ($branch -> main) を作成または更新しました。"
    else
      echo "ドラフト pull request の作成に失敗しました。手元で $branch を main にレビュー・merge してください。"
    fi
    echo
    echo "次回の定期実行で、新しい main をベースに取り込みをやり直します。"
  } >> "$summary"
  echo "release_tag=" >> "$out"
  exit 0
fi

iss_ver=$(grep -m1 '#define AppVersion' installer/ytm-rs.iss | cut -d'"' -f2 || true)
if [ -z "$iss_ver" ]; then
  {
    echo "### installer/ytm-rs.iss から AppVersion を読み取れませんでした"
    echo
    echo "手元で確認し、$branch から main への pull request を作成してください。"
  } >> "$summary"
  echo "release_tag=" >> "$out"
  exit 1
fi
if [ "$cargo_ver" != "$iss_ver" ]; then
  {
    echo "### Cargo.toml と installer/ytm-rs.iss の版が一致しません"
    echo
    echo "Cargo.toml: \`$cargo_ver\`, installer/ytm-rs.iss: \`$iss_ver\`"
    echo
    echo "手元で修正し、$branch から main への pull request を作成してください。"
  } >> "$summary"
  echo "release_tag=" >> "$out"
  exit 1
fi

release_tag=$(next_fork_tag "$cargo_ver")

git push origin "$sha:refs/heads/main"
git tag "$release_tag" "$sha"
git push origin "refs/tags/$release_tag"
# ここまで main と新タグの push が両方成功したあとだけ、sync ブランチを消して結果を出力する。
git push origin --delete "$branch" || true

echo "release_tag=$release_tag" >> "$out"
echo "release_sha=$sha" >> "$out"
{
  echo "### 本家 $sync_tag を main に取り込み、$release_tag を公開します"
  echo
  echo "main: $sha"
} >> "$summary"
