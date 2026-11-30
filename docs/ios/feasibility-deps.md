# ytm-rs iOS 移植 技術的実現可能性調査（依存クレート・プラットフォーム固有コード・実装方針）

- **対象リポジトリ**: `ytm-rs` (v0.4.0)
- **想定ターゲット**: `aarch64-apple-ios`（実機）、`aarch64-apple-ios-sim`（Apple Silicon Mac 上のシミュレータ）
- **ゴール**: 個人使用目的での iOS 動作、および TestFlight による個人配布
- **調査手法**: `Cargo.toml` / `server/Cargo.toml` / `Cargo.lock` / `vendor/` / `~/.cargo/registry/src/` 内の解決済みクレートソース、および `src/`・`build.rs` の静的解析

---

## 0. 調査環境の制約（事前確認事項）

本調査は **Linux (WSL2 x86_64)** 環境で実施しており、macOS / Xcode / iOS SDK が存在しないため、**iOS ターゲット向けの実際のクロスコンパイル・リンク・コード署名・実機/シミュレータテストは一切実行できていない**。

- iOS ビルドには Apple Clang、Apple リンカ (`ld64`)、`iPhoneOS.sdk` / `iPhoneSimulator.sdk`、および Apple Developer アカウントによるコード署名・プロビジョニングプロファイル（`codesign` / `xcodebuild`）が必須であり、Linux/WSL 上では完結できない。
- 以下の評価・指摘は、実ビルド結果ではなく、マニフェスト・解決済み依存クレートのソースコード・`build.rs`・`src/` の grep による静的検証に基づく。

```text
$ uname -a
Linux kispc 6.6.114.1-microsoft-standard-WSL2 #1 SMP PREEMPT_DYNAMIC Mon Dec  1 20:46:23 UTC 2025 x86_64 GNU/Linux

$ rustc --version && cargo --version
rustc 1.97.1 (8bab26f4f 2026-07-14)
cargo 1.97.1 (c980f4866 2026-06-30)

$ rustup target list --installed
aarch64-linux-android
x86_64-linux-android
x86_64-unknown-linux-gnu
```

---

## 1. 依存クレートの iOS クロスコンパイル評価

### 1.1 `server/Cargo.toml` について

`server/Cargo.toml` は Jam リレーサーバー `ytm-rs-jam`（`crate-type = ["cdylib"]`、`worker = "0.8.7"`、`serde`、`serde_json`）であり、末尾に `[workspace]` と `# Standalone crate: not part of the desktop app's build.` が記載された独立の Cloudflare Workers 用クレートである。iOS アプリのビルドには含まれないため、iOS クロスコンパイル上の問題はない。

---

### 1.2 ルート `Cargo.toml` の主要評価対象（8項目）

#### (1) `eframe` (0.37.0) / `egui` (0.37.0)
`Cargo.toml:16` の指定:
`eframe = { version = "0.37", default-features = false, features = ["glow", "wgpu_no_default_features", "default_fonts", "system_fonts", "links", "clipboard", "accesskit", "persistence", "wayland", "x11"] }`

- **`glow` feature — iOS でコンパイル不可（ブロッカー）**:
  - `glow` を有効にすると `egui_glow 0.37.0` / `glutin 0.32.3` / `glutin-winit 0.5.0` が有効になる。
  - `glutin-0.32.3/build.rs` は `egl_backend` を `not(apple)`、`cgl_backend` を `macos_platform` のみに制限しており、`target_os = "ios"` では有効な GL バックエンドが 0 個になる。結果、`glutin-0.32.3/src/lib.rs:27-28` の `compile_error!("Please select at least one api backend")` で**必ずコンパイルエラーになる**（iOS に EGL/CGL はなく、EAGL は glutin 0.32 非対応）。
  - また `src/shader.rs` のすりガラス効果 (`install_glass` / `draw_frost`) は OpenGL (`glow`) 専用であり iOS では使えない。
- **`wgpu_no_default_features` (`wgpu 30.0.1`, `egui-wgpu 0.37.0`) — iOS 対応（条件付き）**:
  - `wgpu-hal 30.0.1/src/metal/` は `ios` の OS バージョン判定（`available!(..., ios = ...)`）や `CAMetalLayer` を備えており、Metal バックエンド経由で iOS に対応している。`egui-wgpu 0.37.0/src/lib.rs:88` にも `if cfg!(target_os = "ios")` のフレームレイテンシ設定がある。
  - ただし `Cargo.toml:46` で `wgpu` に `features = ["std", "parking_lot", "wgsl", "vulkan", "metal"]` が指定されており、`vulkan` は iOS 不要（デスクトップ限定に分離すべき）。また `eframe` から `glow`, `wayland`, `x11` を iOS ビルド時に外す構成変更が必要。
- **その他の `eframe` feature の挙動**:
  - `clipboard`: `egui-winit-0.37.0/src/clipboard.rs:41` が `not(any(target_os = "android", target_os = "ios"))` で `arboard` を無効化するため、iOS ではクリップボード連携がスタブ（無効）になる。
  - `accesskit`: `accesskit_winit 0.34.2` / `accesskit_ios 0.2.2` に iOS 実装が存在。
  - `links`: `webbrowser 1.2.6` が `ios.rs` を持つ。
  - `system_fonts`: `egui_system_font_provider 0.37.0` (`fontique 0.11.1`) を引き込む。コンパイル可否とは別に、iOS サンドボックスでのシステムフォント探索には注意が必要。
  - `persistence`: `eframe` 自体は対応するが、`run_and_return` や `EframePumpStatus` は `eframe-0.37.0/src/lib.rs:200` および `src/native/run.rs:66,433` で `#[cfg(not(target_os = "ios"))]` により無効化されている。

#### (2) `winit` (0.30.13, `vendor/winit`) / `tao` (0.37.1)
- **`vendor/winit` — クレート自体は iOS 対応だが、`ytm-rs` の使い方に制約あり**:
  - `vendor/winit/src/platform_impl/ios/` に `app_state.rs`, `event_loop.rs`, `view.rs`, `view_controller.rs`, `window.rs` 等があり、`objc2` / `objc2-ui-kit` ベースで iOS ターゲットをサポートしている。
  - ただし `Cargo.toml:149-161` にある `vendor/winit` の `ytm-rs` 独自パッチは X11・Windows 専用である。
  - iOS の `winit` は `UIApplicationMain` を内部で呼んでイベントループを占有するため復帰できない（`run_app` のみ）。さらに、モバイル画面サイズ・Safe Area（ノッチ/Dynamic Island）・ソフトキーボード・バックグラウンド遷移時の Metal 描画停止をアプリ側で制御する必要がある。
- **`tao` 0.37.1 — クレートは iOS 対応だが、`ytm-rs` での利用方式が破綻**:
  - `tao-0.37.1/src/platform_impl/ios/` を持つものの、`ytm-rs` は `tao` + `wry` を **`src/login.rs` と `src/turnstile.rs` で子プロセス起動 (`std::process::Command::new(current_exe())`) + `EventLoopExtRunReturn::run_return` として使っている**。
  - iOS サンドボックスではアプリが自バイナリや他プロセスの `exec` を行うことが禁止されており、かつ 1 プロセス内で `winit` と `tao` の二重 `UIApplicationMain` も不可能なため、現行の `tao` 呼び出し設計は iOS で動作しない。

#### (3) `rodio` (0.22.2, `cpal 0.17.3`)
- **コンパイル・再生基盤**: `rodio 0.22.2`（`features = ["playback", "symphonia-aac", "symphonia-isomp4", "symphonia-mp3"]`）は内部で `cpal 0.17.3` を使用する。`cpal-0.17.3/Cargo.toml:44,198` は `aarch64-apple-ios` を明示サポートし、`cpal-0.17.3/src/host/coreaudio/ios/mod.rs` で `AVAudioSession` + `RemoteIO` `AudioUnit` (`objc2-avf-audio`, `coreaudio-rs`) を使うため、音声出力自体は動作可能。
- **注意点**:
  - `cpal` の iOS 実装はデフォルトで `AVAudioSessionCategoryPlayback`（バックグラウンド再生・サイレントスイッチ無視）やオーディオ割り込み（着信・他アプリ再生）・出力ルート変更（AirPods 着脱）をアプリ要望通りに設定し続けるわけではないため、アプリ側（Swift/ObjC または `objc2-avf-audio`）での `AVAudioSession` 管理と `Info.plist` の `UIBackgroundModes: audio` が必須。
  - `Cargo.toml:114-117` の `cpal = "0.18.2"`（`recognize/capture.rs` のシステム音声ループバック録音用）は `[target.'cfg(any(windows, target_os = "macos"))'.dependencies]` 限定なので iOS には入らない。

#### (4) `souvlaki` (0.8.3, `vendor/souvlaki`)
- **現状のままでは iOS でコンパイルエラー＋実行時パニック（要注意）**:
  - `vendor/souvlaki/src/platform/mod.rs:8-10` は `#[cfg(any(target_os = "macos", target_os = "ios"))] #[path = "macos/mod.rs"]` として `MPNowPlayingInfoCenter` / `MPRemoteCommandCenter` を使う設計になっている。
  - しかし以下の実コード上の問題を確認した:
    1. `vendor/souvlaki/Cargo.toml` は `base64 = "0.22.1"` を指定しているが、`vendor/souvlaki/src/platform/macos/mod.rs:323` (`#[cfg(target_os = "ios")]` 内の `load_image_from_url`) が `base64::encode(image_data)` を呼んでいる。`base64` 0.22 系ではトップレベル関数 `base64::encode` が削除されており**コンパイルエラーになる**。
    2. 同関数（`322行目`）は `fs::read(&url).unwrap()` を呼んでおり、`src/media.rs` が渡す `https://...` URL（カバーアートダウンロード完了前）や `file://` URI でパニックする。
    3. `vendor/souvlaki/Cargo.toml` の Apple 向け依存に `cocoa = "0.24.0"`（macOS AppKit 向け古いクレート）が含まれており、iOS で安全にリンク・動作するか不確実（`MPNowPlayingInfoCenter` / `MPRemoteCommandCenter` は iOS 側ネイティブまたは `objc2-media-player` で書き直す方が確実）。

#### (5) `discord-rich-presence` (1.1.0)
- **iOS で動作しない想定は妥当**:
  - `discord-rich-presence-1.1.0/src/lib.rs:28-31` は `#[cfg(unix)] mod ipc_unix;` を選択し、`ipc_unix.rs` は `std::os::unix::net::UnixStream` でローカルソケット（`$XDG_RUNTIME_DIR/discord-ipc-0` や `/tmp/discord-ipc-0`）へ接続する。
  - iOS も `cfg(unix)` のためコンパイル自体は通るが、iOS にデスクトップ版 Discord の IPC ソケットは存在せず、アプリサンドボックス外へのソケット接続も不可のため**iOS 上では一切機能しない**。`#[cfg(not(target_os = "ios"))]` で除外すべき。

#### (6) `rquickjs` (0.14.0, `rquickjs-sys 0.14.0`)
- **クロスビルド難易度: 中〜高（現状のままではビルド失敗）**:
  - `rquickjs-sys-0.14.0/src/lib.rs:19-20` は `#[cfg(not(feature = "bindgen"))]` 時に事前生成バインディング `src/bindings/{TARGET}.rs` を `include!` する。
  - `rquickjs-sys-0.14.0/src/bindings/` には `aarch64-apple-darwin.rs` と `x86_64-apple-darwin.rs` しか同梱されておらず、**`aarch64-apple-ios.rs` / `aarch64-apple-ios-sim.rs` が存在しない**ため、現在の `Cargo.toml`（`rquickjs = "0.14.0"`）のままではビルドに失敗する。
  - 回避策として `rquickjs` の `bindgen` feature を有効化（例: `features = ["bindgen"]`）し、macOS 上で `cc` クレートによる QuickJS C ソース（`quickjs.c`, `libregexp.c`, `libunicode.c`, `dtoa.c`）のビルド＋`bindgen` 実行用環境変数（`BINDGEN_EXTRA_CLANG_ARGS` への iOS SDK `-isysroot` と `--target=arm64-apple-ios` 指定、`IPHONEOS_DEPLOYMENT_TARGET`）を整える必要がある。
  - なお、QuickJS は JIT を使わないインタプリタのため、iOS の W^X（実行可能メモリ動的生成禁止）制約には抵触しない。

#### (7) `openh264` (0.8.1, `openh264-sys2 0.8.1`)
- **クロスビルド難易度: 中（ビルドは通る可能性が高いが、性能・フラグ・非効率性に懸念）**:
  - `openh264-sys2-0.8.1/build.rs` は `TargetOs::Ios` を認識する。
  - ただし `NasmConfiguration::find` (`build.rs:138-144`) は `X86_64 | X86` のみ有効で、**`Aarch64` (`aarch64-apple-ios` / `aarch64-apple-ios-sim`) では `None` を返すため、ARM64 NEON アセンブリ (`.S`) はビルドされず C++ のみでコンパイルされる**。
  - 結果:
    1. Xcode Clang 経由での C++ ビルド自体は可能と見込まれるが、`build.rs:258` が `-fembed-bitcode`（Xcode 14+ で非推奨/警告）や `-undefined dynamic_lookup` を `flag_if_supported` で渡す点に注意。
    2. NEON SIMD 無効の純 C++ ソフトウェアデコードになるため、iPhone 上での MV 再生時に CPU 使用率と発熱が高くなりやすい。iOS では本来 `VideoToolbox`（ハードウェア H.264 デコード）または再生自体を音声特化／`AVPlayer` に寄せる方が現実的。

#### (8) `reqwest` (0.12.28, `features = ["default-tls", "gzip", "json", "socks"]`)
- **`default-tls` での iOS 動作可否**:
  - `reqwest` の `default-tls` は `native-tls 0.2.18` を使用する。`native-tls-0.2.18/Cargo.toml:87-95` は `cfg(target_vendor = "apple")` で Apple 純正 `Security.framework` (`security-framework` / `SecureTransport`) を使うため、**`default-tls` のままでもコンパイルおよび標準的な HTTPS 通信は動作可能**（同様に `Cargo.toml:47,75` の `tokio-tungstenite` の `native-tls` と `native-tls = "0.2"` も `Security.framework` を使用）。
- **`rustls-tls` への切り替えは必要か**:
  - **コンパイル上の必須要件ではないが、実運用・保守性の観点からは切り替え（または検証）を推奨**。
  - 理由: `native-tls` が内部で使う Apple の `SecureTransport` (`SSLContext`) は Apple 公式に非推奨 (deprecated) であり、`native-tls-0.2.18/src/imp/security_framework.rs` でもカスタム証明書・PKCS12 周りの一部 API が `#[cfg(target_os = "macos")]` や iOS 非対応 deprecation になっている。また `reqwest` の `rustls-tls`（`rustls` + `webpki-roots` / `ring`）へ切り替えると TLS 1.3 や証明書検証を全プラットフォームで統一できる（ただし `ring` の C/ASM クロスコンパイルが Xcode SDK 経由で通ることの確認が必要）。

---

### 1.3 その他 `Cargo.toml` で問題になりうる依存クレート

| クレート | バージョン | iOS での判定 | 理由・対応 |
|---|---|---|---|
| `tray-icon` | 0.26.1 | **ビルド不可（除外必須）** | `src/platform_impl/mod.rs` に Windows / Linux / macOS のみあり iOS・フォールバックなし。 |
| `rfd` | 0.17.2 | **ビルド不可（除外必須）** | `src/backend.rs` に Windows / Linux / macOS / wasm32 のみあり iOS・フォールバックなし。 |
| `global-hotkey` | 0.9.0 | コンパイル可（無機能） | `src/platform_impl/mod.rs` が非対応 OS で `no-op.rs` を選択。iOS では除外が望ましい。 |
| `wry` | 0.57.0 | クレート単体は iOS 対応 | `WKWebView` 実装はあるが、現行 `login.rs`/`turnstile.rs` が子プロセス+`tao` 前提でそのまま使えない。 |
| `keyring` | 3.6.3 | 現行ターゲット外 | `Cargo.toml` で `windows` / `linux` / `macos` のみ指定。iOS Keychain を使うなら `target_os = "ios"` に `apple-native` 追加＋Entitlements 要。 |
| `localzone` | 0.3.1 | 機能制限リスク | Unix で `/etc/localtime` 等に依存。iOS サンドボックスで `None` (`UTC` フォールバック) になる可能性。 |
| `mdns-sd` | 0.22.0 | 権限・配布制約あり | `socket2` / `if-addrs` ベースでビルド可だが、iOS 14+ で mDNS には `NSLocalNetworkUsageDescription`, `NSBonjourServices`, かつ **Apple 申請制の `com.apple.developer.networking.multicast` エンタイトルメント** が必須（個人用無料アカウントや未申請では動作不可）。 |
| `liblzma` / `tar` / `zip` | 0.4.9 / 0.4.46 / 9.8.0 | 不要（削除推奨） | `src/node.rs`（Node.js 自動DL展開）用。`liblzma-sys` は `cc` で静的ビルド可能だが iOS で Node 実行不可のため不要。 |
| `directories` | 6.0.0 | iOS 対応 | `directories-6.0.0/src/lib.rs:24-40` で `target_os = "ios"` 対応済み。 |
| `rusty-opus` | 1.0.2 | iOS 対応 | Pure Rust・依存ゼロ (`edition = "2024"`)。 |
| `memmap2`, `skrifa`, `symphonia`, `tokio`, `image` | 各最新 | iOS 対応 | Pure Rust または標準 POSIX API のみ。 |

---

## 2. `src/` および `build.rs` におけるプラットフォーム固有箇所の列挙

`rg -n "#\[cfg\(|cfg!\(" src/ build.rs` 等の結果から、iOS 対応時に分岐追加・誤爆防止・代替実装が必要となる箇所を列挙する（`#[cfg(test)]` は除く）。

### 2.1 コンパイルエラー・実行時不具合に直結する箇所（高優先度）

- **`build.rs`**
  - `build.rs:8-10`: `CARGO_CFG_TARGET_OS == "macos"` の `-Wl,-weak_framework,CoreAudio` リンカ指定（iOS 不要）。
- **`src/main.rs`**
  - `src/main.rs:72-73`: `DEFAULT_SIZE` (`1200x780`), `MIN_SIZE` (`760x480`) — iPhone 画面サイズに不適合。
  - `src/main.rs:94-131`: `update::apply_main()`, `login::child_main`, `turnstile::child_main`, `deeplink::from_args()` / `forward_to_running()` — 子プロセス・IPC前提の起動分岐。
  - `src/main.rs:144-193`: `ViewportBuilder`（`with_decorations`, `with_fullsize_content_view`, `with_icon`）と `eframe::NativeOptions`（`glow_options` 参照）。`glow` を外す場合は `#[cfg(feature = "glow")]` 分岐が必須。
  - `src/main.rs:198-359`: `eframe::run_native`、エラー時の `OpenGL` ⇔ `Wgpu` 切替・プロセス再起動（`start_after_exit_with_args`）。`343行目` の `eframe::Error::Glutin(_) | NoGlutinConfigs(..) | OpenGL(_)` も `glow` 無効化時に対処が必要。
  - `src/main.rs:269-276`, `308-315`: `cc.gl` への参照・`shader::install_glass(gl)` 呼び出し。
  - `src/main.rs:293-298`: `#[cfg(target_os = "macos")]` で `RawWindowHandle::AppKit` のみ扱う（iOS は `UiKit`）。
  - `src/main.rs:538-546`: `data_dir()`（`update::portable_dir()` 判定後に `directories::ProjectDirs`）。
- **`src/renderer.rs`**
  - `src/renderer.rs:11-14`, `35-59`: `Renderer::OpenGl` がデフォルト。iOS では `Renderer::Wgpu` 固定にする必要あり。
  - `src/renderer.rs:62-68`: `api_name()` / `backends()` が `if cfg!(target_os = "macos") { ... METAL } else { ... VULKAN }` となっており、**iOS が `VULKAN` にフォールバックして起動不能になる**（`target_os = "ios"` 追加が必須）。
- **`src/shader.rs`**
  - `src/shader.rs:10`, `233-240`, `373-492`, `693-875`: `eframe::glow` に無条件依存。`glow` feature を外す場合は `#[cfg(feature = "glow")]` での分離が必須（`Background::new_wgpu` は利用可、`install_glass` は OpenGL 専用で無効化）。
- **`src/tray.rs`**
  - `src/tray.rs:17-18`, `59-66`, `108-142`, `204-235`: `tray_icon` クレートに無条件依存しており **iOS でコンパイル不可**。`#[cfg(not(target_os = "ios"))]` でモジュール無効化/スタブ化が必須。
- **`src/ui/account.rs`・`src/downloads.rs`**
  - `src/ui/account.rs:14`, `28`: `rfd::FileDialog` を無条件呼び出ししており **iOS でコンパイル不可**。
  - `src/downloads.rs:393-402`: `rfd::FileDialog` を無条件呼び出ししており **iOS でコンパイル不可**。
- **`src/media.rs`・`src/media/thumbbar.rs`**
  - `src/media.rs:33`, `211-214`, `249-251`, `262-268`: `MPRIS` は `not(any(target_os = "macos", target_os = "ios", target_os = "android"))` で既に iOS を除外済み。
  - `src/media.rs:109-123`, `180-192`, `218-222`: `souvlaki::MediaControls` 呼び出し。前述の `vendor/souvlaki` の iOS 不具合修正または iOS 専用実装への差し替えが必要。
  - `src/media/thumbbar.rs:1-240` (`src/media.rs:4-5` で `#[cfg(windows)]` 限定): Windows 専用。
- **`src/login.rs`・`src/turnstile.rs`**
  - `src/login.rs:83-116`, `129-150`, `153-173`, `193-230`: `Command::new(exe)` による子プロセス起動と `#[cfg(target_os = "macos")]` のみの `WKWebView` Cookie 取得・データストア分離。
  - `src/turnstile.rs:56-85`, `92-139`: `Command::new(exe)` による子プロセス起動と `tao` + `wry`。
  - いずれも iOS では親アプリ内でのモーダル `WKWebView` / `ASWebAuthenticationSession` 表示に書き換えが必要。

### 2.2 `all(unix, not(target_os = "macos"))` 等による iOS 誤爆・代替実装が必要な箇所

iOS は `cfg(unix)` が真かつ `target_os = "macos"` が偽であるため、Linux を意図した `#[cfg(all(unix, not(target_os = "macos")))]` や `#[cfg(unix)]` に iOS が引っかかる箇所が多数存在する。

- **`src/ytdlp.rs`**
  - `src/ytdlp.rs:19-54`: `#[cfg(all(unix, not(target_os = "macos")))]` で `yt-dlp_linux` / `qjs-linux-*` をダウンロードしようとする。
  - `src/ytdlp.rs:208-247`: `Command::new(&bin)` で外部プロセス起動。iOS では外部ダウンロード実行バイナリの起動が禁止されているため、`#[cfg(target_os = "ios")]` で yt-dlp フォールバック自体を無効化（内蔵 QuickJS の `src/jsc.rs` のみ使用）すべき。
- **`src/downloads.rs`**
  - `src/downloads.rs:410-449`: `open_dir` / `show_file` の `#[cfg(all(unix, not(target_os = "macos")))]` が `xdg-open` / `dbus-send` を呼ぶ。iOS では共有シート (`UIActivityViewController`) 等への変更、または無効化が必要。
- **`src/lastfm.rs`**
  - `src/lastfm.rs:326-338`: `open_browser` の `#[cfg(all(unix, not(target_os = "macos")))]` が `xdg-open` を呼ぶ。iOS では `UIApplication.openURL`（`webbrowser` クレート等）へ分岐要。
- **`src/theme.rs`**
  - `src/theme.rs:263-273`: `open_in_editor` の `#[cfg(all(unix, not(target_os = "macos")))]` が `xdg-open` を呼ぶ。
  - `src/theme.rs:607-610`: `system_light()` が iOS で `None` 固定。OS ダークモード追従には `UITraitCollection` 連携要。
  - `src/theme.rs:1261-1269`, `1456-1473`: `font_dirs()` / `CANDIDATES` が `#[cfg(all(unix, not(target_os = "macos")))]` で `/usr/share/fonts/...` を探索。iOS ではアプリバンドル内フォントまたは CoreText への分岐要。
  - `src/theme.rs:1704`: `rubber_band = cfg!(target_os = "macos")` — iOS でもバウンス有効化が自然。
- **`src/awake.rs`**
  - `src/awake.rs:39-42`, `116-177`: macOS は `IOKit` (`IOPMAssertionCreateWithName`)。
  - `src/awake.rs:316-326`: `#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]` で空実装になる。iOS で画面スリープ防止するには `UIApplication.sharedApplication.idleTimerDisabled` の制御が必要。
- **`src/airplay.rs`・`src/airplay/` (`ap2.rs`, `pair.rs`)・`src/chromecast.rs`**
  - `src/airplay.rs:68-120`: `mdns_sd::ServiceDaemon` による自前探索＋`ap2.rs`/`pair.rs` での RTSP/RTP 送信。
  - `src/chromecast.rs:243-258`: `mdns-sd` + `native-tls`。
  - iOS では個人配布時に `com.apple.developer.networking.multicast` エンタイトルメント取得の壁が高いため、自前 AirPlay/Cast を無効化し OS 標準 AirPlay (`AVRoutePickerView`) に委ねる分岐が現実的。
- **`src/audio.rs`**
  - `src/audio.rs:1422-1445`: `device_id()`。iOS では `AVAudioSession` 設定およびオーディオ割り込み復帰との統合が必要。
- **`src/appicon.rs`**
  - `src/appicon.rs:119-160`: Windows 専用。
  - `src/appicon.rs:465-475`: `#[cfg(not(any(windows, target_os = "linux")))]` で `Ok(0)` になるが、iOS では動的アイコン変更に `UIApplication.setAlternateIconName` が必要（個人用なら設定非表示で可）。
- **`src/discord.rs`**
  - `src/discord.rs:12-13`: `discord_rich_presence` を無条件利用。iOS では `#[cfg(not(target_os = "ios"))]` で無効化要。
- **`src/vault.rs`**
  - `src/vault.rs:26`, `179-216`: `#[cfg(any(windows, target_os = "linux", target_os = "macos"))]` のみ `keyring` 利用。iOS では `file` 保存（`data_dir/*.secret`）にフォールバックする（iOS Keychain を使う場合は `target_os = "ios"` 追加）。
- **`src/ytmapi.rs`**
  - `src/ytmapi.rs:628-631`, `662-670`: `localzone::get_local_zone()` + `libc::localtime_r`。iOS サンドボックスでは `NSTimeZone` 等でのフォールバック検討要。
- **`src/update.rs`**
  - `src/update.rs:130-143`, `268-354`: アプリ内自己更新・再起動機能。TestFlight / iOS ではバイナリ差し替え不可のため無効化要。
- **`src/ui/` のデスクトップ前提箇所**
  - `src/ui/mod.rs:42-43` (`set_titlebar_view` は `macos` のみ)
  - `src/ui/titlebar.rs:127-151`, `418-459`, `798-825` (タイトルバー・信号ボタン・ドラッグ移動; iOS では Safe Area / ノッチ配慮が必要)
  - `src/ui/mini.rs:47`, `100-125` (デスクトップ用ミニプレイヤー・ピルウィンドウ)
  - `src/ui/wheel.rs:75`, `99`, `571` (`cfg!(target_os = "macos")` の慣性/ホイール挙動)
  - `src/ui/pages.rs:1937`, `2047-2069`, `2305`, `2540`, `2927`, `3262-3370`, `3474`, `3852-4048` (トレイ、自動起動、OpenGL/wgpu 切替、タイトルバー、ファイルマネージャ等の設定 UI の非表示化・文言調整)
- **既に安全なフォールバックを持つが iOS 向け調整候補の箇所**
  - `src/recognize/capture.rs:147-150`: `Err(Problem::Unsupported)` に落ちる（システム音声のループバック録音は iOS で原理的に不可）。
  - `src/autostart.rs:145-150`, `src/notify.rs:15,85-86`, `src/backdrop.rs:92-95,112-113,183-184`, `src/fullscreen.rs:19-99`, `src/rtss.rs:9-44`: 非対応 OS で no-op に落ちる。
  - `src/deeplink.rs:144-153`: no-op に落ちる（Jam リンクを iOS で受けるには `UIApplicationDelegate` / Universal Links 連携が別途必要）。
  - `src/node.rs:43-44`: `BUILD = None` に落ちる。
  - `src/hotkeys.rs:136-138`, `305`: `global-hotkey` は no-op、修飾キー表示のみ macOS 分岐。
  - `src/proxy.rs:235-250`, `345-371`: カスタムプロキシ設定（`reqwest` 側のみ機能し webview 側分岐なし）。

---

## 3. 調査根拠コマンド・出力の要点

以下は本調査で実行したコマンドと、判定根拠となった出力の抜粋である。

### 3.1 `cargo metadata` / `cargo tree` による解決済みクレートと feature の確認

```text
$ cargo tree -p eframe -e features --depth 1
eframe v0.37.0
├── egui-winit v0.37.0
├── egui_glow v0.37.0
├── egui_system_font_provider v0.37.0
...
├── egui-wgpu feature "capture"
├── egui-wgpu feature "winit"
...
├── glow feature "default"
├── glutin feature "egl"
├── glutin feature "wgl"
├── glutin-winit feature "egl"
└── glutin-winit feature "wgl"
```

```text
$ cargo tree -p rodio -p rquickjs -p openh264 -p reqwest -p tokio-tungstenite -p souvlaki --depth 2
openh264 v0.8.1
├── openh264-sys2 v0.8.1
│   [build-dependencies]
│   ├── cc v1.6.0
│   ├── nasm-rs v0.3.2
...
reqwest v0.12.28
...
├── hyper-tls v0.6.0
│   ├── native-tls v0.2.18
...
rodio v0.22.2
├── cpal v0.17.3
...
rquickjs v0.14.0
└── rquickjs-core v0.14.0
    └── rquickjs-sys v0.14.0
souvlaki v0.8.3 (.../vendor/souvlaki)
```

### 3.2 解決済みクレートソース内の iOS 対応状況の確認

- **`glutin-0.32.3/build.rs` & `src/lib.rs:27-28`**:
```rust
// glutin-0.32.3/build.rs
egl_backend: { all(feature = "egl", any(windows, unix), not(apple), not(wasm_platform)) },
cgl_backend: { all(macos_platform, not(wasm_platform)) },

// glutin-0.32.3/src/lib.rs:27-28
#[cfg(all(not(egl_backend), not(glx_backend), not(wgl_backend), not(cgl_backend)))]
compile_error!("Please select at least one api backend");
```

- **`rquickjs-sys-0.14.0/src/bindings/`**:
```text
$ ls ~/.cargo/registry/src/.../rquickjs-sys-0.14.0/src/bindings/ | grep -E "apple|ios"
aarch64-apple-darwin.rs
x86_64-apple-darwin.rs
```
（`aarch64-apple-ios.rs` / `aarch64-apple-ios-sim.rs` が存在しないため、`bindgen` feature なしでは `rquickjs-sys-0.14.0/src/lib.rs:19-20` の `include!` が失敗する。）

- **`openh264-sys2-0.8.1/build.rs:138-144`**:
```rust
match target.arch {
    // for now, we only support building asm with nasm
    // and nasm only supports x86 and x86_64
    X86_64 | X86 => {}
    _ => return None,
}
```

- **`vendor/souvlaki/src/platform/macos/mod.rs:321-337`**:
```rust
#[cfg(target_os = "ios")]
unsafe fn load_image_from_url(url: &str) -> (id, CGSize) {
    let image_data = fs::read(&url).unwrap();
    let base64_data = base64::encode(image_data);
```
（`vendor/souvlaki/Cargo.toml` の `base64 = "0.22.1"` では `base64::encode` が存在せずコンパイルエラー、かつ `https://` URL でパニック。）

- **`tray-icon-0.26.1/src/platform_impl/mod.rs` & `rfd-0.17.2/src/backend.rs`**:
  いずれのファイルも `windows` / `linux` 系 / `macos`（`rfd` は +`wasm32`）の分岐しかなく、`target_os = "ios"` ではコンパイルエラーとなることを確認。

### 3.3 `src/` モジュール間の結合度調査

```text
$ rg -n "egui|eframe|winit|tao|wry|tray|rfd|souvlaki" src/backend.rs src/ytm.rs src/ytmapi.rs src/stream.rs src/audio.rs src/lyrics.rs src/jsc.rs src/webmusic.rs
src/ytmapi.rs:209:    /// Pausing on every refusal made one stray 403 hold up the whole app for seconds.
src/ytmapi.rs:688:    fn stray_refusals_dont_pause_everything() {
src/audio.rs:58:    /// in the UI, which may not draw a frame while the window is in the tray.
src/audio.rs:812:    /// (its 95th percentile, past any stray peak): a quiet song's last decay is still
```
コアロジック（`backend.rs`, `ytm.rs`, `ytmapi.rs`, `stream.rs`, `audio.rs`, `lyrics.rs`, `jsc.rs`, `webmusic.rs` 等）は **UI・ウィンドウクレート (`egui` / `eframe` / `winit` / `tao` / `wry` / `tray-icon` / `rfd` / `souvlaki`) へのコード上の依存を持たない**（行数: `src/ui/*.rs` 合計 43,758 行に対し、コア主要 6 ファイル `backend.rs` / `audio.rs` / `ytm.rs` / `ytmapi.rs` / `stream.rs` / `lyrics.rs` 合計 15,157 行）。

---

## 4. 推奨実装方針の比較と結論

### 案A: コアロジックを Rust `staticlib` として切り出し、SwiftUI / UIKit ネイティブシェルから FFI で呼び出す

- **構成**:
  - Rust 側 (`ytm-core` クレート等): `ytm`, `ytmapi`, `innertube`, `webmusic`, `jsc` (`rquickjs` + `bindgen`), `stream`, `audio` (DSP/デコード), `lyrics`, `scrobble`, `cache`, `backend` 相当を UI 非依存ライブラリ (`crate-type = ["staticlib"]`) として切り出し、`uniffi` または C ABI で Swift へ公開（XCFramework 化）。
  - iOS 側 (Swift / SwiftUI): 画面 UI、ログイン/Turnstile 用モーダル `WKWebView`、`AVAudioSession`（バックグラウンド再生・割り込み復帰）、`MPNowPlayingInfoCenter` / `MPRemoteCommandCenter`（ロック画面・コントロールセンター）、`AVRoutePickerView`（OS 標準 AirPlay）を担当。
- **メリット**:
  1. **iOS プラットフォーム統合が破綻しない**: バックグラウンド音声再生、ロック画面操作・カバーアート、AirPlay（マルチキャスト権限申請不要）、`WKWebView` ログイン・Cookie 取得を Apple 純正 API で素直かつ確実に実装できる。
  2. **デスクトップ専用クレート問題を丸ごと回避できる**: `eframe`, `winit`, `tao`, `wry`, `tray-icon`, `rfd`, `global-hotkey`, `souvlaki`, `discord-rich-presence` を iOS ビルドから完全に排除できる。
  3. **既存のコア層がすでに UI 非依存**: 上記 grep の通り、`backend.rs` / `ytm.rs` / `stream.rs` / `audio.rs` / `lyrics.rs` / `jsc.rs` は `egui` 等を一切 import していないため、コア分離の作業量が比較的低い（`model.rs` / `art.rs` / `preset.rs` 等の一部の `egui::Color32` 等を汎用型に置換する程度）。
  4. **モバイル UX・省電力性に優れる**: iPhone の縦画面・Safe Area・Dynamic Island・ソフトキーボード・ジェスチャーに自然な UI を少ない行数で組め、`wgpu` 常時描画よりバッテリー消費を抑えられる。
- **デメリット**:
  1. `src/ui/`（約 43,758 行）の資産をそのまま流用できず、iOS 向けの画面（ホーム、検索、ライブラリ、プレイヤー、キュー、歌詞など）を SwiftUI で新規作成する必要がある。
  2. Rust ⇔ Swift 間の FFI 境界（型変換、非同期コールバック、XCFramework ビルドスクリプト）の構築が初回のみ必要。

---

### 案B: `eframe` / `egui` / `winit` をそのまま iOS ターゲット向けにビルドし、UI も含めて Rust 側で動かす

- **構成**:
  - `Cargo.toml` で `eframe` の `glow` / `wayland` / `x11` を外して `wgpu` (Metal) のみにし、`tray-icon`・`rfd`・`discord-rich-presence`・`ytdlp` 等を `#[cfg(not(target_os = "ios"))]` で無効化、`rquickjs` に `bindgen` を有効化、`souvlaki` や `renderer.rs` 等を修正して `aarch64-apple-ios` でビルドする。
- **メリット**:
  1. 既存の `src/ui/`（約 43,758 行）の画面ロジックやカスタム歌詞表示 (`karaoke.rs` 等) を直接再利用できる。
  2. アプリ本体ロジックの大部分を Rust 単一言語で維持できる。
- **デメリット**:
  1. **結局 Swift / Objective-C コードが不可欠**: `login.rs` / `turnstile.rs` の子プロセス `tao`+`wry` が動かないため `WKWebView` モーダルを UIKit 上に表示するネイティブ橋渡し、`souvlaki` の修正/置換、`AVAudioSession` 設定と割り込み制御、`UIApplication` ライフサイクル（バックグラウンド移行時の Metal 描画停止を誤ると OS に強制終了される）の実装が必須。しかも `eframe` / `winit` が `UIApplicationMain` を独占するため、標準的な UIKit/SwiftUI との混在・画面重ね合わせの難易度が逆に高い。
  2. **デスクトップ前提 UI のモバイル改修コストが重い**: `MIN_SIZE = 760x480`・マウスホバー・右クリックメニュー・サイドバー・タイトルバー前提の 4.3 万行の UI を iPhone の狭小縦画面・タッチ操作・Safe Area・仮想キーボード連動に対応させる手間が大きく、実用的操作感にするだけで大改修になる。
  3. **メモリ・電力・保守負債**: `wgpu` 描画は iOS でメモリ・バッテリー負荷が高く、さらに `eframe` の `glow` 機能や `shader.rs` のフロストガラス効果も失われる。

---

### 結論（個人使用・TestFlight 配布における推奨方針）

**案A（コアロジックの `staticlib` 切り出し + SwiftUI ネイティブシェル）を強く推奨する。**

一見すると案Bの方が既存 UI（4.3 万行）を再利用でき近道に見えるが、実際には **iOS では音楽アプリとしての生命線であるバックグラウンド再生（`AVAudioSession`）・ロック画面/コントロールセンター（`souvlaki` 破損）・WebView 認証（子プロセス不可）・Safe Area と縦画面 UX** がネックとなり、案Bでも Swift/ObjC 統合と大規模 UI 改修の両方が必要になる。個人開発で「実際に毎日使える品質のアプリを TestFlight で配布し維持する」ゴールに対しては、UI 非依存に設計されている既存コア（`ytm` / `ytmapi` / `jsc` / `stream` / `audio` / `lyrics`）だけを抜き出して `ytm-core` (`staticlib`) とし、iOS 固有のシステム連携と画面は SwiftUI で最小限（MVP: Google 認証・ホーム/検索・再生/キュー・Now Playing・歌詞）から組む **案A** の方が手戻りが少なく現実的である。

#### 推奨ステップ（案A を採る場合）
1. **macOS 上での最小検証**: `rquickjs` (`bindgen` 有効化) + `ytm` / `ytmapi` / `stream` / `rodio` (`cpal` CoreAudio iOS) を `aarch64-apple-ios` / `aarch64-apple-ios-sim` 向けにクロスビルド確認（`rustls-tls` 切り替えも併せて検証）。
2. **コアクレート (`ytm-core`) 分離**: `Cargo.toml` をワークスペース化し、`model.rs` / `art.rs` 等の軽微な `egui` 型依存を切り離して `staticlib` + FFI（`uniffi` 等）を構築。
3. **SwiftUI シェル MVP 実装**: `WKWebView` ログイン（Cookie 抽出）、`AVAudioSession` バックグラウンド再生、`MPNowPlayingInfoCenter` / `MPRemoteCommandCenter`、`AVRoutePickerView`（AirPlay）を実装し TestFlight へ配布。
