// Kick's sign-in needs the secret of the app that was registered with Kick,
// and a secret inside a program anyone can download isn't one. So the secret
// lives here, and this does the three requests that need it.
//
// Logins pass through and are never kept: nothing here stores anything, and
// what is logged is never more than which request it was and how it ended.

const KICK = "https://id.kick.com";
/** Where Kick sends the browser: `REDIRECT_URI` in `chatterino-kick-api`. */
const REDIRECT_URI = "http://localhost:38275";
/** How long Kick may take for one request here, all tries together. */
const KICK_MS = 10_000;
/** How long the app may take to send its request. */
const BODY_MS = 5_000;
const MAX_BODY = 8 * 1024;

/** What Kick can say is wrong. Anything else is logged as "other". */
const KICK_ERRORS = [
  "invalid_client",
  "invalid_grant",
  "invalid_request",
  "invalid_scope",
  "unauthorized_client",
  "unsupported_grant_type",
];

/** An answer other than success. The app goes by `code`. */
class Refusal extends Error {
  constructor(status, code, extra = {}) {
    super(code);
    Object.assign(this, { status, code, ...extra });
  }
}

/**
 * `GET`: the client ID, to check that this is set up. The app doesn't ask: it
 * has the ID itself, so that nobody who takes this address over can put their
 * own Kick app in its place.
 */
export function app(request) {
  return answer("app", request, "GET", () => ({
    client_id: credentials().id,
  }));
}

/**
 * `POST {code, code_verifier}`: a login for what the browser came back with.
 * `POST {refresh_token}`: a new login for an old one.
 */
export function token(request) {
  return answer("token", request, "POST", async () => {
    const { id, secret } = credentials();
    const body = await read(request);
    if ("code" in body === "refresh_token" in body) {
      throw new Refusal(400, "bad_request");
    }
    const grant =
      "code" in body
        ? {
            grant_type: "authorization_code",
            code: text(body.code),
            code_verifier: text(body.code_verifier),
            redirect_uri: REDIRECT_URI,
          }
        : {
            grant_type: "refresh_token",
            refresh_token: text(body.refresh_token),
          };
    const response = await ask("/oauth/token", {
      ...grant,
      client_id: id,
      client_secret: secret,
    });
    return login(await response.json().catch(() => null));
  });
}

/** `POST {refresh_token}`: ends a login. */
export function revoke(request) {
  return answer("revoke", request, "POST", async () => {
    const { id, secret } = credentials();
    const body = await read(request);
    const form = {
      token: text(body.refresh_token),
      token_type_hint: "refresh_token",
    };
    const headers = { Authorization: `Basic ${btoa(`${id}:${secret}`)}` };
    const signal = AbortSignal.timeout(KICK_MS);
    const end = () => ask("/oauth/revoke", form, headers, signal);
    try {
      // Kick's 503 means that the login still works, and to ask again.
      await end().catch((error) => {
        if (error.kick !== 503) throw error;
        return end();
      });
    } catch (error) {
      // It is another Kick app's login: one from before the app here was
      // replaced, which is as good as ended.
      if (error.reason !== "unauthorized_client") throw error;
    }
    return {};
  });
}

async function answer(name, request, method, handle) {
  try {
    if (request.method !== method) {
      throw new Refusal(405, "bad_method", { allow: method });
    }
    return json(200, await handle());
  } catch (error) {
    // Only ever a fixed text: an error's own words could quote a login.
    const { status, code, allow, kick, reason, retryAfter } =
      error instanceof Refusal ? error : new Refusal(500, "broken");
    if (status >= 500 || kick) {
      const said = kick ? ` (Kick: ${kick} ${reason})` : "";
      console.error(`${name}: ${code}${said}`);
    }
    return json(
      status,
      { error: code, ...(kick && { kick }) },
      {
        ...(allow && { Allow: allow }),
        ...(retryAfter && { "Retry-After": retryAfter }),
      }
    );
  }
}

function json(status, body, headers = {}) {
  return Response.json(body, {
    status,
    headers: {
      ...headers,
      "Cache-Control": "no-store",
      "X-Content-Type-Options": "nosniff",
    },
  });
}

/** The Kick app, from the project's environment variables. */
function credentials() {
  const id = process.env.KICK_CLIENT_ID?.trim() ?? "";
  const secret = process.env.KICK_CLIENT_SECRET?.trim() ?? "";
  // The client ID is public and `app` hands it out, so be sure that the
  // two weren't swapped: Kick's client IDs are ULIDs, its secrets aren't.
  const isId = (value) => /^[0-9A-HJKMNP-TV-Z]{26}$/.test(value);
  if (!isId(id) || !isPlain(secret) || isId(secret)) {
    throw new Refusal(503, "not_configured");
  }
  return { id, secret };
}

/** The JSON object in the request. */
async function read(request) {
  // A web page can't send this type to another site without asking first,
  // and that question is refused as a bad method.
  const type = request.headers.get("Content-Type") ?? "";
  if (type.split(";")[0].trim().toLowerCase() !== "application/json") {
    throw new Refusal(415, "bad_request");
  }
  const body = await readBody(request);
  try {
    const value = JSON.parse(body);
    if (value && typeof value === "object" && !Array.isArray(value)) {
      return value;
    }
  } catch {
    // Not JSON.
  }
  throw new Refusal(400, "bad_request");
}

/** The request's body, unless it is too long or takes too long to come. */
async function readBody(request) {
  const reader = request.body?.getReader();
  if (!reader) {
    return "";
  }
  const late = setTimeout(() => reader.cancel().catch(() => {}), BODY_MS);
  const decoder = new TextDecoder();
  let body = "";
  let length = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) {
        return body + decoder.decode();
      }
      length += value.length;
      if (length > MAX_BODY) {
        throw new Refusal(413, "bad_request");
      }
      body += decoder.decode(value, { stream: true });
    }
  } catch (error) {
    reader.cancel().catch(() => {});
    throw error instanceof Refusal ? error : new Refusal(400, "bad_request");
  } finally {
    clearTimeout(late);
  }
}

/** A code or token, which are all plain ASCII without spaces. */
function text(value) {
  if (!isPlain(value)) {
    throw new Refusal(400, "bad_request");
  }
  return value;
}

function isPlain(value) {
  return typeof value === "string" && /^[\x21-\x7e]{1,4096}$/.test(value);
}

/** Posts to Kick. Throws unless Kick said yes. */
async function ask(
  path,
  form,
  headers = {},
  signal = AbortSignal.timeout(KICK_MS)
) {
  let response;
  try {
    response = await fetch(KICK + path, {
      method: "POST",
      headers: {
        ...headers,
        Accept: "application/json",
        "User-Agent": "Rusterino (+https://github.com/svnday/rusterino)",
      },
      body: new URLSearchParams(form),
      // Never take the secret anywhere else.
      redirect: "manual",
      signal,
    });
  } catch {
    throw new Refusal(504, "no_answer");
  }
  if (response.ok) {
    return response;
  }
  const said = (await response.json().catch(() => null))?.error;
  const kick = response.status;
  const reason = KICK_ERRORS.includes(said) ? said : "other";
  if (kick === 429) {
    const after = response.headers.get("Retry-After") ?? "";
    const retryAfter = /^\d{1,5}$/.test(after) ? after : undefined;
    throw new Refusal(429, "slow_down", { kick, reason, retryAfter });
  }
  if (kick === 408 || kick >= 500) {
    // Kick has a problem of its own, which passes.
    throw new Refusal(504, "no_answer", { kick, reason });
  }
  if (kick === 400 || kick === 401) {
    if (reason === "invalid_grant") {
      throw new Refusal(401, "expired", { kick, reason });
    }
    if (reason === "invalid_client" || reason === "unauthorized_client") {
      throw new Refusal(502, "bad_app", { kick, reason });
    }
  }
  throw new Refusal(502, "refused", { kick, reason });
}

/** What the app needs of Kick's answer, and nothing else. */
function login(said) {
  const { access_token, refresh_token, expires_in, scope } = said ?? {};
  if (!isPlain(access_token)) {
    throw new Refusal(502, "bad_answer");
  }
  // A number, or the same as text.
  const lifetime = Number.parseInt(expires_in, 10);
  return {
    access_token,
    ...(isPlain(refresh_token) && { refresh_token }),
    ...(lifetime >= 0 && { expires_in: lifetime }),
    scope: typeof scope === "string" ? scope : "",
  };
}
