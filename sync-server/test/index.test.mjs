import test from "node:test";
import assert from "node:assert/strict";
import { handleDoFetch, handleWorkerFetch, validateState, timingSafeEqual, MAX_BODY } from "../src/core.mjs";

const state = (over = {}) => ({ tracks: [{ id: "a" }, { id: "b" }], index: 1, updated_at: 100, device_id: "dev", ...over });

function env(token = "secret") {
  const map = new Map();
  const storage = { get: async (k) => map.get(k), put: async (k, v) => void map.set(k, v) };
  return {
    SYNC_TOKEN: token,
    SYNC_STATE: { idFromName: (n) => n, get: () => ({ fetch: (r) => handleDoFetch(storage, r) }) },
  };
}

function call(e, method, { token = "secret", body, path = "/state", headers = {} } = {}) {
  const h = { ...headers };
  if (token !== null) h.Authorization = `Bearer ${token}`;
  const text = body === undefined || typeof body === "string" ? body : JSON.stringify(body);
  return handleWorkerFetch(new Request(`https://x.test${path}`, { method, headers: h, body: text }), e);
}

test("validateState", () => {
  assert.equal(validateState(state()).ok, true);
  assert.equal(validateState(state()).state.position_ms, 0);
  assert.equal(validateState(state({ source: null })).ok, true);
  assert.equal(validateState(state({ source: { Playlist: "p" } })).ok, true);
  const bad = [
    { tracks: [] },
    { tracks: Array.from({ length: 201 }, () => ({ id: "a" })) },
    { tracks: [{ id: "" }] },
    { tracks: [null] },
    { index: 2 },
    { index: -1 },
    { index: 0.5 },
    { position_ms: -1 },
    { updated_at: 0 },
    { device_id: "" },
    { device_id: "x".repeat(65) },
    { source: "p" },
    { updated_at: 2 ** 53 },
    { position_ms: 2 ** 53 },
  ];
  for (const over of bad) assert.equal(validateState(state(over)).ok, false, JSON.stringify(over).slice(0, 80));
  assert.equal(validateState(null).ok, false);
});

test("timingSafeEqual", async () => {
  assert.equal(await timingSafeEqual("abc", "abc"), true);
  assert.equal(await timingSafeEqual("abc", "abd"), false);
  assert.equal(await timingSafeEqual("abc", "abcd"), false);
  assert.equal(await timingSafeEqual("", "abc"), false);
});

test("routes", async () => {
  const e = env();
  const root = await call(e, "GET", { path: "/", token: null });
  assert.equal(await root.text(), "ytm-rs sync server");
  assert.equal((await call(e, "GET", { path: "/nope" })).status, 404);
  assert.equal((await call(e, "DELETE")).status, 405);
});

test("fails closed without a token, and rejects a wrong one", async () => {
  for (const token of [undefined, ""]) {
    const e = { ...env(), SYNC_TOKEN: token };
    assert.equal((await call(e, "GET")).status, 503);
    assert.equal((await call(e, "PUT", { body: state() })).status, 503);
  }
  for (const token of [null, "wrong"]) {
    assert.equal((await call(env(), "GET", { token })).status, 401);
    assert.equal((await call(env(), "PUT", { token, body: state() })).status, 401);
  }
});

test("stores and returns, without going back to an older state", async () => {
  const e = env();
  assert.equal((await call(e, "GET")).status, 204);
  assert.deepEqual(await (await call(e, "PUT", { body: state() })).json(), { stored: true });
  assert.deepEqual(await (await call(e, "PUT", { body: state({ updated_at: 99, index: 0 }) })).json(), { stored: false });
  const got = await call(e, "GET");
  assert.equal(got.status, 200);
  assert.equal(got.headers.get("Content-Type"), "application/json");
  assert.deepEqual(await got.json(), { ...state(), position_ms: 0 });
  assert.deepEqual(await (await call(e, "PUT", { body: state({ index: 0 }) })).json(), { stored: true });
});

test("rejects large and malformed bodies", async () => {
  const e = env();
  assert.equal((await call(e, "PUT", { body: "x".repeat(MAX_BODY + 1) })).status, 413);
  assert.equal((await call(e, "PUT", { body: "{}", headers: { "Content-Length": String(MAX_BODY + 1) } })).status, 413);
  assert.equal((await call(e, "PUT", { body: "{" })).status, 400);
  assert.equal((await call(e, "PUT", { body: state({ index: 9 }) })).status, 400);
  assert.equal((await call(e, "GET")).status, 204);
});

test("a slower, older PUT does not overwrite a newer one", async () => {
  const e = env();
  let release;
  const gate = new Promise((resolve) => (release = resolve));
  const stub = e.SYNC_STATE.get();
  const older = stub.fetch({ method: "PUT", json: () => gate.then(() => state({ updated_at: 1 })) });
  await stub.fetch({ method: "PUT", json: async () => state({ updated_at: 2 }) });
  release();
  assert.deepEqual(await (await older).json(), { stored: false });
});
