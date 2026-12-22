import assert from "node:assert/strict";
import { afterEach, beforeEach, mock, test } from "node:test";

import appPage from "../api/kick/app.js";
import revokePage from "../api/kick/revoke.js";
import tokenPage from "../api/kick/token.js";

const ID = "01ABCDEFGHJKMNPQRSTVWXYZ01";
const SECRET = "not-a-real-secret";

let asked, logged, kickSays;

beforeEach(() => {
  process.env.KICK_CLIENT_ID = ` ${ID}\n`;
  process.env.KICK_CLIENT_SECRET = `${SECRET}\n`;
  asked = [];
  logged = [];
  kickSays = () => Response.json({});
  mock.method(globalThis, "fetch", async (url, init) => {
    asked.push({ url, ...init, form: Object.fromEntries(init.body) });
    return kickSays(init);
  });
  for (const level of ["log", "info", "warn", "error"]) {
    mock.method(console, level, (...words) => logged.push(words.join(" ")));
  }
});
afterEach(() => mock.restoreAll());

async function call(page, body, init = {}) {
  const response = await page.fetch(
    new Request("https://server.test/", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: typeof body === "string" ? body : JSON.stringify(body),
      ...init,
    })
  );
  assert.equal(response.headers.get("Cache-Control"), "no-store");
  assert.equal(response.headers.get("Access-Control-Allow-Origin"), null);
  return {
    status: response.status,
    headers: response.headers,
    body: await response.json(),
  };
}
const get = (page) => call(page, null, { method: "GET", body: null });

test("hands out the client ID, not the secret", async () => {
  const { status, body } = await get(appPage);
  assert.equal(status, 200);
  assert.deepEqual(body, { client_id: ID });
});

test("trades a code for a login", async () => {
  kickSays = () =>
    Response.json({
      access_token: "access",
      token_type: "Bearer",
      refresh_token: "refresh",
      expires_in: "7200",
      scope: "user:read chat:write",
      other: "thing",
    });
  const { status, body } = await call(tokenPage, {
    code: "the-code",
    code_verifier: "the-verifier",
    redirect_uri: "https://elsewhere.test",
    grant_type: "client_credentials",
    client_id: "another",
  });
  assert.equal(status, 200);
  assert.deepEqual(body, {
    access_token: "access",
    refresh_token: "refresh",
    expires_in: 7200,
    scope: "user:read chat:write",
  });
  const [{ url, form, redirect }] = asked;
  assert.equal(url, "https://id.kick.com/oauth/token");
  assert.equal(redirect, "manual");
  assert.deepEqual(form, {
    grant_type: "authorization_code",
    code: "the-code",
    code_verifier: "the-verifier",
    redirect_uri: "http://localhost:38275",
    client_id: ID,
    client_secret: SECRET,
  });
  assert.deepEqual(logged, []);
});

test("renews a login", async () => {
  kickSays = () => Response.json({ access_token: "new", expires_in: 60 });
  const { status, body } = await call(tokenPage, { refresh_token: "old" });
  assert.equal(status, 200);
  assert.deepEqual(body, { access_token: "new", expires_in: 60, scope: "" });
  assert.deepEqual(asked[0].form, {
    grant_type: "refresh_token",
    refresh_token: "old",
    client_id: ID,
    client_secret: SECRET,
  });
});

test("ends a login", async () => {
  kickSays = () => new Response(null);
  const { status, body } = await call(revokePage, { refresh_token: "old" });
  assert.equal(status, 200);
  assert.deepEqual(body, {});
  const [{ url, form, headers }] = asked;
  assert.equal(url, "https://id.kick.com/oauth/revoke");
  assert.deepEqual(form, { token: "old", token_type_hint: "refresh_token" });
  assert.equal(headers.Authorization, `Basic ${btoa(`${ID}:${SECRET}`)}`);
});

test("ends a login that Kick doesn't end at once", async () => {
  // Kick's 503 says to ask again, and only that.
  const cases = [
    [[503, 200], 200, 2],
    [[503, 503, 200], 504, 2],
    [[500, 200], 504, 1],
    [[400], 502, 1],
  ];
  for (const [answers, status, requests] of cases) {
    asked = [];
    kickSays = () => new Response("{}", { status: answers.shift() });
    const answer = await call(revokePage, { refresh_token: "old" });
    assert.equal(answer.status, status);
    assert.equal(asked.length, requests);
  }
  // Not a login of this app, so there is nothing to end.
  kickSays = () =>
    Response.json({ error: "unauthorized_client" }, { status: 400 });
  const foreign = await call(revokePage, { refresh_token: "old" });
  assert.equal(foreign.status, 200);
  assert.deepEqual(foreign.body, {});
});

test("doesn't wait for a request that never ends", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let cancelled = false;
  const body = new ReadableStream({
    start: (stream) => stream.enqueue(new TextEncoder().encode('{"a":')),
    cancel: () => {
      cancelled = true;
    },
  });
  const answer = call(tokenPage, null, { body, duplex: "half" });
  await new Promise(setImmediate);
  t.mock.timers.tick(5_000);
  assert.equal((await answer).status, 400);
  assert.ok(cancelled);
  assert.deepEqual(asked, []);
});

test("asks Kick nothing for a request it can't use", async () => {
  const bodies = [
    "",
    "null",
    "[]",
    '"text"',
    "{",
    {},
    { code: "a" },
    { code_verifier: "a" },
    { code: "a", code_verifier: "" },
    { code: "a b", code_verifier: "a" },
    { code: ["a"], code_verifier: "a" },
    { code: "a", code_verifier: "a", refresh_token: "a" },
    { refresh_token: "" },
    { refresh_token: 7 },
    { refresh_token: "a\n" },
    { refresh_token: "a".repeat(4097) },
  ];
  for (const body of bodies) {
    const { status, body: said } = await call(tokenPage, body);
    assert.equal(status, 400, JSON.stringify(body));
    assert.deepEqual(said, { error: "bad_request" });
  }
  assert.equal((await call(revokePage, {})).status, 400);
  const large = { refresh_token: "a", more: "a".repeat(9000) };
  assert.equal((await call(tokenPage, large)).status, 413);
  assert.deepEqual(asked, []);
});

test("other sites' pages can't use it", async () => {
  // What a page can send without asking first.
  for (const type of ["text/plain", "application/x-www-form-urlencoded"]) {
    const headers = { "Content-Type": type };
    const { status } = await call(
      tokenPage,
      { refresh_token: "a" },
      { headers }
    );
    assert.equal(status, 415);
  }
  const { status, headers } = await call(tokenPage, null, {
    method: "OPTIONS",
    body: null,
  });
  assert.equal(status, 405);
  assert.equal(headers.get("Allow"), "POST");
  assert.equal((await get(tokenPage)).status, 405);
  assert.equal((await get(revokePage)).status, 405);
  assert.equal((await call(appPage, {})).status, 405);
  assert.deepEqual(asked, []);
});

test("does nothing until it is set up right", async () => {
  const wrong = [
    [undefined, undefined],
    [ID, undefined],
    [ID, " "],
    [undefined, SECRET],
    // Swapped.
    [SECRET, ID],
    [ID, ID],
    ["a".repeat(64), "b".repeat(64)],
  ];
  for (const [id, secret] of wrong) {
    delete process.env.KICK_CLIENT_ID;
    delete process.env.KICK_CLIENT_SECRET;
    if (id) process.env.KICK_CLIENT_ID = id;
    if (secret) process.env.KICK_CLIENT_SECRET = secret;
    for (const { status, body } of [
      await get(appPage),
      await call(tokenPage, { refresh_token: "a" }),
      await call(revokePage, { refresh_token: "a" }),
    ]) {
      assert.equal(status, 503);
      assert.deepEqual(body, { error: "not_configured" });
    }
  }
  assert.deepEqual(asked, []);
});

test("says what went wrong at Kick, in its own words", async () => {
  const cases = [
    [400, { error: "invalid_grant" }, 401, "expired", "invalid_grant"],
    [401, { error: "invalid_grant" }, 401, "expired", "invalid_grant"],
    [401, { error: "invalid_client" }, 502, "bad_app", "invalid_client"],
    [
      400,
      { error: "unauthorized_client" },
      502,
      "bad_app",
      "unauthorized_client",
    ],
    [400, { error: "Invalid request" }, 502, "refused", "other"],
    [401, {}, 502, "refused", "other"],
    [302, {}, 502, "refused", "other"],
    [408, {}, 504, "no_answer", "other"],
    [500, { error: "invalid_grant" }, 504, "no_answer", "invalid_grant"],
    [503, {}, 504, "no_answer", "other"],
  ];
  for (const [kick, said, status, error, reason] of cases) {
    logged = [];
    kickSays = () =>
      Response.json({ ...said, error_description: "s3cret" }, { status: kick });
    const answer = await call(tokenPage, { refresh_token: "s3cret" });
    assert.equal(answer.status, status, JSON.stringify([kick, said]));
    assert.deepEqual(answer.body, { error, kick });
    assert.deepEqual(logged, [`token: ${error} (Kick: ${kick} ${reason})`]);
  }
});

test("passes on when Kick wants it slower", async () => {
  for (const [said, expected] of [
    ["30", "30"],
    ["soon", null],
    [null, null],
  ]) {
    const headers = said ? { "Retry-After": said } : {};
    kickSays = () => new Response("<html>", { status: 429, headers });
    const answer = await call(tokenPage, { refresh_token: "a" });
    assert.equal(answer.status, 429);
    assert.deepEqual(answer.body, { error: "slow_down", kick: 429 });
    assert.equal(answer.headers.get("Retry-After"), expected);
  }
});

test("answers when Kick doesn't, or not with a login", async () => {
  kickSays = () => {
    throw new TypeError("fetch failed: s3cret");
  };
  const silent = await call(tokenPage, { refresh_token: "s3cret" });
  assert.equal(silent.status, 504);
  assert.deepEqual(silent.body, { error: "no_answer" });

  for (const said of ["<html>s3cret", "null", "[]", '{"access_token":""}']) {
    kickSays = () => new Response(said);
    const odd = await call(tokenPage, { refresh_token: "s3cret" });
    assert.equal(odd.status, 502);
    assert.deepEqual(odd.body, { error: "bad_answer" });
  }

  kickSays = () => {
    // Not something `fetch` gives, so a bug here.
    return null;
  };
  const broken = await call(tokenPage, { refresh_token: "s3cret" });
  assert.equal(broken.status, 500);
  assert.deepEqual(broken.body, { error: "broken" });
  assert.ok(!logged.join().includes("s3cret"), logged.join());
});
