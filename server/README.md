# The sign-in server

Signing in to Kick takes the secret of the app that was registered with Kick,
even with PKCE. Anyone can take apart a program they downloaded, so the secret
can't be in Rusterino. It is on this server instead, which does the three
things that need it and nothing else. Reading chat, sending messages and
moderating go straight from Rusterino to Kick.

| Request                                        | Answer                                              |
| ---------------------------------------------- | --------------------------------------------------- |
| `GET /api/kick/app`                            | `client_id`, to check that this is set up           |
| `POST /api/kick/token` `{code, code_verifier}` | `access_token, refresh_token, expires_in, scope`    |
| `POST /api/kick/token` `{refresh_token}`       | The same, for a login that is about to run out      |
| `POST /api/kick/revoke` `{refresh_token}`      | `{}`, and the login no longer works                 |
| Anything that went wrong                       | `error`, one of the codes in [kick.js](lib/kick.js) |

Logins pass through and are never kept. The log has which request failed and
how, never what was in it.

## Setting it up

1. On [kick.com/settings/developer](https://kick.com/settings/developer) (the
   account needs two-factor authentication), make an app:
   - Redirect URL: `http://localhost:38275`, exactly so
   - Permissions: read user information, read channel information, write to
     chat, moderate (ban) and delete messages: `user:read`, `channel:read`,
     `chat:write`, `moderation:ban`, `moderation:chat_message:manage`
2. On Vercel, import this repository as a new project:
   - Project name: `rusterino-auth`. The address follows from it, and the app
     has that address: `SERVER` in `crates/chatterino-kick-api/src/oauth.rs`.
   - Root directory: `server`
   - Environment variables: `KICK_CLIENT_ID` and `KICK_CLIENT_SECRET`, for the
     Production environment only, and the secret saved as a Secret
3. In the project's settings under Domains, check that it got
   `rusterino-auth.vercel.app` and not an address like it. If someone else has
   that one, take another name and change `SERVER`.
4. In the project's Firewall, add a rate limit rule for every path (starts with
   `/`), counted by IP address: 60 requests in 60 seconds, then answer 429.
   Without it one person could use up what the Vercel account may do in a
   month, and Vercel would pause all of its projects.
5. <https://rusterino-auth.vercel.app/api/kick/app> now answers with exactly
   the client ID of the app on Kick, and with `not_configured` as long as a
   variable is missing or the two are swapped. Put that ID in `CLIENT_ID` in
   `crates/chatterino-kick-api/src/oauth.rs`.
6. Sign in once from Rusterino. Only that shows that the secret is right: with a
   wrong one, it says "bad app".

A variable that was changed counts from the next deployment on, so redeploy
after changing one. Every merge to `master` deploys. A branch that has
`vercel.json` doesn't; one from before it may show a failed Vercel check. Never
authorize the deployment of a fork's pull request.

If the secret ever gets out, make a new one on Kick, change the variable and
redeploy.

**Don't delete or rename the Vercel project while people use the app.** Someone
else could then take the address, and every copy of the app would send its Kick
login there. As long as a server with the same Kick app runs anywhere, they
could use those logins. If the address is ever given up, make a new Kick app
for the new server and delete the old one on Kick.

## Trying it

`npm test`, with Node 22 or newer. There is nothing to install.
