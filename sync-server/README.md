# ytm-rs 同期サーバー

「確定したキュー」と再生位置を端末間で引き継ぐための、このフォーク専用の小さな Cloudflare Worker です
（Jam 用の `server/` とは無関係です）。依存パッケージはありません。

## Free プランの確認

Cloudflare ダッシュボードの **Workers & Pages → Plans** が **Free** になっていることを確認してください。
保存には Free プランで使える SQLite バックエンドの Durable Objects を使います。

## デプロイ

```sh
cd sync-server
npx wrangler login
npx wrangler deploy
npx wrangler secret put SYNC_TOKEN   # 推測できない長い文字列を入力
```

`SYNC_TOKEN` は `openssl rand -hex 32` などで作れます。デプロイからトークン設定までの間も、未設定の `/state` は 503 を返して安全に拒否します。

## ytm-rs の設定

同期したいすべての端末の **Settings › Playback** で次を入力します。

- **同期サーバーの URL**: デプロイ時に表示された `https://ytm-rs-sync.<サブドメイン>.workers.dev`
- **同期トークン**: `SYNC_TOKEN` に設定した値

送る側は「このデバイスの再生を他のデバイスへ送る」、受け取る側は「他のデバイスからキューを引き継ぐ」を
オンにしてください。

## テスト

リポジトリのルートから実行します。

```sh
node --test sync-server/test/index.test.mjs
```
