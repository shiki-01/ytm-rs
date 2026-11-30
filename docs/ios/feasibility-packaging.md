# ytm-rs iOS版（TestFlight個人配布）実現可能性・パッケージング調査レポート

## 1. 調査の目的と前提・環境制約

### 目的とゴール
- **対象アプリ**: `ytm-rs`（Rust製ネイティブ YouTube Music クライアント）
- **ゴール**: 個人利用を目的として、**iOS 実機へ TestFlight 経由で個人配布できる状態**にすること（App Store 一般公開や不特定多数への配布は不要）。
- **結論サマリー**: **実現可能**。ただし、既存のデスクトップ向けクレート（`souvlaki`、`tao`/`wry`、`tray-icon`、`global-hotkey`）および外部プロセス実行（`yt-dlp` / `node`）の切り離し・置換と、狭幅画面・タッチ操作向けの UI 適応が必要になる。

### 環境制約（重要）
- 本調査は **Linux 環境** 上でコードベースを静的に精査して実施したものであり、**macOS / Xcode / iOS SDK は存在しない**。
- そのため、実際の **Xcode プロジェクト作成、`aarch64-apple-ios` 向け実機ビルド、コード署名（`codesign`）、Archive、App Store Connect へのアップロードは本環境では実行できない**。これらはすべて**ユーザー自身の Mac 上（Xcode + Apple Developer Program 登録済み環境）で実施する必要がある**。

---

## 2. Rust コアロジックを iOS アプリに組み込む方法の比較

現在の `ytm-rs` は `Cargo.toml` 上で単一のバイナリクレート（`src/main.rs` + `eframe` 0.37 + `egui` 0.37）として構成されている。これを iOS アプリとしてパッケージングする主な方式を比較する。

### 2.1 方式比較表

| 方式 | 仕組み | メリット | デメリット / リスク | `ytm-rs` への適合度 |
| :--- | :--- | :--- | :--- | :--- |
| **A. `cargo build` で静的ライブラリ (`.a` / `XCFramework`) を生成し Xcode からリンク** | Rust 側を `crate-type = ["staticlib"]` とし、`aarch64-apple-ios`（実機）/`aarch64-apple-ios-sim`（シミュレータ）向けにビルドして Xcode プロジェクトに組み込む。 | ・Apple 標準の署名・TestFlight・`Info.plist`・`AVAudioSession` 制御と最も相性が良い<br>・Xcode の Run Script Build Phase で自動化しやすい<br>・ツールチェーン依存が少ない | ・Swift ↔ Rust 間のエントリポイントおよび OS 連携（FFI）を自前で繋ぐ必要がある | **◎ 最有力** |
| **B1. FFI バインディング: `cbindgen`（C ABI 手書き + ヘッダ自動生成）** | Rust の `#[unsafe(no_mangle)] pub extern "C" fn ...` から `cbindgen` で C ヘッダ（`.h`）を生成し、Xcode の Bridging Header 経由で Swift から呼ぶ。 | ・薄い統合層（起動、曲メタデータ通知、コマンド送信、WebView Cookie 受け渡し程度）なら記述量が非常に少ない<br>・ビルド構成が単純 | ・複雑な構造体や非同期ストリームを大量にやり取りする場合はボイラープレートが増える | **◎（UI に `egui` を流用する場合）** |
| **B2. FFI バインディング: `UniFFI`** | UDL または proc-macro（`#[uniffi::export]`）から Swift バインディング（`async`/エラー型/コールバック含む）を自動生成する。 | ・コアロジック（`ytmapi`、`innertube`、`audio`、`queue` 等）をすべて SwiftUI 側へ綺麗に公開できる<br>・型安全でメモリ管理が自動 | ・`egui` UI をそのまま使う構成ではオーバースペック<br>・`ytm-rs` は UI 層（`src/ui/`）とロジックの分離リファクタリングが必要になる | **○（UI を SwiftUI で作り直す場合）** |
| **C. クロスプラットフォームツール（`cargo-mobile2` 等）** | `cargo-mobile2` により Xcode プロジェクト雛形・Rust ビルド設定・実機転送を一括生成・管理する。 | ・初期の Xcode プロジェクト生成や `winit` の iOS 起動雛形を素早く作れる | ・Xcode や Apple SDK 更新への追従が止まりやすく、署名・`Info.plist`・Swift 側ネイティブコード（メディア制御・WebView）を足す際に手動管理へ戻りがち | **△（雛形生成の参考止まり）** |

### 2.2 `ytm-rs` における2つのアーキテクチャ路線と推奨方針

1. **路線1: 既存 `egui` UI 流用 + 薄い Swift ホスト（推奨・個人向け最短ルート）**
   - `winit` / `eframe` の iOS バックエンド（`wgpu` Metal 描画）を使い、既存の `src/ui/` をモバイル向けに改修して動かす。
   - Swift 側の薄いホスト（`UIApplicationDelegate` / `SceneDelegate`）と Rust 側は `staticlib` + `cbindgen`（十数個の C FFI 関数）のみで接続し、**`AVAudioSession`・`MPNowPlayingInfoCenter`・`MPRemoteCommandCenter`・`WKWebView` ログイン** だけを Swift 側で担当する。
   - **利点**: 歌詞同期（カラオケ表示）、テーマ/シェーダ背景、イコライザ/再生エンジン（`src/audio.rs`）、キュー管理など膨大な既存 UI・機能を捨てずに活かせる。
2. **路線2: コア分離 + SwiftUI ネイティブ UI（`UniFFI`）**
   - `src/innertube.rs`、`src/ytmapi.rs`、`src/stream.rs`、`src/audio.rs` 等をライブラリクレートへ切り出し、UI は SwiftUI で新規作成する。
   - **利点**: 完全に iOS ネイティブな UX が得られるが、既存の `src/ui/`（約40ファイル超）の資産が使えず、個人プロジェクトとしては工数が膨大になる。

**推奨方針**: **「路線1（`cargo build` による `staticlib` / `XCFramework` + Xcode 直接リンク + 最小限の `cbindgen` FFI）」** を採用し、iOS 固有の OS 連携のみを Swift 側に切り出す構成を推奨する。

---

## 3. 現状コードベースにおける iOS 移植上の技術的ギャップ

`Cargo.toml` および `src/` を確認した結果、iOS ビルド前に `#[cfg(not(target_os = "ios"))]` での除外または置換が必要な箇所は以下の通り。

1. **`souvlaki`（`src/media.rs` / `vendor/souvlaki`）**:
   - `vendor/souvlaki/Cargo.toml` では `target_os = "ios"` でも `cocoa = "0.24.0"`（macOS AppKit 依存）を引き込む設定になっており、さらに `vendor/souvlaki/src/platform/macos/mod.rs` は `fs::read(&url).unwrap()` やプライベート ivar `_positionTime` 参照、旧式 `MPMediaItemArtwork::initWithImage:` を使っており、かつ `AVAudioSession` 管理を行わない。**iOS では無効化して置き換える必要がある。**
2. **サインイン画面（`src/login.rs`）**:
   - 現在は `tao` + `wry` を `ytm-rs --login` として**子プロセス起動**している。iOS サンドボックスでは自プロセス外の子プロセス起動（`exec`）が禁止されており、`tao` と `winit` の同一プロセス共存も不可のため、Swift 側の **`WKWebView` モーダル（または `ASWebAuthenticationSession`）** で Cookie（`SAPISID` 等）を取得して FFI で Rust へ渡す実装に置き換える必要がある。
3. **外部バイナリ実行（`src/ytdlp.rs` / `src/node.rs`）**:
   - GitHub/nodejs.org から `yt-dlp` や `node` / `qjs` 実行ファイルをダウンロードして `std::process::Command` で実行する仕組みは、iOS のコード署名制約（W^X・外部実行バイナリ実行禁止）により動作しない。iOS ではアプリ内蔵の `innertube.rs` / `webmusic.rs` / `rquickjs` によるインプロセス解決のみに限定する必要がある。
4. **デスクトップ専用機能・クレート**:
   - `tray-icon`（`src/tray.rs`）、`global-hotkey`（`src/hotkeys.rs`）、`autostart.rs`、`update.rs`（自己書き換えアップデータ）、`deeplink.rs`（ローカル IPC 転送）、`discord-rich-presence`（`discord.rs`）、`rfd`（デスクトップファイルダイアログ）、`titlebar.rs`（ウィンドウ装飾）、`mini.rs`（ミニプレイヤーウィンドウ）。
   - `src/vault.rs` の `keyring` クレートは `Cargo.toml` 上 `windows` / `linux` / `macos` のみ有効化されているため、iOS では Keychain（Security.framework）ラッパーまたはサンドボックス内保護ファイル保存へ分岐させる必要がある。
5. **レンダラ（`src/renderer.rs`）**:
   - 現状は OpenGL（`glow`）をデフォルトとし、`wgpu` は Vulkan / macOS Metal 向け設定になっている。iOS では `eframe` / `wgpu` の **Metal バックエンド** を使用する構成へ整理する必要がある。また、`eframe` の feature（`wayland`, `x11` 等）も iOS では不要/非対応なものを調整する。

---

## 4. バックグラウンド音楽再生の要件

iOS で画面ロック中や他アプリ使用中も音声再生を継続するには、以下の 3 点が必須となる。

### 4.1 `Info.plist` への `UIBackgroundModes` 指定
現在の macOS 用 `macos/Info.plist`（`CFBundleIdentifier = io.github.grapedjuice.ytm-rs` 等）には含まれていないが、iOS 用 `Info.plist` には必ず以下を追加する。

```xml
<key>UIBackgroundModes</key>
<array>
    <string>audio</string>
</array>
```

Xcode の「Signing & Capabilities」タブから `+ Capability` → `Background Modes` → `Audio, AirPlay, and Picture in Picture` にチェックを入れることでも同等の設定が追加される。

### 4.2 `AVAudioSession` のカテゴリ設定と割り込み処理
`Info.plist` の設定だけではバックグラウンド再生は維持されない。アプリ起動時または再生開始前に Swift 側（あるいは `objc2` 経由）で `AVAudioSession` を設定する必要がある。

```swift
import AVFoundation

let session = AVAudioSession.sharedInstance()
try session.setCategory(.playback, mode: .default, options: [])
try session.setActive(true)
```

- **必須設定**: カテゴリを `.playback` にすることで、サイレントスイッチ（消音モード）オン時や画面ロック時にも音声が継続する。
- **最低限の割り込み対応**: 電話着信や他アプリ再生による `AVAudioSession.interruptionNotification`（began で一時停止、ended で必要に応じて再開）およびイヤホン抜き差し時の `AVAudioSession.routeChangeNotification`（`oldDeviceUnavailable` で一時停止）を購読しておくと実用的。
- **再生エンジン（`src/audio.rs` / `rodio` / `cpal`）への注意**: `rodio`（内部で `cpal` CoreAudio / AudioUnit を使用）で再生する場合も、AudioUnit を開く前または有効化前に上記 `AVAudioSession` が `.playback` でアクティブになっている必要がある。

### 4.3 `souvlaki` から `MPNowPlayingInfoCenter` / `MPRemoteCommandCenter` への置き換え
- 現在の `ytm-rs` は `src/media.rs` にて `souvlaki` を利用し、Windows (SMTC) / Linux (MPRIS) / macOS (Now Playing) を統一的に扱っている。
- 前述の通り、同梱の `vendor/souvlaki` は iOS 向けにそのまま使える状態ではなく、`AVAudioSession` との協調も行わない。
- したがって iOS ターゲットでは `souvlaki` の利用をコンパイル時に外し、`MediaPlayer` フレームワークの **`MPNowPlayingInfoCenter`** と **`MPRemoteCommandCenter`** を直接使う iOS 専用実装（Swift 側で実装し FFI で `src/media.rs` の抽象に接続するのが最も安全で保守しやすい）へ置き換える。
- なお `src/media.rs` にはすでに `Direct`（メインスレッド描画を待たずに `AudioHandle` へ直接再生/一時停止コマンドを送る仕組み）と `Media` の状態同期ロジックが分離されているため、この構造はそのまま iOS バックエンドに流用しやすい。

---

## 5. ロック画面制御・コントロールセンター対応

### 5.1 必要な API 実装
iOS のロック画面、コントロールセンター、および AirPods / CarPlay / Bluetooth イヤホンのリモコンボタンと連携するには以下を設定する。

1. **`MPNowPlayingInfoCenter.default().nowPlayingInfo` の更新**
   - 曲の切り替え時・再生/一時停止時・シーク時に辞書を更新する。
   - 主要キー:
     - `MPMediaItemPropertyTitle`（曲名）
     - `MPMediaItemPropertyArtist`（アーティスト名）
     - `MPMediaItemPropertyAlbumTitle`（アルバム名・任意）
     - `MPMediaItemPropertyPlaybackDuration`（曲長：秒）
     - `MPNowPlayingInfoPropertyElapsedPlaybackTime`（現在位置：秒）
     - `MPNowPlayingInfoPropertyPlaybackRate`（再生中 `1.0`、一時停止中 `0.0`）
     - `MPMediaItemPropertyArtwork`（`MPMediaItemArtwork(boundsSize:requestHandler:)`）
2. **`MPRemoteCommandCenter.shared()` のコマンド登録**
   - 各コマンドの `isEnabled = true` と `addTarget` ハンドラを登録し、受け取ったイベントを Rust 側の再生制御（`AudioCmd` や UI アクションチャネル）へ転送する。

### 5.2 個人使用における最低限の範囲（MVP の割り切り）
App Store 公開や多数のユーザー向け製品と異なり、**個人使用目的であれば最低限の対応で十分実用的**になる。

- **初期必須（これだけで十分使える）**:
  - `playCommand` / `pauseCommand` / `togglePlayPauseCommand`（イヤホン 1 回押し・コントロールセンター再生/停止）
  - `nextTrackCommand` / `previousTrackCommand`（次の曲・前の曲）
  - `nowPlayingInfo` への **曲名・アーティスト・曲長・経過時間・PlaybackRate** の反映
- **段階的追加（後回し可）**:
  - `changePlaybackPositionCommand`（ロック画面のシークバー操作）
  - `MPMediaItemArtwork`（ジャケット画像の表示。`src/media.rs` の `set_cover` でローカルキャッシュ済みの画像パスを受け取って `UIImage` 化するだけなので余裕があれば対応）
  - 評価（Like/Dislike）・シャッフル・リピートボタン連携、CarPlay 専用 UI 等は個人利用では省略可能

---

## 6. 個人での TestFlight 配布に必要な前提条件と手順

個人端末への配布であっても、**TestFlight を利用する以上 Apple の公式配布フローが必須**となる。

### 6.1 必須条件・コスト
- **Apple Developer Program への有料登録（年額 $99 / 日本円約 15,000 円前後）が必須**。
  - 無料の Apple ID（Personal Team）でも Xcode からケーブル接続で実機インストール自体は可能だが、**署名有効期限が 7 日間で切れる**うえ、**TestFlight（クラウド経由のインストール・90日間有効）は利用できない**。
- **Mac + 最新に近い Xcode**（App Store Connect が要求する iOS SDK バージョンを満たすもの）。

### 6.2 App Store Connect での事前準備
1. **Bundle ID (App ID) の作成**:
   - Apple Developer ポータル（Certificates, Identifiers & Profiles）で一意の Bundle ID を登録する（例: `macos/Info.plist` の `io.github.grapedjuice.ytm-rs` をベースにした自分専用の逆ドメイン ID）。
2. **署名証明書とプロビジョニングプロファイル**:
   - Xcode の対象ターゲット →「Signing & Capabilities」で登録済み Team を選択し、**「Automatically manage signing」** をオンにすれば、開発/配布用証明書とプロビジョニングプロファイルは Xcode が自動生成・管理してくれる（手動作成も可）。
3. **App Store Connect でのアプリ登録**:
   - App Store Connect にログインし、「アプリ」→「+」→「新規 App」から、作成した Bundle ID を紐付けてアプリレコードを作成する。
   - **TestFlight の内部テストのみを使う場合、App Store 公開用のスクリーンショット・説明文・App Store 審査提出は不要**。
   - 実践上の Tips: 暗号化使用に関する確認ダイアログを毎回省略するため、`Info.plist` に以下を追加しておくとビルド処理がスムーズになる（標準 TLS/HTTPS のみの利用であれば通常 `NO` を指定可能、最終確認はユーザー側で実施）。
     ```xml
     <key>ITSAppUsesNonExemptEncryption</key>
     <false/>
     ```

### 6.3 内部テスターとして自分の Apple ID を追加し配信する流れ
1. App Store Connect で対象アプリを開き、**「TestFlight」タブ**へ移動する。
2. 左メニューの**「内部テスト」**（Internal Testing）から新しいテストグループを作成する（あるいは「App Store Connect ユーザ」グループを利用）。
3. 自分の Apple ID（Developer Program に紐づくアカウント、または「ユーザとアクセス」で追加した自身の別 Apple ID）をテスターとして追加する。
4. Mac の Xcode でビルドターゲットを `Any iOS Device (arm64)` に設定し、`Product` → `Archive` を実行する。
5. Organizer ウィンドウから `Distribute App` → `TestFlight & App Store` を選択してアップロードする。
6. App Store Connect 上でビルドの処理（Processing）が完了すると、**内部テスター向けビルドは外部テストのような Beta App Review（Apple 審査）なしで即座にテスト可能**になる。
7. iPhone / iPad に Apple 公式の「TestFlight」アプリをインストールし、通知または TestFlight アプリ内から `ytm-rs` をインストールする（**1 ビルドあたり最大 90 日間有効**、継続利用する場合は 90 日以内に再ビルドしてアップロードする）。

---

## 7. 既存 `egui` UI の iOS タッチ操作・画面サイズ適応と作業量見積もり

### 7.1 `ytm-rs` 既存 UI の現状と課題
コードベース（`src/main.rs`, `src/ui/shell.rs`, `src/ui/bar_swipe.rs`, `src/ui/widgets.rs` 等）から確認できるギャップは以下の通り。

1. **ウィンドウ・画面サイズ前提の設計**:
   - `src/main.rs` では `DEFAULT_SIZE = [1200.0, 780.0]`、`MIN_SIZE = [760.0, 480.0]` を前提としており、iPhone 縦画面（論理幅 375〜430 pt 程度）にはそのまま収まらない。
   - `src/ui/shell.rs` のサイドバーは標準幅 `SIDEBAR_W = 236.0`（最小範囲 `200.0〜300.0`）を占有する。狭幅時はサイドバーを常設せず、**下部タブバー**または**オーバーレイのハンバーガーメニュー/ドロワー**へ切り替える必要がある。
   - Safe Area（ノッチ / Dynamic Island 上部、ホームインジケータ下部）へのパディング考慮がない（`src/ui/titlebar.rs` はデスクトップのウィンドウドラッグ領域を前提としている）。
2. **マウス操作・右クリック・ホバー依存**:
   - `src/ui/bar_swipe.rs` にプレイヤーバーの上下スワイプ（`Event::Touch`）が既に実装されている点はモバイル移植に有利な既存資産である。
   - 一方で、`src/ui/` 全体で `secondary_clicked()` / `context_menu()`（右クリックメニュー）や `resp.hovered()` / `on_hover_text`（ホバーで現れる操作ボタンや太くなるシークバー）が多数使われている。タッチ端末にはホバーや右クリックがないため、**長押しメニュー**または**行右端の「…」アクションボタン**の常設が必要になる。
   - 小さなアイコンボタンやシークバーの当たり判定は、Apple HIG 推奨の最小タップ領域 **44×44 pt** 前後へ拡大する必要がある。
3. **ソフトウェアキーボードと入力欄**:
   - 検索バーやプレイリスト名入力ダイアログでテキスト入力欄にフォーカスした際、iOS ソフトウェアキーボードの表示と連動してレイアウトが隠れない調整（`egui` / `winit` の IME・キーボード領域連動）の確認が必要。
4. **その他 UI 周辺の簡略化対象**:
   - ミニプレイヤー（`src/ui/mini.rs`）、複数ウィンドウ、ドラッグ&ドロップ、各種デスクトップ設定項目（トレイ、ホットキー、自動起動、OpenGL/wgpu 切替）は iOS ビルドでは非表示または無効化する。

### 7.2 作業量の概算見積もり（個人開発ベース）

UI 適応だけでなく、コンパイル・起動・バックグラウンド再生まで含めた現実的な工程別の見積もりは以下の通り。

| フェーズ | 作業内容 | 概算工数（人日） | 備考 |
| :--- | :--- | :--- | :--- |
| **1. iOS ビルド通し & 薄いホスト構築** | `Cargo.toml` のターゲット分岐、`souvlaki`/`tao`/`wry`/`tray`/`hotkeys`/`yt-dlp` 等の `#[cfg(not(target_os = "ios"))]` 隔離、Xcode プロジェクト作成、`staticlib` リンク、Metal での `egui` 初回描画 | **3〜5 日** | 実機 Mac での依存クレート（`openh264`, `rquickjs`, `rodio`/`cpal`, `reqwest` TLS 等）の `aarch64-apple-ios` クロスコンパイル解決が山場 |
| **2. バックグラウンド再生 & 認証・保存対応** | Swift 側 `AVAudioSession (.playback)`、`MPNowPlayingInfoCenter` + `MPRemoteCommandCenter` 最小構成、`WKWebView` サインイン連携、`vault` / `data_dir` の iOS サンドボックス対応 | **3〜5 日** | ロック画面の再生・停止・曲送り・タイトル表示までを MVP とした場合 |
| **3. UI のモバイルレスポンシブ & タッチ適応** | 狭幅時（`< 600 pt` 等）のサイドバー→ボトムバー/ドロワー切替、Safe Area 対応、右クリックメニューの「…」ボタン/長押し化、タップ領域拡大、再生バー/Now Playing/歌詞画面の縦長調整 | **5〜10 日** | 全画面（`pages.rs`, `nowplaying.rs`, `karaoke.rs`, `dialogs.rs`, `shell.rs`）を実機確認しながら詰める作業 |
| **4. TestFlight 配信・実機検証** | Apple Developer 登録・App Store Connect 設定・Archive & Upload・バックグラウンド長距離再生やネットワーク切替時の実機テスト | **1〜2 日** | 内部テストは審査不要のため即日配信可能 |
| **合計** | **「個人利用で実用になる iOS TestFlight 版」の到達目安** | **約 12〜22 人日** | 休日の個人開発で数週間〜1〜2 ヶ月程度の規模感 |

---

## 8. 推奨方針まとめ

1. **組み込み方式**: 既存資産（`egui` UI・`rodio` オーディオエンジン・歌詞表示）を最大限活かすため、**Rust 側を `staticlib`（`XCFramework`）化し、Xcode プロジェクトと `cbindgen` の最小 C ABI で接続する構成**を推奨する（UI を SwiftUI で作り直す方式は個人開発では過剰投資になりやすい）。
2. **オーディオ & メディア制御**: `Info.plist` に `UIBackgroundModes = audio` を追加し、Swift 側で `AVAudioSession (.playback)` と `MPNowPlayingInfoCenter` / `MPRemoteCommandCenter` を実装して `souvlaki` を置き換える。個人用途の初期版は再生・一時停止・前後曲・基本メタデータ表示に絞る。
3. **配布**: Apple Developer Program（$99/年）へ加入し、App Store Connect の**「内部テスト」**へ自分の Apple ID を追加して TestFlight 配布する（App Store 審査や公開用アセットの準備は不要）。
4. **UI 適応**: まずはデスクトップ専用クレートの切り離しと縦長 1 カラム化（サイドバー非表示・ボトムナビ化・Safe Area 対応・右クリックの「…」メニュー置換）に絞り、既存の `bar_swipe.rs` 等のタッチ資産を活用して段階的に仕上げるのが現実的である。
5. **次の実作業（ユーザー側 Mac 環境にて）**:
   - Mac 上で `rustup target add aarch64-apple-ios aarch64-apple-ios-sim` を追加し、iOS 非互換クレート（`souvlaki`, `tao`, `wry`, `tray-icon`, `global-hotkey`）の条件付きコンパイル切り分けと `cargo check --target aarch64-apple-ios` の通過を最初のマイルストーンにすることを推奨する。
