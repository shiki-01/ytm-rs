// ytm-rs の確定キュー同期サーバー (Cloudflare Workers)。依存パッケージなし。

import { DurableObject } from "cloudflare:workers";

import { handleDoFetch, handleWorkerFetch } from "./core.mjs";

export default { fetch: handleWorkerFetch };

export class SyncState extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
  }

  fetch(request) {
    return handleDoFetch(this.ctx.storage, request);
  }
}
