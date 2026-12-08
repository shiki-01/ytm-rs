# フォーク版 (shiki-01/ytm-rs) について

このリポジトリは [grapedjuice/ytm-rs](https://github.com/grapedjuice/ytm-rs)（以下「本家」）のフォークです。本家の変更を定期的に取り込みつつ、次の点だけを変えています。差分は小さく保ち、本家の取り込みで衝突しにくくしています。

## 本家との差分

| 内容 | ファイル |
| --- | --- |
| 自作の歌詞を読み込む取得元 LyricSlide（`<data dir>/lyricslide/*.json`） | `src/lyrics.rs`、`src/backend.rs`、`src/ui/lyric_prefs.rs`、`src/downloads.rs`、`src/cache.rs`（テストのみ） |
| 自動更新の参照先をフォークのリリースに変更 | `src/update.rs`（`ALL_RELEASES`、`BY_TAG`、`RELEASES` とテスト）、`linux/install.sh`（`repo=`） |
| リリースのタグを `v<本家の版>.<フォークの連番>` にし、nightly を無効化 | `.github/workflows/release.yml`、`.github/scripts/nightly-version.sh`、`.github/scripts/nightly-version.test.sh` |
| 本家の取り込みから Desktop・iOS (TestFlight) の自動公開まで | `scripts/sync-upstream.sh`、`.github/workflows/upstream.yml`、`.github/scripts/upstream-*.sh`、`.github/workflows/tests.yml`・`ios-build.yml`・`release.yml`・`ios-testflight.yml` の `workflow_call` |
| この文書 | `FORK.md` |

外部ツールの取得先（`src/ytdlp.rs` など）、ライセンス表記、本家へのクレジット（README、`Cargo.toml` の `repository`、インストーラーの発行者、LRCLib に送る User-Agent など）、Jam やサイトの URL は本家のままです。README のインストール手順（`curl … grapedjuice/ytm-rs/main/linux/install.sh`）も本家のままなので、フォーク版を入れるときは下の「移行」の手順を使ってください。

### LyricSlide の歌詞

[LyricSlide](https://github.com/shiki-01/lyricslide) がエクスポートした JSON（1曲のオブジェクト、またはその配列）を次のフォルダに置くと、歌詞の取得元の先頭に「LyricSlide」として表示されます。曲の照合は `videoId` の完全一致だけで行います。ファイルは曲を再生するたびに読み直すので、編集した内容は次にその曲を再生したときに反映されます。

| 環境 | フォルダ |
| --- | --- |
| Windows（インストーラー版） | `%APPDATA%\ytm-rs\data\lyricslide\` |
| macOS（ディスクイメージ版） | `~/Library/Application Support/ytm-rs/lyricslide/` |
| Linux（install.sh、.deb、Arch、AppImage） | `$XDG_DATA_HOME/ytm-rs/lyricslide/`（未設定なら `~/.local/share/ytm-rs/lyricslide/`） |
| ポータブル版 | 実行ファイルの隣（macOS はアプリの隣）の `data/lyricslide/` |
| `YTM_DATA_DIR` を指定した場合 | `$YTM_DATA_DIR/lyricslide/` |

Settings › Storage のキャッシュ削除では、このフォルダは消えません。ダウンロードした曲の保存歌詞（`lyrics/`）やファイルの歌詞タグにも書き込みません。

### 衝突しやすい箇所

本家がよく変更する箇所に手を入れているため、取り込みのときに次の箇所で衝突が起きやすくなります。

- `src/lyrics.rs`: `Provider` の enum、`Provider::ALL`（要素数を含む）、`key()`、`name()`、`sync()`。本家が取得元を追加したときは、`LyricSlide` を先頭に残したまま本家の追加分を入れる。
- `src/backend.rs`: `lyrics_for`（フォークでは `lyrics_for` が `remote_lyrics_for` と `lyricslide` を呼ぶ形に分けてある）。本家が `lyrics_for` を変えたら、その変更を `remote_lyrics_for` に入れる。
- `src/ui/lyric_prefs.rs`: `Prefs::load` の優先順の補完処理。
- `src/downloads.rs`: `saved_lyrics`、`save_lyrics`。
- `src/update.rs`: 先頭の3つの URL 定数と、テストモジュールの `use super::{…}`。
- `.github/workflows/release.yml`: `on:`、prepare の `NIGHTLY`、Windows の「Check versions match」。
- `.github/scripts/nightly-version.sh`: 先頭の非 nightly の分岐。
- `linux/install.sh`: `repo=` の行。
- `.github/workflows/ios-testflight.yml`: バージョン自動反映の部分（`CFBundleShortVersionString`、`YTM_VERSION`、ビルド番号）。
- `.github/workflows/tests.yml`・`ios-build.yml`: `on:` の `workflow_call` と `concurrency.group`。本家がこれらのトリガーや同時実行の構成を変えたときに衝突しうる。
- `.github/workflows/upstream.yml`、`.github/scripts/upstream-*.sh`: 本家が CI の構成を変えたときに影響しうる。本家が `.github/workflows/` 配下を変更するコミットを含む版は、既定の `GITHUB_TOKEN` に workflow ファイルへの push 権限が無く `Upstream` workflow の自動 push が失敗するため、`$GITHUB_STEP_SUMMARY` の案内に従って手元で取り込む（下の「本家の取り込みからリリース公開まで（自動）」を参照）。

## 版の付け方

- フォークのリリースは `<本家の版>.<フォークの連番>` です。例: 本家 0.4.0 を元にした最初のリリースが `0.4.0.1`、次が `0.4.0.2`、本家 0.4.1 を取り込んだら `0.4.1.1`。
- タグは `v0.4.0.1` の形式です。この形式のタグを push すると `release.yml`（Desktop）と `ios-testflight.yml`（iOS、TestFlight）の両方が起動します。本家の形式のタグ（`v0.4.1`、`v0.4.1-nightly.…`）では両方とも起動しません。
- `Cargo.toml` と `installer/ytm-rs.iss` の版は本家のまま（3桁）にします。4桁の版は workflow が `YTM_VERSION` と成果物名に使います。タグの先頭3桁が両ファイルと一致しないと、workflow は失敗します。
- 更新の判定（`src/update.rs` の `newer()`）では `0.4.0 < 0.4.0.1 < 0.4.0.2 < 0.4.1 < 0.4.1.1` の順になります。本家版 0.4.0 を使っている人がフォーク版 0.4.0.1 を入れると、新しい版への更新として扱われます。

## 本家の取り込みからリリース公開まで（自動）

毎日（UTC 03:23 = JST 12:23）`Upstream` workflow (`.github/workflows/upstream.yml`) が本家を確認し、未取り込みの安定版があれば自動で次まで行います。

1. **check**: `origin/main` から `sync/vX.Y.Z` を切り、本家のタグを merge する。
   - 無競合で merge できたら、`sync/vX.Y.Z` に push する（同じ組み合わせを含むブランチが既にリモートにあれば、スケジュール実行は重複せず終了し、人が追加で積んだ修正コミットも上書きしない。`main` が進んでいれば新しいベースで再試行する）。
   - push 自体が失敗したときは `status=merged` を出力せず失敗終了する。本家のその版が `.github/workflows/` を変更している場合、既定の `GITHUB_TOKEN` には workflow ファイルを含む push の権限が無いことがある（GitHub Actions の仕様）。この場合は `$GITHUB_STEP_SUMMARY` にその旨と `scripts/sync-upstream.sh vX.Y.Z` での手動取り込み手順が出るので、それに従う。
   - コンフリクトがあれば merge を中止し、`$GITHUB_STEP_SUMMARY` にコンフリクトしたファイルと本家リリースへのリンク、手元で解決する手順 (`scripts/sync-upstream.sh vX.Y.Z`) を書き、「本家 vX.Y.Z の取り込みでコンフリクト」という issue を作る（重複タイトルがあれば作らない）。issue が作れたとき、または既にあるときは正常終了し、Issues が無効などで作れなかったときだけ失敗終了してメール通知が来るようにしている。
2. **tests / ios-build**: merge した `sync/vX.Y.Z` のコミットに対して `tests.yml`（Desktop Tests + Clippy）と `ios-build.yml`（iOS Simulator build）を実行する。
3. どちらかが失敗したら **notify-ci-failure**: `sync/vX.Y.Z` → `main` のドラフト pull request を作成・更新し、失敗したジョブと実行ログの URL を書く。`main` への昇格やリリース公開は行わない。pull request が作れなくても（Actions からの PR 作成が無効など）`$GITHUB_STEP_SUMMARY` に詳細を書き、このジョブ自体は失敗終了してメール通知が来るようにしている。
4. 両方成功したら **promote**: `Cargo.toml` と `installer/ytm-rs.iss` の版が一致していることを確認し、既存タグ `v<版>.*` の最大連番 +1 で `v<版>.<連番>` を決め、`sync/vX.Y.Z` を `main` に fast-forward で push し、そのタグを push する。両方の push が成功したときだけ `sync/vX.Y.Z` ブランチを削除してリリースタグを確定する（どちらかの push が失敗したときはリリースタグを確定せず失敗終了する）。誰かが並行で `main` に push していた場合は無理に push せず、ドラフト pull request を作って終了する（次回の定期実行でやり直す）。
5. **release / testflight**: 新しいタグができたら `release.yml`（Desktop、GitHub Releases に draft→公開）と `ios-testflight.yml`（iOS、TestFlight にアップロード）を `workflow_call` で直接呼ぶ。`GITHUB_TOKEN` で push したタグは他の `push: tags:` workflow を起動しない（GitHub Actions の仕様）ための構成で、人間が手元で4桁タグを push したときは、通常どおりそれぞれの `push: tags:` で両方が起動する。
   - リリースノートは、既存の draft（手動で notes 付きで作成済み）があればそれを使う。無ければ、本家の取り込みリンクと直前のフォークタグからの変更コミット一覧を自動生成する。
   - 成果物を全て付けたあとで公開する点は変わらない（アップデータがファイル欠損状態のリリースを見ないように）。

`workflow_dispatch` では、`tag`（本家の特定の版を指定）と `dry_run`（`true` ならマージ試行と CI 検証まで。`main` への昇格・タグ・リリースは行わない）を指定できる。

### 手動で解決するとき

コンフリクトや CI 失敗で issue / ドラフト pull request ができたら、手元で次を行う。

```sh
git switch main && git pull --ff-only   # 履歴が浅い clone では git fetch --unshallow origin
scripts/sync-upstream.sh vX.Y.Z         # sync/vX.Y.Z を作って merge、衝突すれば表示して止まる
```

上の「衝突しやすい箇所」を参考にコンフリクトを解決し、`git add` と `git commit`、`cargo clippy --locked --all-targets -- -D warnings` と `cargo test --locked` を確認したら、`sync/vX.Y.Z` を `main` に merge して push する（pull request を使ってもよい）。あとは通常のタグ付け（下の「版の付け方」）と同じ流れで `v<版>.<連番>` タグを push すれば、`release.yml` と `ios-testflight.yml` が通常の `push: tags:` で起動し、Desktop と TestFlight を公開する。

本家の取り込みなしにフォークだけを直したときも、`main` に commit したあと `v<版>.<連番>` タグを push するだけでよい（連番を1つ上げる。例: `v0.4.1.2`）。

## GitHub で必要な設定

- **Actions の有効化**: フォークでは Actions が止まっています。リポジトリの Actions タブで「I understand my workflows, go ahead and enable them」を押します。
- **scheduled workflow の有効化**: フォークでは schedule の workflow が別に止まっていることがあります。Actions タブで `Upstream` を選び、無効になっていれば「Enable workflow」を押します。公開リポジトリでは 60 日間活動が無いと scheduled workflow が自動で止まるので、そのときも同じ操作で戻します。
- **Issues の有効化（推奨）**: Settings › General › Features の「Issues」にチェックを入れます。無いと `Upstream` workflow がコンフリクト時に issue を作れず、その回の実行は失敗終了します（通知は来ますが、コンフリクトの詳細は Actions の実行ログ・summary を見る必要があります）。
- **Actions からの pull request 作成を許可（推奨）**: Settings › Actions › General › Workflow permissions の「Allow GitHub Actions to create and approve pull requests」にチェックを入れます。無いと `Upstream` workflow が CI 失敗時やブランチ競合時に作るドラフト pull request が作れません（issue と同様、`$GITHUB_STEP_SUMMARY` に詳細を残したうえで失敗終了します）。
- **Workflow の権限**: Settings › Actions › General › Workflow permissions で、workflow が `permissions:` で求める権限（release は `contents: write`、Upstream は `contents: write` / `pull-requests: write` / `issues: write`）を与えられることを確認します。
- **iOS TestFlight の secrets**: `ios-testflight.yml` を動かすには `APPLE_TEAM_ID`、`ASC_KEY_ID`、`ASC_ISSUER_ID`、`ASC_KEY_P8` を repository secrets に設定します（`docs/ios/ci-setup.md` を参照）。無いと `Upstream` workflow の自動昇格後、`testflight` job が失敗します（Desktop の `release` job には影響しません）。

### フォークで使わない workflow

次の workflow はフォークでは不要です。ファイルを消すと本家の取り込みで衝突しやすくなるので、ファイルは残し、GitHub 上で無効にします（Actions タブで workflow を選び、右上の「…」から「Disable workflow」）。

| workflow | 内容 | 扱い |
| --- | --- | --- |
| `pages.yml`（Website） | `site/` を GitHub Pages に公開する | 無効にする。Pages を設定していなければ、起動しても公開の段階で失敗するだけです |
| `pr-labels.yml`（Pull request labels） | pull request に size と area のラベルを付ける | 自分で pull request を使わないなら無効にする |
| `release.yml` の nightly | 毎晩の nightly ビルド | schedule と手動の nightly は既に無効。`nightly` と「Remove old nightlies」の job は残っているが起動しない |

`tests.yml`（Tests）、`ios-build.yml`（iOS build check）、`release.yml`（Release）、`ios-testflight.yml`（iOS TestFlight）、`upstream.yml`（Upstream）は有効のままにします。`ios-testflight.yml` は secrets が無ければ失敗しますが、`upstream.yml` からの自動昇格が無い限り起動しません。

## 本家版からフォーク版への移行

本家版の自動更新は本家のリリースを参照するため、本家版のままではフォーク版に切り替わりません。最初の1回だけ、フォークのリリースから手で入れます。その後はフォーク版の自動更新がフォークのリリースだけを参照し、本家版で上書きされることはありません。

| 本家版の入れ方 | 移行の手順 |
| --- | --- |
| Windows インストーラー | フォークのリリースの `ytm-rs-setup-<版>.exe`（ARM64 は `-arm64`）を実行する。インストーラーの AppId が同じなので、本家版の上に上書きで入る |
| Windows ポータブル版 | フォークの `ytm-rs-portable-<版>.zip` の `ytm-rs.exe` で、今の `ytm-rs.exe` を置き換える（`data` フォルダはそのまま） |
| macOS | フォークの `.dmg` からアプリを Applications に入れて置き換える |
| Linux（install.sh） | フォークの `ytm-rs-<版>-linux-x86_64.tar.gz` を展開し、中の `install.sh` を実行する。または `curl -fsSL https://raw.githubusercontent.com/shiki-01/ytm-rs/main/linux/install.sh \| sh` |
| Linux（.deb） | `sudo apt install ./ytm-rs_<版>_amd64.deb`。パッケージ名が同じで、版 `1:0.4.0.1` は `1:0.4.0` より新しいので更新として入る |
| Linux（Arch） | `sudo pacman -U ytm-rs-<版>-1-x86_64.pkg.tar.zst` |
| AppImage | フォークの `.AppImage` を、今の AppImage と置き換える |
| Flatpak | フォークでは Flatpak を配布していない。上のいずれかに切り替える |

### 設定が引き継がれるか（コードでの確認結果）

設定、サインイン、ダウンロード、キャッシュの置き場所は、フォーク版でも本家版と同じなので引き継がれます。

- データフォルダは `src/main.rs` の `data_dir()` が `ProjectDirs::from("", "", "ytm-rs")` で決めており、フォークでは変えていません（設定の `app.ron`、ダウンロード、保存歌詞、更新のダウンロード先 `updates/` を含む）。
- Windows インストーラーの AppId、macOS の bundle identifier（`io.github.grapedjuice.ytm-rs`）、Linux の install.sh の入れ先（`~/.local/lib/ytm-rs`）、.deb と Arch のパッケージ名も同じです。
- 歌詞の取得元の優先順を保存している場合も、LyricSlide はその先頭に追加されます。ほかの取得元の順と、オフにした取得元はそのまま残ります。
- 「新しいバージョンの内容」のカードは、`0.4.0` から `0.4.0.1` への更新として、フォークのリリースの notes を表示します。

これはコードを読んで確認した結果です。各 OS の実機での移行は、まだ確認していません。
