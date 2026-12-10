# OpenVaffel account server

This is a Cloudflare Worker with a D1 database and an R2 bucket. It handles:

- signing in by email code;
- OpenVaffel's own model, behind an OpenAI-compatible endpoint: Free metered in dollars of model cost (shown as about how many builds), Pro as a number of builds a month;
- OpenVaffel Pro, through Paddle;
- getting apps from the Gallery;
- publishing to the Gallery, with a review queue.

What it keeps is listed in [PRIVACY.md](PRIVACY.md).

## Who needs an account

| | Account |
|---|---|
| Making apps with your own key or a local model | no |
| Getting apps from the Gallery | yes |
| Building with OpenVaffel's model | yes (Free or Pro) |
| Publishing to the Gallery | yes, with a name and @handle |

The catalog files (`index.json`, app files, icons, screenshots) stay public static files. The account check happens in the app: Get calls `POST /v1/explore/get`.

## Running it

```sh
npm install
npm run db:local      # apply the migrations to a local D1
npm run dev           # wrangler dev --local; sign-in codes go to the log
npm run typecheck
npm test              # vitest inside workerd (@cloudflare/vitest-pool-workers)
```

For local runs, put `HASH_SECRET` and the other secrets in `.dev.vars`. That file is gitignored.

The tests never reach the network:
- the provider, Loops and Paddle are stand-ins (`test/helpers.ts`);
- real `fetch` is shut off (`test/setup.ts`);
- each test starts from empty tables and an empty bucket.

## Endpoints

Errors look like `{"error": {"code", "message"}}`. The `message` is written to be shown to people.

Signed-in routes take `Authorization: Bearer <session>`. The app keeps the session in the OS keychain.

| Route | Who | What |
|---|---|---|
| `POST /v1/auth/start {email}` | anyone | Mails a 6-digit code. |
| `POST /v1/auth/verify {email, code}` | anyone | Returns `{session, created, account}`. Makes the account on first sign-in. |
| `GET /v1/oauth/providers` | anyone | `{providers: [...]}`: which of `google`, `apple` are set up. The app shows only their buttons. |
| `GET /v1/oauth/:provider/start?challenge&state` | the browser | Sends the browser to Google or Apple. `challenge` is the S256 of a verifier the app keeps; `state` is the app's, returned to it. |
| `GET /v1/oauth/google/callback`, `POST /v1/oauth/apple/callback` | the provider | Checks the sign-in and shows a page that opens `openvaffel://signin?code&state` (or `?error&state`). |
| `POST /v1/oauth/redeem {code, verifier}` | anyone | Returns `{session, created, account}` like `/v1/auth/verify`. |
| `POST /v1/auth/signout` | signed in | Ends this session. |
| `POST /v1/auth/signout-all` | signed in | Ends every session of the account. |
| `GET /v1/account` | signed in | Email, handle, name, plan, `daily_usd` (today's free budget), and what is left: `left: {usd: {month, today, starter, total}, builds: {low, high}}` (for Pro, `low` and `high` are both the builds left), and for Pro `pro_builds: {left, of, best_left, best_of, next_model, period_end}` (`null` on Free): builds left of the period's, how many of them may use the best tier (0 once the cost backstop can't fit a whole best build), the tier a new build asking for the best gets (`null` with none left), and when the period ends. |
| `DELETE /v1/account` | signed in | Deletes what is kept. Refused while any of its subscriptions still renews. |
| `PUT /v1/profile {name, handle}` | signed in | Sets the name (changeable) and the handle (chosen once). |
| `POST /v1/chat/completions` | signed in | The model. OpenAI-compatible, streaming or not. |
| `GET /v1/models` | signed in | The tiers this account may use. |
| `POST /v1/checkout` | signed in | Returns `{url, price_id, custom_data}`: a Paddle checkout for Pro. |
| `POST /v1/billing/portal` | signed in | Returns `{url}`: Paddle's customer portal, to cancel Pro, change the card or see invoices. Only for an account Paddle knows as a customer (404 `no_subscription` otherwise). |
| `POST /v1/paddle/webhook` | Paddle | Signed events. |
| `POST /v1/explore/get {id}` | signed in | Records the get and returns `{app, file_url, icon_url, screenshot_url}`. |
| `GET /v1/explore/gets` | signed in | Apps this account got. |
| `POST /v1/apps` (multipart) | maker | Publishes for review (fields below). |
| `GET /v1/apps/mine` | maker | My apps (listed or not, accounts that got each) and my sendings. |
| `DELETE /v1/apps/:id` | maker, admin | Takes the app out of the Gallery. |
| `POST /v1/apps/:id/report {reason}` | signed in | Reports an app. |
| `GET /v1/admin/submissions` | admin | The review queue. |
| `GET /v1/admin/submissions/:id/(file\|icon\|screenshot)` | admin | Downloads a waiting file. |
| `POST /v1/admin/submissions/:id/approve` | admin | Lists the app as its next version. |
| `POST /v1/admin/submissions/:id/reject {reason}` | admin | Refuses it. The maker sees the reason. |
| `GET /v1/admin/reports` | admin | Reports from accounts, then from the Gallery's pages (`source`: `account` or `web`, with a web report's `note`), each most reported first. |
| `DELETE /v1/admin/gallery/:id/hearts?from=&to=` | admin | Takes off an app's hearts given from `from` up to `to` (milliseconds); returns `{deleted}`. |
| `GET /v1/admin/stats?days=30` | admin | Daily numbers for everyone together. |
| `GET`, `PUT /v1/admin/settings` | admin | `{free_daily_usd}`, changed without a deploy. |
| `POST /v1/admin/catalog/import` | admin | Brings in an existing `index.json`. |
| `GET /explore/index.json`, `/explore/apps/…` | anyone | The public catalog from the bucket. |
| `GET /v1/gallery/hearts` | anyone | `{counts: {id: n}}`: hearts of every listed app. Cached for 30 seconds. |
| `POST /v1/gallery/:id/heart {voter, on}` | the site | A browser's heart on or off; returns `{count, on}`. `voter` is a random id the page keeps (16 to 64 letters, digits, `-`, `_`); one heart per browser and app. A network may change at most `HEARTS_PER_HOUR` (60) an hour, give `HEARTS_PER_DAY` (40) a day and `HEARTS_PER_APP_DAY` (3) to one app a day; an IPv6 /48 three, five and three times as many. |
| `POST /v1/gallery/:id/report {voter, reason, note}` | the site | A report from the web page: `reason` is `broken`, `unsafe`, `copy` or `other`, `note` at most 500 characters. One per browser and app, the newest stands. At most `WEB_REPORTS_PER_DAY` (10) a network a day, and three times that an IPv6 /48. |

Admins are the handles listed in `ADMIN_HANDLES`. "The site" means a browser on `PUBLIC_BASE` (or a request with no `Origin`): only that origin gets CORS headers, and a request from any other page (a sandboxed app's `null` included) is refused.

### The model endpoint

The app points its OpenAI-compatible provider at `https://<server>/v1` and uses the session as the API key.

- **`model`** names a tier from `MODELS`: `openvaffel`, or `openvaffel-best`, which is Pro only. The provider model behind each tier is the server's choice. An unknown name gets `DEFAULT_TIER`. A Pro build asking for the best tier once the period's best builds are used runs on the standard tier instead; the answer's `model` names the tier that answered.
- **Fields passed on** to the provider: `messages`, `stream`, `temperature`, `top_p`, `stop`, `tools`, `tool_choice`, `parallel_tool_calls`, `response_format`, `seed`, `presence_penalty`, `frequency_penalty`, `reasoning_effort`. Everything else is dropped, including `n`, `store`, `service_tier` and `user`.
- **What is refused** (400), so the provider never does more than the hold covers:
  - message parts other than `text` and `image_url`;
  - pictures other than `data:image/(png|jpeg|gif|webp);base64,`, so the provider never fetches anything; at most 32 pictures a request (`MAX_IMAGES`);
  - tools other than `{type: "function", function: {name, description, parameters, strict}}` with a plain name and an object for `parameters` (no provider built-ins such as web search); a `tool_choice` other than `none`, `auto`, `required` or one of those functions;
  - `stream` that isn't a boolean, and bodies over 4 MiB (read as they arrive, with or without `Content-Length`).
- **Output** is capped at `MAX_OUTPUT_TOKENS`. A stream always asks the provider for usage.
- **Answers are rebuilt**, never passed through: a non-streamed answer is `{id, object, created, model, choices, usage}`, each stream event `{id, object, created, model, choices[, usage]}`, with `model` the tier's name and only the fields the app reads (`content`, `reasoning_content`/`reasoning`, `tool_calls`, `finish_reason`, token counts). The provider's model, its host, its cost figure and its error texts never reach the caller: of a stream only rebuilt `data:` events, `data: [DONE]` and blank lines are passed on, and an error mid-stream becomes `{"error": {"code": "model_unavailable", ...}}`.
- **Two calls at once** per account (`CALLS_AT_ONCE`; the app's agent makes one at a time). More get `busy` (429) until one ends. A call's slot is freed only once the provider's answer has ended: a caller that leaves mid-stream keeps it while the server reads the rest (at most 20 s) for its usage, so leaving can't open more calls at the provider.
- **Build header.** The app should send `OpenVaffel-Build: <random id per build>` on every call of a build. It tells a new build from one already going (which may finish past its budget, see below), Pro's builds are claimed by it, and builds are counted by it for the daily numbers. Free calls without it are metered as new builds would be, and not counted as builds; each Pro call without it is a build of its own.

Error codes from this endpoint:

| Code | When |
|---|---|
| `signed_out` (401) | No session. |
| `out_of_credits` (402) | A new build with nothing left. Free: "Today's free build is used. Get OpenVaffel Pro for more each month, or use your own key." Pro, all of the period's builds used: "This month's Pro builds are used up. Use your own key until they renew." |
| `pro_budget_used` (402) | Pro, the month's cost backstop has no room for a new build (or a build going has reached the overdraft floor): "This month's Pro budget is used up. Builds come back on <period end>." (without the date when Pro is set to end). |
| `build_limit` (402) | A Pro build reached the most one build may cost: "This build has used all one build may. Start a new one to carry on." |
| `too_large` (413) | A Pro call that alone could cost more than a build may. |
| `free_cap` (402) | "Free builds are taken for today. Get OpenVaffel Pro, or use your own key." |
| `pro_only` (403) | The best tier without Pro. |
| `busy` (429) | "OpenVaffel is still answering your other requests. Try again when one is done." |
| `model_unavailable` (502/503) | The provider failed. |

### Publishing

`POST /v1/apps` is multipart with these fields:

- **Required:** `id`, `name`, `tagline`, `category`, `licence`, `sha256` (of the file, as the app computed it), `file` (the `.vaffel`), `screenshot` (PNG or JPEG, at most 4 MB).
- **Optional:** `description`, `icon` (SVG, at most 256 KiB; without it the file's own `icon.svg` is used), `powers` (a JSON list), `remixed_from` (an id).

The maker is "Name (@handle)", so a profile is needed first.

## Design

### Budgets in model cost, and Pro's builds

Free's allowances are budgets of model cost in dollars; Pro's is a number of builds, with limits on cost behind it. Money is kept in millionths of a dollar as whole numbers. Each call is metered by its tokens at its tier's prices in `MODELS`, in dollars per million tokens:

```
cost ($) = (uncached input × input + cached input × cached_input + output × output) / 1,000,000
```

**Free's budgets shown as builds.** The server sees model calls, not builds (a build is about 20 calls), so people see a free budget as about how many builds it makes: budget / `BUILD_USD` (a typical build on the standard model), from 10% fewer to 10% more, rounded to fives past twenty. `BUILD_USD` only changes what is shown, never what is charged.

**Pro's builds.** Each paid period gives `PRO_BUILDS` (30) builds. A build is an `OpenVaffel-Build` id: the first call with a new id claims one of the period's builds, and every later call with it belongs to that build. The first `PRO_BEST_BUILDS` (5) builds asking for the best tier run on it; after that, or once the month's cost backstop (below) has no room left for a best build's reserve (`BUILD_RESERVE_USD_BEST`, $3.50, about the most a best build was seen to cost), a build asking for it runs on the standard tier (a build asking for the standard tier doesn't use one of the best). A new build is refused for the backstop only when the month has no room for a standard build's reserve (`BUILD_RESERVE_USD_STANDARD`, $0.25): `pro_budget_used`, builds come back at the renewal. "Room" is what is left of the month less what is kept for the builds still going (each one's reserve less what it has spent): a build counts as going until `BUILD_RESERVE_MINUTES` (1) after its last call began or ended. When only that keeps a new build out, it gets 429 `pro_busy` ("try again in a few minutes"), never the renewal message. Two claims at once can't both take the room for one best build: the claim checks and keeps it in one statement. The summary counts builds by what is claimed (`left`, `best_left`), zero only when the month itself has no room. The month is still never overspent: every call's hold comes out of it (down to the overdraft for a build going), so a build may be stopped by the backstop before its ceiling. A build keeps the tier it was claimed with in its period; its id used again in a later period is claimed afresh there. Claims are rows in `pro_builds`, counted per paid period (`accounts.period_start`), so a new period starts from none; the check and the claim are one statement, so calls at once can't claim more builds, or more best ones, than are left. A Pro account has no builds before its first payment, and never draws on the free budgets.

Two limits on cost stay, so a build gone wrong can't run up a bill:

- **Each build** may cost at most `BUILD_MAX_USD_BEST` ($6) on the best tier and `BUILD_MAX_USD_STANDARD` ($0.60) on the standard one. A call starts while its build has anything left of its ceiling (its hold may take it past, at most one hold per call running); a build at or past its ceiling stops with `build_limit` (no overdraft). One call whose hold alone is more than the ceiling gets `too_large`. Measured, a best-tier build costs about $1.93 ($3.52 the most seen) and a standard one about $0.03 ($0.23).
- **The month** (`PRO_MONTHLY_MAX_USD`, $14, in `monthly_micro`, filled when a period is paid for) is a backstop on everything a period's builds cost together, which typical use doesn't reach (five best and 25 standard builds are about $10 at the measured medians; at the most seen they would be about $23). Best builds stop being given once it can't fit a whole best build, new builds once it can't fit a whole standard one (`pro_budget_used`); a build already claimed may finish into the overdraft, as below.

**Which free budget pays.** A free call draws on the first budget that can hold it:

1. **The sign-up budget.** `STARTER_USD` ($0.60), given once per mailbox (`+tags` and Gmail dots don't count as new mailboxes, and deleting the account doesn't give it again) and kept until used.
2. **Today's.** The `free_daily_usd` setting ($0.20, `DAILY_FREE_USD` by default), refilled on the first call of each UTC day, once the sign-up budget is used. What is left doesn't carry over. It is per mailbox, not per account (`daily_free`), so more addresses reaching one mailbox share one day's budget.

**Holding and settling.** Before a call, the server holds an upper bound of its cost, and starts it only if its budgets can hold it whole: every byte of the request's text as an input token, 16 tokens a message, each picture at the tier's `image_tokens` (3,000, above what providers charge for one), plus every output token allowed and the tier's `reasoning_tokens` (thinking some providers count beyond the output cap). After the call, the hold is settled to the real cost from the provider's usage report, never below the overdraft floor (see below). Each check-and-take is a single statement, so parallel calls can't all pass, and `CALLS_AT_ONCE` bounds how many holds an account has out at once.

**A started build finishes.** A new build starts only while a budget has something left. On Free, a call whose `OpenVaffel-Build` id is the same as the account's previous call, within `BUILD_MINUTES` (60) of that build's first call, belongs to a build already going (on Pro, any call of a build already claimed): it may go past zero, down to `OVERDRAFT_USD` ($0.30) below, so no one is left with half an app. What was overspent comes off the next refill (tomorrow's budget for Free, the next month for Pro). Then new builds are refused with `out_of_credits`. The id is the app's to choose, so on Free the time bound is what stops a changed app from calling everything one build (on Pro, the build's ceiling does): at most it gets one overdraft per refill and an hour past the free cap per build it was allowed to start. Two builds running side by side each look new to the other, so the second may lose its overdraft (and both count as builds again in the daily numbers).

**Calls across midnight.** A call held before UTC midnight and settled after gives back what it held but didn't spend to the new day's budget, never past a full day's. One that cost more than it held isn't charged the difference: the hold is an upper bound, so that is only a provider counting past what it was asked for.

**Streams cut short are still charged.** If the caller leaves mid-stream, the server keeps reading the provider's stream (for at most 20 seconds) without passing it on; its usage report at the end settles the call exactly. Many providers charge for what they generated before a cancel anyway, but not all keep generating after one; once a provider is chosen, decide whether draining (exact, but up to 20 s of output nobody sees) or cancelling (cheaper, charged by estimate) fits it better (`DRAIN_MS` in `src/proxy.ts`). The provider call runs as background work, so a caller who leaves before the first token is settled too. If the stream ends with no report (the provider broke off, or the 20 seconds ran out), the call is charged for the input as estimated (one token per 3 bytes, 16 a message, the pictures) plus the more of two guesses at the output: what came (text, reasoning and tool arguments, one token per 3 bytes), and what the model could have written in the time the call ran, at the tier's `tokens_per_second`. The second covers thinking a provider generates but never streams. Neither goes past the output allowed, and the total never past the hold. This charges a little more than the real cost when output is slow, and less when a fast provider thinks silently; the hold is the ceiling either way. A non-streamed answer with no usage report keeps the whole hold.

**The free cap.** What free accounts spend counts towards one cap for everyone, per UTC day: `FREE_CAP_USD` ($50) of model cost. Each call's hold counts towards it before the call starts (one statement checks and counts, so calls at once can't all slip under it), and is settled to the real cost once the call ends. Once the cap is reached, new free builds get `free_cap` until the next UTC day (or, if only what calls running now hold reached it, until they end). A build already going finishes (and still counts). Pro is never stopped by this cap and never counts towards it.

**Switching off the daily budget.** `PUT /v1/admin/settings {"free_daily_usd": 0}` turns it off from the next refill, with no deploy. Any amount from 0 to 100 works; `null` returns to `DAILY_FREE_USD` in `wrangler.toml`. The sign-up budget stays either way.

### Pro (Paddle)

Pro is $15 a month with 30 builds a month (`PRO_BUILDS`), the first 5 of them on the best tier (`PRO_BEST_BUILDS`), the rest on the standard one. It is never stopped by the free cap.

How Paddle's events are handled:

- **`POST /v1/checkout`** makes a Paddle transaction for `PADDLE_PRO_PRICE_ID` with `custom_data.account_id`. It returns its URL, plus `price_id` and `custom_data` for Paddle.js.
- **`POST /v1/billing/portal`** asks Paddle for a customer portal session (`POST /customers/{paddle_customer}/portal-sessions`, with the account's subscription in `subscription_ids` when known) and returns its overview link. Cancelling there reaches the server as Paddle's `subscription.updated` (a scheduled cancellation), after which the account can be deleted.
- **`subscription.created`, `activated` and `updated`** with status `active` or `trialing` keep the account Pro until the end of the newest period a completed payment paid for (never a period Paddle has only moved on to), recording a scheduled cancellation if there is one. Pro holds for 2 more days while a renewal comes in. A new subscriber is Pro once the first payment completes.
- **`transaction.completed`** is the first payment or a renewal. It links the customer and subscription. Its period is its `billing_period`, or, if it has none, the subscription's current period; with neither, the server answers 404 so Paddle sends it again. Only a payment for a period starting at or after the end of the last one paid for counts: a mid-period charge or a second payment for the same period changes nothing. For a new period, it starts the period: its 30 builds (counted from its `period_start`), and the cost backstop: `monthly_micro` becomes $14, less whatever the last month overspent; whatever was left of it goes. Builds come with payments. A payment for a subscription already cancelled fills nothing.
- **`past_due`** (a renewal failed and Paddle retries the card). Pro keeps what it has for 7 days past the paid period's end: the builds left, priority over the free cap, and any backstop left. It gets no new month until a payment completes, and a period that wasn't paid doesn't extend Pro.
- **`adjustment.created` and `adjustment.updated`**: an approved refund in full (`type` full), or a chargeback (whatever its status, unless rejected or reversed), of the payment for the subscription's newest paid period ends Pro and its month at once. A partial refund, or one of an older period, changes nothing; a payment of nothing is never the one taken back. A `chargeback_reverse` gives that period back, with its month. An account is marked Pro, and counted as a new subscriber, only once a period is paid for.
- **`paused`** charges nothing: the account is Free and can be deleted.
- **`canceled`** turns the account Free at once, and Pro's remaining builds go. Paddle sends this when a cancellation takes effect at the period's end.
- **Each subscription on its own row** (`subscriptions`): its status, period and scheduled cancellation, from its newest event. An account follows one of them (`paddle_subscription`).
  - **Takeover.** A new subscription naming the account takes over only while the account's own isn't live, or is set to cancel (someone else's checkout can carry the account's id in `custom_data`, since Paddle.js lets a page set it).
  - **Ending.** When the followed subscription is cancelled and the account has another live one, the account carries on with that one (Pro to its period's end, a month for its period); otherwise Free.
- **Verification and replays.** Every event is checked against `Paddle-Signature` (HMAC-SHA256 of `ts:body`, at most 5 minutes old). Each event is applied once: its id is claimed in `paddle_events` before it is applied, so two deliveries at once can't both apply it. A subscription event older than the newest one applied for that subscription changes nothing.
- **Unknown accounts.** An event the server can't match to an account yet gets 404, so Paddle retries it. One for an account that was deleted (its `custom_data` or its subscription names it) gets 200, so Paddle stops.
- **The seam for more plans** is `PLANS` in `src/paddle.ts`. A one-time top-up was dropped; if it comes back, it is another price handled in `transaction.completed`.

### Sign-in

- **Codes.** 6 digits, sent with a Loops transactional email (data variable `code`). Every ask makes a new code, and an email may have several live at once. A code:
  - lasts 10 minutes and works once (and signing in ends the email's other codes);
  - never ends because someone else asked: asking again makes another code and leaves the earlier ones working, so someone else asking can't spoil the code a person is about to type. "Send a new code" really sends a new one;
  - takes 3 wrong tries from the network that asked for it, tried only against that network's own codes; after those, that network asks again for a fresh code. A network that asked for none of the live codes tries against all of them, 3 times, and all such networks together 10 times a day per email; once those are spent only they are turned away, never a network that asked. So no one can spend someone else's code, and guesses at an email have under 2 in 10,000 chances a day. These bounds are per email whoever asks, so someone asking from many networks can still keep an email's owner from a code for up to an hour (the mails) or a day (new codes and strangers' tries); signing in with Google or Apple isn't affected. Tying each code to the app that asked for it (a challenge) would end that; it needs the app to send one, and is left for later;
  - is never stored: the server keeps a random seed, and the code is HMAC-SHA256 of it with `HASH_SECRET`;
  - is compared in constant time.
  Tries count only against a live code: guesses before one is mailed count for nothing.
- **Limits.** 5 code requests per email and network an hour, 10 mails per email an hour whoever asks, 30 new codes per email a day (past that the newest live code is mailed again), 20 requests per network per day (and 60 per IPv6 /48, so many /64s from one tunnel count together) and 30 checks per network per hour. A network is an IPv4 address or an IPv6 /64 (one home or phone gets a whole /64).
- **Disposable addresses** are refused using `src/disposable.ts`: the [disposable-email-domains](https://github.com/disposable-email-domains/disposable-email-domains) blocklist (CC0 1.0), vendored at commit `dca9932d` (2026-12-07), 10,829 domains. To update it, paste the new `disposable_email_blocklist.conf` into the file and change the commit in its header.
- **Sessions.** 32 random bytes; only the SHA-256 is kept. A session lasts until sign-out or revoke, or until 365 days without use (`SESSION_IDLE_DAYS`).

- **Google and Apple** (`src/oauth.ts`, `src/jwt.ts`), the way RFC 8252 says a desktop app should: the system browser, never a web view.
  - The app keeps a random verifier and sends its S256 challenge and a random state to `/start`. The server keeps a flow (a hash of its own state, a nonce, and for Google a PKCE verifier of its own) for 10 minutes, used once.
  - On the way back the code is exchanged with the client secret (Apple's is an ES256 JWT signed in the Worker with the team's .p8 key, good for 5 minutes). Only the ID token from the token endpoint is trusted. It must be RS256, signed by a key in the provider's JWKS, with the right issuer, audience, nonce and expiry (60 seconds of clock skew). Keys are cached per isolate and fetched again early for a key not seen, at most once a minute.
  - The account is the one tied to the provider's `sub` (`oauth_identities`). Failing that, the email must be verified. Whether the provider's word for it holds today decides the rest (`vouched`):
    - It holds for addresses the provider runs and never hands to anyone else (Gmail, iCloud, me.com, mac.com, Apple's private relay) and for Google Workspace accounts (`hd`). Such an email signs in to the account that has it. For Gmail, an account under the same mailbox (dots, `+tags`) counts too.
    - For any other address, Google and Apple checked it once, maybe long ago, so a former holder could still sign in with it. Such an email never signs in to an existing account (the person is told to continue with email). An account it makes is tied with `trusted = 0`, and that tie is removed as soon as anyone signs in to the account with an email code. Whoever holds the mailbox now decides.
    - A new account is made the way the email code makes one (`accountFor`): the sign-up budget once per mailbox, disposable domains refused, and new accounts counted against the same per-network daily limit as email codes (`CODES_PER_IP_DAY`). Apple sends the email only the first time. If a new `sub` comes without one, the person is told how to reset it.
  - The app gets a one-time code (kept as a hash, 2 minutes, tied to the challenge). A wrong verifier spends it too.
  - Limits: 30 starts per network an hour (`OAUTH_STARTS_PER_IP_HOUR`), and `VERIFIES_PER_IP_HOUR` callbacks and redeems. `/start` refuses requests a browser marks as anything but a page navigation (`Sec-Fetch-Mode`), so another site can't use up a network's starts with embedded images.
  - No cookie ties the browser to the flow, because Apple's callback is a cross-site form POST. The app's own state check and the verifier only it holds keep someone else's sign-in out of it.

### Handles

- 3 to 20 characters: `a-z`, `0-9` and `_`, starting with a letter.
- Chosen once. Reserved words are refused (`RESERVED_HANDLES` in `src/profile.ts`), and so is any handle or name that passes for OpenVaffel (containing "vaffel" once case and anything but letters are set aside).
- A deleted account's handle is retired: no one can take it again (so no one can pass as an admin or a known maker).
- Names are at most 35 characters, so "Name (@handle)" fits the catalog's 60-character maker field.

### Publishing and the catalog

**Rules.** The rules are ported from core `explore.rs` (`Entry::valid`, `valid_id`, `relative`, `POWERS`, `powers_in`, `icon_is_inert` with `ICON_ELEMENTS` and `ICON_ATTRIBUTES`) and `share.rs` (the `.vaffel` container). They were ported from the pantry working tree, which already has the wider icon allowlist (`pattern`, `filter` and the `fe*` primitives except `feImage`, and `image` only with a base64 PNG or JPEG `data:` href). The `account` branch has no `explore.rs` yet. If those rules change in core, change them here too. `test/rules.test.ts` carries core's own test cases.

**Checks before anything is kept:**

- the file is at most 25 MiB, and its `sha256` matches the bytes that arrived;
- the zip is read strictly, and anything unusual is refused:
  - zip64, encryption, or methods other than stored and deflate;
  - links, duplicate entries, overlaps, CRC mismatches, or names leaving the folder;
  - more than 2,000 files or 60 MiB unpacked (checked while unpacking);
- only `app/`, `icon.svg` and the manifest are at the top, and `app/index.html` is there;
- the icon passes the allowlist (at most 16 namespace declarations, 64 attributes an element and 16 KiB a value). Workers have no XML parser, so `src/icon.ts` has a small strict one that refuses anything it doesn't fully understand: it may refuse an icon the app would take, never the reverse;
- permissions are read from the code with `powers_in`. A maker may list more but never fewer, never `full`, and never an unknown one. If the code can't be read, the maker's list stands, and the reviewer sees that.

**Ids and versions:**

- An id belongs to the account that first sent it, for good. Removing an app keeps the row, so no one can take over an id that installed copies trust, and a version number is never used twice.
- A newer sending replaces one still waiting.
- Unreviewed files live under `pending/` in the bucket. They are never served publicly; only admins can download them, as attachments.

**Approving:**

- **Order of steps.** The submission is claimed and the next version is taken. The version's own files (`<version>.vaffel` and the screenshot) are copied to `explore/apps/<id>/`: new names nothing points at yet. Then the `catalog` row is written, only if the submission is still being approved and the app still its maker's (not removed, and the account not deleted meanwhile). Only then is the app's `icon.svg` replaced, and `explore/index.json` written again from the table. If any step fails, this version's files are deleted, the catalog row goes back to what it was, and the sending waits for review again: nothing half-done is left public.
- **One version at a time.** A sending isn't approved while another of the same app is being approved (`app_busy`).
- **Writing the index.** Each write takes a number from a counter first; a writer that finds a newer number when it is done writes again, so two approvals at once can't leave an index missing one of them.
- **Order of apps.** The catalog owner's order is kept: a new version keeps its place and a new app goes last.
- **What the index looks like.** It is format 1 with exactly the documented fields, plus `remixed_from` when an app is a remix. The catalog doc says readers ignore unknown fields. Add `remixed_from` to `docs/explore-catalog.md` when this ships.

**Importing the old catalog.** `POST /v1/admin/catalog/import` brings in the hand-made catalog in its order. Its ids are owned by no maker. Copy its files into the bucket under `explore/` first.

### Daily numbers

`GET /v1/admin/stats` reports, per UTC day:

- new accounts;
- active accounts (used the model);
- free builds and their cost in USD;
- Pro builds and their cost;
- new and cancelled Pro subscriptions;
- Gallery gets;
- accounts that made their 2nd and their 3rd build.

It also reports today's number of Pro subscribers and the current settings. The numbers are kept as counters per day in `stats`, so the output never names anyone.

## To create before the first deploy

Nothing here has been created yet. The ids in `wrangler.toml` marked PLACEHOLDER are not real.

**Cloudflare**

1. **D1:** run `wrangler d1 create openvaffel-accounts`. Put the printed id in `wrangler.toml`, then run `wrangler d1 migrations apply openvaffel-accounts --remote`.
2. **R2:** run `wrangler r2 bucket create openvaffel-files`. Keep it private, with no public bucket address, because `pending/` holds unreviewed files.
3. **Route:** add a custom domain (for example `api.openvaffel.com`) in `routes`.
4. **Catalog address:** decide whether the site's `/explore/*` is served by this Worker (a route on `openvaffel.com/explore/*`) or stays static. If it stays static, set `PUBLIC_BASE` to wherever the files are copied.
5. **Secrets**, each with `wrangler secret put <NAME>`:
   - `HASH_SECRET`: 32 or more random bytes. Never change it, or every live code and rate-limit key resets.
   - `PROVIDER_API_KEY`
   - `LOOPS_API_KEY`
   - `PADDLE_API_KEY`
   - `PADDLE_WEBHOOK_SECRET`
   - Google sign-in (optional; without them there is no Google button): `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`
   - Apple sign-in (optional): `APPLE_SERVICES_ID`, `APPLE_TEAM_ID`, `APPLE_KEY_ID`, `APPLE_PRIVATE_KEY` (the whole .p8 file)

**Google sign-in**

- In Google Cloud, under APIs & Services, set up the OAuth consent screen (External, scopes `openid` and `email`). Then add Credentials, OAuth client ID, type **Web application**, with the authorized redirect URI `https://api.openvaffel.com/v1/oauth/google/callback`.

**Apple sign-in**

- Certificates, Identifiers & Profiles:
  1. An **App ID** with Sign in with Apple enabled. This is the primary App ID.
  2. A **Services ID** (for example `com.openvaffel.signin`, which goes in `APPLE_SERVICES_ID`) with Sign in with Apple enabled and configured against that App ID. Set the domain to `api.openvaffel.com` and the return URL to `https://api.openvaffel.com/v1/oauth/apple/callback`.
  3. A **Key** with Sign in with Apple enabled, for that App ID. Download the .p8 file (`APPLE_PRIVATE_KEY`) and note its Key ID (`APPLE_KEY_ID`) and the Team ID (`APPLE_TEAM_ID`).
- To mail people who hide their email (`@privaterelay.appleid.com`), register the Loops sending domain under Sign in with Apple for Email Communication.

**Loops**

- A transactional email for the sign-in code, with one data variable, `code`. Put its id in `LOOPS_CODE_ID`.

**Paddle** (sandbox first, then live)

- A product, "OpenVaffel Pro", with one recurring price: $15 a month. Put the price id in `PADDLE_PRO_PRICE_ID`.
- A notification destination pointing at `https://<server>/v1/paddle/webhook`. Subscribe it to `subscription.created`, `subscription.activated`, `subscription.updated`, `subscription.past_due`, `subscription.paused`, `subscription.resumed`, `subscription.canceled`, `transaction.completed`, `adjustment.created` and `adjustment.updated`. Its secret goes in `PADDLE_WEBHOOK_SECRET`.
- `PADDLE_CHECKOUT_URL`: a page on an approved domain that opens checkout with Paddle.js, or leave it empty for Paddle's default payment link.

**The model**

- **Provider:** any OpenAI-compatible provider. Set `PROVIDER_BASE_URL`, and in `MODELS` give each tier's model id and prices.
- **Budgets** (all in `wrangler.toml`, dollars of model cost): `STARTER_USD`, `DAILY_FREE_USD`, `OVERDRAFT_USD`, `FREE_CAP_USD`, and `BUILD_MINUTES` (how long a free build counts as going). **Pro:** `PRO_BUILDS`, `PRO_BEST_BUILDS`, `BUILD_MAX_USD_BEST`, `BUILD_MAX_USD_STANDARD`, `BUILD_RESERVE_USD_BEST`, `BUILD_RESERVE_USD_STANDARD`, `BUILD_RESERVE_MINUTES` and `PRO_MONTHLY_MAX_USD`. Check them against real builds whenever the model or its prices change.
- **`BUILD_USD`:** what a typical build costs on the standard model (only for "about N builds"). One way to work it out is core `agent/spend.rs`'s typical profile (about 1.5M input and 55k output tokens) at the chosen prices, with caching.

**First admin**

Reserved handles such as `openvaffel` can't be chosen through the API. To claim one:

1. Sign in.
2. Run:
   ```sh
   wrangler d1 execute openvaffel-accounts --remote --command "UPDATE accounts SET handle = 'openvaffel', name = 'OpenVaffel' WHERE email = '<your email>'"
   ```
3. Put the handle in `ADMIN_HANDLES`.

Admin rights go to whoever holds a listed handle, so list only handles that are already claimed.
