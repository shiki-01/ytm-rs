#!/usr/bin/env bash
# 本家 (grapedjuice/ytm-rs) の最新の安定版を、同期用ブランチ sync/vX.Y.Z に merge する。
#
#   scripts/sync-upstream.sh            # 最新の安定版
#   scripts/sync-upstream.sh v0.4.1     # 版を指定
#   scripts/sync-upstream.sh --check    # 未取り込みの最新の安定版を表示するだけ（無ければ何も出さない）
#
# - 作業ツリーに未コミットの変更があれば中止する。
# - 本家のタグはフォークのタグと混ざらないよう refs/upstream-tags/ に取得する
#   （refs/tags/ に入れないので、git push --tags でフォークに送られず、release workflow も起動しない）。
# - 安定版は vX.Y.Z のみ。nightly と v2.0.x は除く。
# - rebase と force push はしない。コンフリクトは自動で解決せず、ファイルを表示して止まる。
# - merge 後に cargo test を実行する。push とタグ作成はしない。
set -euo pipefail

UPSTREAM_URL=https://github.com/grapedjuice/ytm-rs
TAG_NS=refs/upstream-tags

cd "$(git rev-parse --show-toplevel)"

check=false
if [ "${1:-}" = --check ]; then
    check=true
    shift
fi

if ! $check && [ -n "$(git status --porcelain)" ]; then
    echo "未コミットの変更があります。commit か stash をしてから実行してください。" >&2
    git status --short >&2
    exit 1
fi

# 履歴が浅いと、取り込み済みかどうかを判定できない。
if [ "$(git rev-parse --is-shallow-repository)" = true ]; then
    echo "履歴が浅い clone です。git fetch --unshallow origin を実行してから使ってください。" >&2
    exit 1
fi

# upstream が無ければ追加する。タグは自動では取得しない（フォークの refs/tags/ を汚さないため）。
if ! git remote get-url upstream >/dev/null 2>&1; then
    git remote add upstream "$UPSTREAM_URL"
fi
git config remote.upstream.tagOpt --no-tags
git fetch --quiet --no-tags upstream "+refs/heads/main:refs/remotes/upstream/main" "+refs/tags/*:$TAG_NS/*" >&2

# 本家の安定版タグ (vX.Y.Z) を新しい順に。v2.0.x は 0.3.4 と 0.4.0 の間の冗談の版なので除く。
stable_tags() {
    git for-each-ref --format='%(refname:strip=2)' "$TAG_NS/" |
        grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | grep -v '^v2\.0\.' | sort -V -r
}

tag=${1:-$(stable_tags | head -n 1)}
[ -n "$tag" ] || { echo "本家の安定版タグが見つかりません。" >&2; exit 1; }
if ! stable_tags | grep -qx "$tag"; then
    echo "$tag は本家の安定版タグ (vX.Y.Z、v2.0.x を除く) ではありません。" >&2
    exit 1
fi
commit=$(git rev-parse "$TAG_NS/$tag^{commit}")

if git merge-base --is-ancestor "$commit" HEAD; then
    echo "$tag は取り込み済みです。" >&2
    exit 0
fi
if $check; then
    echo "$tag"
    exit 0
fi

branch="sync/$tag"
if git rev-parse -q --verify "refs/heads/$branch" >/dev/null; then
    echo "ブランチ $branch が既にあります。続きの作業はそのブランチで行ってください。" >&2
    exit 1
fi

base=$(git rev-parse --abbrev-ref HEAD)
echo "本家 $tag ($commit) を $base から作った $branch に merge します。"
git switch -c "$branch"
if ! git merge --no-ff --no-edit -m "Merge upstream $tag" "$commit"; then
    echo >&2
    echo "コンフリクトがあります。次のファイルを手で解決してください:" >&2
    git diff --name-only --diff-filter=U >&2
    echo >&2
    echo "解決後: git add <file> && git commit（中止するなら git merge --abort）" >&2
    echo "その後: cargo test --locked" >&2
    exit 1
fi

echo "merge しました。cargo test を実行します。"
if ! cargo test --locked; then
    echo "cargo test が失敗しました。$branch で修正してください。" >&2
    exit 1
fi

echo
echo "完了: $branch に本家 $tag を取り込みました（push とタグ作成はしていません）。"
echo "次の手順は FORK.md の「本家の取り込みからリリース公開まで」を参照してください。"
