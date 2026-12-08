#!/usr/bin/env bash
# upstream.yml の notify-ci-failure job 用。sync/$BRANCH -> main のドラフト pull request を
# 作成または更新する。このジョブは「CI が失敗した」ことそのものを知らせるためのものなので、
# pull request の作成に失敗しても常に失敗終了する（Actions の失敗通知で気付けるように）。
#
#   TAG=v0.4.1 BRANCH=sync/v0.4.1 TESTS_RESULT=failure IOS_BUILD_RESULT=success \
#     RUN_URL=https://github.com/.../actions/runs/123 bash .github/scripts/upstream-notify-ci-failure.sh
set -uo pipefail

summary=${GITHUB_STEP_SUMMARY:-/dev/null}

tag=${TAG:?TAG が未設定です}
branch=${BRANCH:?BRANCH が未設定です}
tests_result=${TESTS_RESULT:-unknown}
ios_build_result=${IOS_BUILD_RESULT:-unknown}
run_url=${RUN_URL:-}

title="Merge upstream $tag"
body=$(cat <<EOF
本家 $tag の取り込み ($branch) の CI 検証に失敗しました。

- Tests: $tests_result
- iOS build: $ios_build_result

Run: $run_url

修正してこのブランチにコミットするか、手元で本家の取り込みをやり直してください (FORK.md の「本家の取り込みからリリース公開まで」を参照)。main への昇格とリリース公開は行っていません。
EOF
)

{
  echo "### 本家 $tag の取り込みで CI が失敗しました"
  echo
  echo "- Tests: $tests_result"
  echo "- iOS build: $ios_build_result"
  echo "- Run: $run_url"
} >> "$summary"

pr_status=0
if command -v gh >/dev/null 2>&1 && [ -n "${GH_TOKEN:-}" ]; then
  existing=$(gh pr list --head "$branch" --base main --state open --json number --jq '.[0].number // ""' 2>/dev/null || true)
  if [ -n "$existing" ]; then
    if gh pr edit "$existing" --body "$body"; then
      echo "pull request #$existing を更新しました。" >> "$summary"
    else
      pr_status=1
    fi
  else
    if gh pr create --head "$branch" --base main --draft --title "$title" --body "$body"; then
      echo "ドラフト pull request ($branch -> main) を作成しました。" >> "$summary"
    else
      pr_status=1
    fi
  fi
else
  pr_status=1
fi

if [ "$pr_status" != 0 ]; then
  {
    echo
    echo "pull request の作成/更新に失敗しました（Actions からの PR 作成が無効など）。"
    echo "手元で $branch を確認し、必要なら pull request を作成してください。"
  } >> "$summary"
fi

# CI 失敗という事実を Actions の失敗通知で知らせるため、PR の成否に関わらず失敗終了する。
exit 1
