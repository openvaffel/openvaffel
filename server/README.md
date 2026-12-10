# OpenVaffel account server

This is a Cloudflare Worker with a D1 database and an R2 bucket. It handles:

- signing in by email code;
- OpenVaffel's own model, behind an OpenAI-compatible endpoint, metered in dollars of model cost and shown as about how many builds;
- OpenVaffel Pro, through Paddle;
- getting apps from Explore;
- publishing to Explore, with a review queue.

What it keeps is listed in [PRIVACY.md](PRIVACY.md).

## Who needs an account

| | Account |
|---|---|
| Making apps with your own key or a local model | no |
| Getting apps from Explore | yes |
| Building with OpenVaffel's model | yes (Free or Pro) |
| Publishing to Explore | yes, with a name and @handle |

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
| `POST /v1/auth/signout` | signed in | Ends this session. |
| `POST /v1/auth/signout-all` | signed in | Ends every session of the account. |
| `GET /v1/account` | signed in | Email, handle, name, plan, and what is left: `left: {usd: {month, today, starter, total}, builds: {low, high}}`. |
| `DELETE /v1/account` | signed in | Deletes what is kept. Refused while Pro still renews. |
| `PUT /v1/profile {name, handle}` | signed in | Sets the name (changeable) and the handle (chosen once). |
| `POST /v1/chat/completions` | signed in | The model. OpenAI-compatible, streaming or not. |
| `GET /v1/models` | signed in | The tiers this account may use. |
| `POST /v1/checkout` | signed in | Returns `{url, price_id, custom_data}`: a Paddle checkout for Pro. |
| `POST /v1/paddle/webhook` | Paddle | Signed events. |
| `POST /v1/explore/get {id}` | signed in | Records the get and returns `{app, file_url, icon_url, screenshot_url}`. |
| `GET /v1/explore/gets` | signed in | Apps this account got. |
| `POST /v1/apps` (multipart) | maker | Publishes for review (fields below). |
| `GET /v1/apps/mine` | maker | My apps (listed or not, accounts that got each) and my sendings. |
| `DELETE /v1/apps/:id` | maker, admin | Takes the app out of Explore. |
| `POST /v1/apps/:id/report {reason}` | signed in | Reports an app. |
| `GET /v1/admin/submissions` | admin | The review queue. |
| `GET /v1/admin/submissions/:id/(file\|icon\|screenshot)` | admin | Downloads a waiting file. |
| `POST /v1/admin/submissions/:id/approve` | admin | Lists the app as its next version. |
| `POST /v1/admin/submissions/:id/reject {reason}` | admin | Refuses it. The maker sees the reason. |
| `GET /v1/admin/reports` | admin | Reports, most reported first. |
| `GET /v1/admin/stats?days=30` | admin | Daily numbers for everyone together. |
| `GET`, `PUT /v1/admin/settings` | admin | `{free_daily_usd}`, changed without a deploy. |
| `POST /v1/admin/catalog/import` | admin | Brings in an existing `index.json`. |
| `GET /explore/index.json`, `/explore/apps/…` | anyone | The public catalog from the bucket. |

Admins are the handles listed in `ADMIN_HANDLES`.

### The model endpoint

The app points its OpenAI-compatible provider at `https://<server>/v1` and uses the session as the API key.

- **`model`** names a tier from `MODELS`: `openvaffel`, or `openvaffel-best`, which is Pro only. The provider model behind each tier is the server's choice. An unknown name gets `DEFAULT_TIER`.
- **Fields passed on** to the provider: `messages`, `stream`, `temperature`, `top_p`, `stop`, `tools`, `tool_choice`, `parallel_tool_calls`, `response_format`, `seed`, `presence_penalty`, `frequency_penalty`, `reasoning_effort`. Everything else is dropped, including `n`, `store`, `service_tier` and `user`.
- **Output** is capped at `MAX_OUTPUT_TOKENS`. A stream always asks the provider for usage.
- **The provider's key, headers and error texts** never reach the caller.
- **Build header.** The app should send `OpenVaffel-Build: <random id per build>` on every call of a build. It tells a new build from one already going (which may finish past its budget, see below), and builds are counted by it for the daily numbers. Calls without it are metered as new builds would be, and not counted as builds.

Error codes from this endpoint:

| Code | When |
|---|---|
| `signed_out` (401) | No session. |
| `out_of_credits` (402) | A new build with nothing left. Free: "Today's free build is used. Get OpenVaffel Pro for more each month, or use your own key." Pro: "This month's Pro builds are used up. Use your own key until they renew." |
| `free_cap` (402) | "Free builds are taken for today. Get OpenVaffel Pro, or use your own key." |
| `pro_only` (403) | The best tier without Pro. |
| `model_unavailable` (502/503) | The provider failed. |

### Publishing

`POST /v1/apps` is multipart with these fields:

- **Required:** `id`, `name`, `tagline`, `category`, `licence`, `sha256` (of the file, as the app computed it), `file` (the `.vaffel`), `screenshot` (PNG or JPEG, at most 4 MB).
- **Optional:** `description`, `icon` (SVG, at most 256 KiB; without it the file's own `icon.svg` is used), `powers` (a JSON list), `remixed_from` (an id).

The maker is "Name (@handle)", so a profile is needed first.

## Design

### Budgets in model cost

Every allowance is a budget of model cost in dollars, kept in millionths of a dollar as whole numbers. The server sees model calls, not builds (a build is about 20 calls), so it meters each call by its tokens at its tier's prices in `MODELS`, in dollars per million tokens:

```
cost ($) = (uncached input × input + cached input × cached_input + output × output) / 1,000,000
```

The best tier is about five times dearer per token, so its builds take about five times as much of a budget.

**Shown as builds.** People see a budget as about how many builds it makes: budget / `BUILD_USD` (a typical build on the standard model), from 10% fewer to 10% more, rounded to fives past twenty. With `BUILD_USD` at $0.18, Pro's $8 shows as "about 40-50 builds". `BUILD_USD` only changes what is shown, never what is charged.

**Which budget pays.** A call draws on the first budget with anything left:

1. **Pro's month.** `PRO_MONTHLY_USD` ($8), filled when a period is paid for.
2. **Today's.** The `free_daily_usd` setting ($0.20, `DAILY_FREE_USD` by default), refilled on the first call of each UTC day. What is left doesn't carry over.
3. **The sign-up budget.** `STARTER_USD` ($0.60), given once per mailbox (`+tags` and Gmail dots don't count as new mailboxes, and deleting the account doesn't give it again) and kept until used.

**Holding and settling.** Before a call, the server holds its most possible cost: the request's size at one token per 3 bytes, plus every output token allowed. After the call, the hold is settled to the real cost from the provider's usage report. Each check-and-take is a single statement, so parallel calls can't all pass.

**A started build finishes.** A new build starts only while a budget has something left. A call whose `OpenVaffel-Build` id is the same as the account's previous call, within `BUILD_MINUTES` (60) of that build's first call, belongs to a build already going: it may go past zero, down to `OVERDRAFT_USD` ($0.30) below, so no one is left with half an app. What was overspent comes off the next refill (tomorrow's budget for Free, the next month for Pro). Then new builds are refused with `out_of_credits`. The id is the app's to choose, so the time bound is what stops a changed app from calling everything one build: at most it gets one overdraft per refill and an hour past the free cap per build it was allowed to start. Two builds running side by side each look new to the other, so the second may lose its overdraft (and both count as builds again in the daily numbers).

**Calls across midnight.** A call held before UTC midnight and settled after gives back what it held but didn't spend to the new day's budget, never past a full day's.

**Streams cut short are still charged.** If the caller leaves mid-stream, the server keeps reading the provider's stream (for at most 20 seconds) without passing it on; its usage report at the end settles the call exactly. Many providers charge for what they generated before a cancel anyway, but not all keep generating after one; once a provider is chosen, decide whether draining (exact, but up to 20 s of output nobody sees) or cancelling (cheaper, charged by estimate) fits it better (`DRAIN_MS` in `src/proxy.ts`). The provider call runs as background work, so a caller who leaves before the first token is settled too. If the stream ends with no report (the provider broke off, or the 20 seconds ran out), the call is charged for the input as estimated and the output that came (text, reasoning and tool arguments, one token per 3 bytes), not the whole hold. A non-streamed answer with no usage report keeps the whole hold.

**The free cap.** What free accounts spend counts towards one cap for everyone, per UTC day: `FREE_CAP_USD` ($50) of model cost. Once the cap is reached, new free builds get `free_cap` until the next UTC day. A build already going finishes (and still counts). Pro is never stopped by this cap and never counts towards it.

**Switching off the daily budget.** `PUT /v1/admin/settings {"free_daily_usd": 0}` turns it off from the next refill, with no deploy. Any amount from 0 to 100 works; `null` returns to `DAILY_FREE_USD` in `wrangler.toml`. The sign-up budget stays either way.

### Pro (Paddle)

Pro is $15 a month with $8 of model cost (`PRO_MONTHLY_USD`, configurable), shown as about 40-50 builds. It includes the best tier and is never stopped by the free cap.

How Paddle's events are handled:

- **`POST /v1/checkout`** makes a Paddle transaction for `PADDLE_PRO_PRICE_ID` with `custom_data.account_id`. It returns its URL, plus `price_id` and `custom_data` for Paddle.js.
- **`subscription.created`, `activated` and `updated`** with status `active` or `trialing` make the account Pro until the period's end, recording a scheduled cancellation if there is one. Pro holds for 2 more days while a renewal comes in.
- **`transaction.completed`** is the first payment or a renewal. It links the customer and subscription. For a period not seen before, it fills the month: `monthly_micro` becomes $8, less whatever the last month overspent; whatever was left of it goes. Budgets come with payments. A payment for a subscription already cancelled fills nothing.
- **`past_due`** (a renewal failed and Paddle retries the card). Pro keeps what it has for 7 days past the paid period's end: the best tier, priority over the free cap, and any budget left. It gets no new month until a payment completes, and a period that wasn't paid doesn't extend Pro.
- **`canceled`** turns the account Free at once, and Pro's remaining budget goes. Paddle sends this when a cancellation takes effect at the period's end.
- **Verification and replays.** Every event is checked against `Paddle-Signature` (HMAC-SHA256 of `ts:body`, at most 5 minutes old). Each event is applied once (`paddle_events`). A subscription event older than the newest one applied changes nothing. An event for an account the server doesn't know gets 404, so Paddle retries it.
- **The seam for more plans** is `PLANS` in `src/paddle.ts`. A one-time top-up was dropped; if it comes back, it is another price handled in `transaction.completed`.

### Sign-in

- **Codes.** 6 digits, sent with a Loops transactional email (data variable `code`). A code:
  - lasts 10 minutes and works once;
  - is spent after 5 wrong tries;
  - is kept only as HMAC-SHA256 with `HASH_SECRET`;
  - is compared in constant time.
- **Limits.** 5 codes per email per hour, 20 per network address per day, 30 checks per address per hour, and 15 checks per email per day (so spreading guesses over many addresses doesn't help).
- **Disposable addresses** are refused using `src/disposable.ts`; add a line to grow the list.
- **Sessions.** 32 random bytes; only the SHA-256 is kept. A session lasts until sign-out or revoke, or until 365 days without use (`SESSION_IDLE_DAYS`).

### Handles

- 3 to 20 characters: `a-z`, `0-9` and `_`, starting with a letter.
- Chosen once. Reserved words are refused (`RESERVED_HANDLES` in `src/profile.ts`).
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
- the icon passes the allowlist. Workers have no XML parser, so `src/icon.ts` has a small strict one that refuses anything it doesn't fully understand: it may refuse an icon the app would take, never the reverse;
- permissions are read from the code with `powers_in`. A maker may list more but never fewer, never `full`, and never an unknown one. If the code can't be read, the maker's list stands, and the reviewer sees that.

**Ids and versions:**

- An id belongs to the account that first sent it, for good. Removing an app keeps the row, so no one can take over an id that installed copies trust, and a version number is never used twice.
- A newer sending replaces one still waiting.
- Unreviewed files live under `pending/` in the bucket. They are never served publicly; only admins can download them, as attachments.

**Approving:**

- **Order of steps.** The submission is claimed, the next version is taken, the files are copied to `explore/apps/<id>/`, the `catalog` row is written, and then `explore/index.json` is written again from the table.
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
- Explore gets;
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

**Loops**

- A transactional email for the sign-in code, with one data variable, `code`. Put its id in `LOOPS_CODE_ID`.

**Paddle** (sandbox first, then live)

- A product, "OpenVaffel Pro", with one recurring price: $15 a month. Put the price id in `PADDLE_PRO_PRICE_ID`.
- A notification destination pointing at `https://<server>/v1/paddle/webhook`. Subscribe it to `subscription.created`, `subscription.activated`, `subscription.updated`, `subscription.past_due`, `subscription.canceled` and `transaction.completed`. Its secret goes in `PADDLE_WEBHOOK_SECRET`.
- `PADDLE_CHECKOUT_URL`: a page on an approved domain that opens checkout with Paddle.js, or leave it empty for Paddle's default payment link.

**The model**

- **Provider:** any OpenAI-compatible provider. Set `PROVIDER_BASE_URL`, and in `MODELS` give each tier's model id and prices.
- **Budgets** (all in `wrangler.toml`, dollars of model cost): `STARTER_USD`, `DAILY_FREE_USD`, `PRO_MONTHLY_USD`, `OVERDRAFT_USD`, `FREE_CAP_USD`, and `BUILD_MINUTES` (how long a build counts as going). Check them against real builds once the model is chosen.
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
