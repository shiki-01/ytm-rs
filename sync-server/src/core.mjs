// ytm-rs の確定キュー同期サーバー の本体。Workers の外 (node --test) でも読み込める。

export const MAX_BODY = 256 * 1024;
export const MAX_TRACKS = 200;
const MAX_DEVICE_ID = 64;

const isObject = (v) => typeof v === "object" && v !== null && !Array.isArray(v);

/** 検証して `{ ok: true, state }` か `{ ok: false, error }` を返す。 */
export function validateState(data) {
  const fail = (error) => ({ ok: false, error });
  if (!isObject(data)) return fail("body must be an object");
  const { tracks, index, position_ms = 0, updated_at, device_id, source } = data;
  if (!Array.isArray(tracks) || tracks.length === 0 || tracks.length > MAX_TRACKS) return fail("invalid tracks");
  if (!tracks.every((t) => isObject(t) && typeof t.id === "string" && t.id !== "")) return fail("invalid track");
  if (!Number.isSafeInteger(index) || index < 0 || index >= tracks.length) return fail("invalid index");
  if (!Number.isSafeInteger(position_ms) || position_ms < 0) return fail("invalid position_ms");
  if (!Number.isSafeInteger(updated_at) || updated_at <= 0) return fail("invalid updated_at");
  if (typeof device_id !== "string" || device_id === "" || device_id.length > MAX_DEVICE_ID) return fail("invalid device_id");
  if (source !== undefined && source !== null && !isObject(source)) return fail("invalid source");
  return { ok: true, state: { ...data, position_ms } };
}

/** 長さや内容によって所要時間が変わらない比較 (両者の SHA-256 同士を比べる)。 */
export async function timingSafeEqual(a, b) {
  const digest = async (s) => new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(s)));
  const [x, y] = await Promise.all([digest(a), digest(b)]);
  let diff = 0;
  for (let i = 0; i < x.length; i++) diff |= x[i] ^ y[i];
  return diff === 0;
}

/** 本文を `limit` バイトまで読む。超えた時点で打ち切って `null`。 */
export async function readLimited(request, limit) {
  if (Number(request.headers.get("Content-Length") ?? 0) > limit) return null;
  if (!request.body) return "";
  const reader = request.body.getReader();
  const decoder = new TextDecoder();
  let size = 0;
  let text = "";
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return text + decoder.decode();
    size += value.byteLength;
    if (size > limit) {
      await reader.cancel();
      return null;
    }
    text += decoder.decode(value, { stream: true });
  }
}

const reply = (status, body = null, headers = {}) => new Response(body, { status, headers });
const json = (value) => reply(200, JSON.stringify(value), { "Content-Type": "application/json", "Cache-Control": "no-store" });

/** Worker 側: ルーティング、認証、検証。 */
export async function handleWorkerFetch(request, env) {
  const { pathname } = new URL(request.url);
  const method = request.method;
  if (pathname === "/") return method === "GET" ? reply(200, "ytm-rs sync server") : reply(405, null, { Allow: "GET" });
  if (pathname !== "/state") return reply(404, "not found");
  if (method !== "GET" && method !== "PUT") return reply(405, null, { Allow: "GET, PUT" });

  // トークン未設定のまま公開されないよう、拒否する側に倒す。
  if (!env.SYNC_TOKEN) return reply(503, "SYNC_TOKEN is not set");
  const auth = request.headers.get("Authorization") ?? "";
  const token = auth.startsWith("Bearer ") ? auth.slice(7) : "";
  if (!(await timingSafeEqual(token, env.SYNC_TOKEN))) return reply(401, "unauthorized");

  const stub = env.SYNC_STATE.get(env.SYNC_STATE.idFromName("default"));
  if (method === "GET") return stub.fetch(new Request(request.url));

  const text = await readLimited(request, MAX_BODY);
  if (text === null) return reply(413, "payload too large");
  let data;
  try {
    data = JSON.parse(text);
  } catch {
    return reply(400, "invalid JSON");
  }
  const checked = validateState(data);
  if (!checked.ok) return reply(400, checked.error);
  return stub.fetch(new Request(request.url, { method: "PUT", body: JSON.stringify(checked.state) }));
}

/** Durable Object 側の保存処理。認証と検証は Worker で済んでいる。 */
export async function handleDoFetch(storage, request) {
  if (request.method === "GET") {
    const state = await storage.get("state");
    return state ? json(state) : reply(204);
  }
  // 本文を読み切ってから保存済みの値を読む。get と put の間にストレージ以外の await を
  // 挟むと、その間に別の PUT が割り込める。
  const incoming = await request.json();
  const existing = await storage.get("state");
  // 古い端末が後から送ってきても巻き戻さない。
  if (existing && incoming.updated_at < existing.updated_at) return json({ stored: false });
  await storage.put("state", incoming);
  return json({ stored: true });
}
