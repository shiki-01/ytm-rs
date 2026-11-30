# フォーク版 (shiki-01/ytm-rs) について

このリポジトリは [grapedjuice/ytm-rs](https://github.com/grapedjuice/ytm-rs)（以下「本家」）のフォークです。本家の変更を定期的に取り込みつつ、次の点だけを変えています。差分は小さく保ち、本家の取り込みで衝突しにくくしています。

## 本家との差分

| 内容 | ファイル |
| --- | --- |
| 自作の歌詞を読み込む取得元 LyricSlide（`<data dir>/lyricslide/*.json`） | `src/lyrics.rs`、`src/backend.rs`、`src/ui/lyric_prefs.rs`、`src/downloads.rs`、`src/cache.rs`（テストのみ） |
| 自動更新の参照先をフォークのリリースに変更 | `src/update.rs`（`ALL_RELEASES`、`BY_TAG`、`RELEASES` とテスト）、`linux/install.sh`（`repo=`） |
| リリースのタグを `v<本家の版>.<フォークの連番>` にし、nightly を無効化 | `.github/workflows/release.yml`、`.github/scripts/nightly-version.sh`、`.github/scripts/nightly-version.test.sh` |
| 本家の取り込み | `scripts/sync-upstream.sh`、`.github/workflows/upstream.yml` |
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

## 版の付け方

- フォークのリリースは `<本家の版>.<フォークの連番>` です。例: 本家 0.4.0 を元にした最初のリリースが `0.4.0.1`、次が `0.4.0.2`、本家 0.4.1 を取り込んだら `0.4.1.1`。
- タグは `v0.4.0.1` の形式です。release workflow はこの形式のタグでだけ起動し、本家の形式のタグ（`v0.4.1`、`v0.4.1-nightly.…`）では起動しません。
- `Cargo.toml` と `installer/ytm-rs.iss` の版は本家のまま（3桁）にします。4桁の版は workflow が `YTM_VERSION` と成果物名に使います。タグの先頭3桁が両ファイルと一致しないと、workflow は失敗します。
- 更新の判定（`src/update.rs` の `newer()`）では `0.4.0 < 0.4.0.1 < 0.4.0.2 < 0.4.1 < 0.4.1.1` の順になります。本家版 0.4.0 を使っている人がフォーク版 0.4.0.1 を入れると、新しい版への更新として扱われます。

## 本家の取り込みからリリース公開まで

毎週月曜（UTC 03:23）に `Upstream` workflow が本家を確認し、未取り込みの安定版があれば「本家 vX.Y.Z の取り込み」という issue を作ります。取り込み自体は手元で行います。

1. main を最新にする（履歴が浅い clone では使えないので、必要なら `git fetch --unshallow origin`）。

   ```sh
   git switch main && git pull --ff-only
   ```

2. 取り込みスクリプトを実行する。最新の安定版（`vX.Y.Z` のみ。nightly と v2.0.x は除く）を選び、`sync/vX.Y.Z` ブランチを作って merge し、`cargo test` まで実行します。版を指定するときは `scripts/sync-upstream.sh v0.4.1` とします。

   ```sh
   scripts/sync-upstream.sh
   ```

   - 本家のタグは `refs/upstream-tags/` に取得します。`refs/tags/` には入らないので、フォークのタグと混ざらず、push されてもリリースは起動しません。
   - コンフリクトがあると、そのファイルを表示して止まります。上の「衝突しやすい箇所」を参考に手で解決し、`git add` と `git commit` を行ってから `cargo test --locked` を実行してください。

3. 確認する。

   ```sh
   cargo clippy --locked --all-targets -- -D warnings
   cargo test --locked
   ```

   アプリを起動し、LyricSlide の歌詞と Settings の版の表示を確認します。

4. main に入れて push する（rebase と force push はしない）。pull request を使ってもかまいません。

   ```sh
   git switch main && git merge --ff-only sync/vX.Y.Z && git push origin main
   ```

5. リリースのタグを作り、そのタグだけを push する。`git push --tags` は使わない。

   ```sh
   git tag v0.4.1.1 && git push origin v0.4.1.1
   ```

6. release workflow が全 OS の成果物を作ります。
   - リリースがまだ無ければ、成果物の付いた draft が作られます。GitHub の Releases で notes を書いて公開します。
   - 先に同じタグの draft を notes 付きで作っておくと、成果物を付けたうえで workflow が公開します。
7. 公開後、インストール済みのフォーク版の Settings で、更新が見つかることを確認します。

本家の取り込みなしにフォークだけを直したときは、main に commit したあと 5 から行い、連番を1つ上げます（例: `v0.4.1.2`）。

## GitHub で必要な設定

- **Actions の有効化**: フォークでは Actions が止まっています。リポジトリの Actions タブで「I understand my workflows, go ahead and enable them」を押します。
- **scheduled workflow の有効化**: フォークでは schedule の workflow が別に止まっていることがあります。Actions タブで `Upstream` を選び、無効になっていれば「Enable workflow」を押します。公開リポジトリでは 60 日間活動が無いと scheduled workflow が自動で止まるので、そのときも同じ操作で戻します。
- **Issues の有効化**: フォークでは Issues が無効です。Settings › General › Features の「Issues」にチェックを入れます。`Upstream` workflow はこれが無いと issue を作れません。
- **Workflow の権限**: Settings › Actions › General › Workflow permissions で、workflow が `permissions:` で求める権限（release は `contents: write`、Upstream は `issues: write`）を与えられることを確認します。

### フォークで使わない workflow

次の workflow はフォークでは不要です。ファイルを消すと本家の取り込みで衝突しやすくなるので、ファイルは残し、GitHub 上で無効にします（Actions タブで workflow を選び、右上の「…」から「Disable workflow」）。

| workflow | 内容 | 扱い |
| --- | --- | --- |
| `pages.yml`（Website） | `site/` を GitHub Pages に公開する | 無効にする。Pages を設定していなければ、起動しても公開の段階で失敗するだけです |
| `pr-labels.yml`（Pull request labels） | pull request に size と area のラベルを付ける | 自分で pull request を使わないなら無効にする |
| `release.yml` の nightly | 毎晩の nightly ビルド | schedule と手動の nightly は既に無効。`nightly` と「Remove old nightlies」の job は残っているが起動しない |

`tests.yml`（Tests）、`release.yml`（Release）、`upstream.yml`（Upstream）は有効のままにします。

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
