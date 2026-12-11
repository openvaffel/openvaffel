// The server's bindings and settings (wrangler.toml `[vars]`, secrets), and
// what each route needs from the outside world, passed in so tests can
// stand in for it.

export interface Env {
  DB: D1Database;
  /** App files: `pending/<submission>/…` (never served) and `explore/…` (the public catalog). */
  FILES: R2Bucket;

  // Secrets.
  /** Keys the hashes of sign-in codes and network addresses. Long and random. */
  HASH_SECRET: string;
  PROVIDER_API_KEY: string;
  LOOPS_API_KEY: string;
  PADDLE_WEBHOOK_SECRET: string;
  /** Signing in with Google (oauth.ts): a "Web application" OAuth client.
   *  Unset: no Google button. */
  GOOGLE_CLIENT_ID?: string;
  GOOGLE_CLIENT_SECRET?: string;
  /** Signing in with Apple: the Services ID (the client id), the team, and
   *  the Sign in with Apple key's id and .p8 contents. Unset: no Apple button. */
  APPLE_SERVICES_ID?: string;
  APPLE_TEAM_ID?: string;
  APPLE_KEY_ID?: string;
  APPLE_PRIVATE_KEY?: string;

  // Settings.
  /** Where the catalog's files are served from, e.g. https://openvaffel.com (no trailing /). */
  PUBLIC_BASE: string;
  /** Handles that may review submissions, comma-separated. Empty: no one. */
  ADMIN_HANDLES: string;
  LOOPS_CODE_ID: string;
  /** "1" only for local runs: codes go to the log, not an inbox. */
  DEV_LOG_CODES: string;
  CODES_PER_EMAIL_HOUR: string;
  CODES_PER_IP_DAY: string;
  VERIFIES_PER_IP_HOUR: string;
  SUBMITS_PER_DAY: string;
  REPORTS_PER_DAY: string;
  GETS_PER_HOUR: string;
  /** Hearts given or taken back from one network an hour, on the Gallery's pages (default 60; its IPv6 /48 three times that). */
  HEARTS_PER_HOUR?: string;
  /** Hearts one network may give a day (default 40; its IPv6 /48 five times that). */
  HEARTS_PER_DAY?: string;
  /** Hearts one network may give one app a day (default 3; its IPv6 /48 three times that). */
  HEARTS_PER_APP_DAY?: string;
  /** Reports from one network a day, on the Gallery's pages (default 10; its IPv6 /48 three times that). */
  WEB_REPORTS_PER_DAY?: string;
  /** Sessions unused this many days end. */
  SESSION_IDLE_DAYS: string;
  /** Google or Apple sign-ins one network may start an hour (default 30). */
  OAUTH_STARTS_PER_IP_HOUR?: string;
  /** This server's own address, for the providers' redirect URIs
   *  (default https://api.openvaffel.com; never taken from the request). */
  API_BASE?: string;

  /** OpenAI-compatible, e.g. https://api.example.com/v1 (no trailing /). */
  PROVIDER_BASE_URL: string;
  /** JSON: the tiers offered, by the name the app asks for, each with the
   *  provider's model id, its prices in dollars per million tokens, and
   *  whether only Pro may use it:
   *  {"openvaffel": {"model", "input", "cached_input", "output", "pro": false}, ...}
   *  and, if the provider charges more for long prompts, "long_context":
   *  {"min_prompt_tokens", "input", "cached_input", "output"}. */
  MODELS: string;
  /** The tier used when the app names none of them. */
  DEFAULT_TIER: string;
  /** What a typical build costs on the standard model, in dollars: only to
   *  show Free's budgets as about how many builds (account.ts). */
  BUILD_USD: string;
  /** The most output tokens one call may ask for. */
  MAX_OUTPUT_TOKENS: string;
  /** Free's budgets in dollars of model cost: once at sign-up, and each
   *  UTC day (the default of the free_daily_usd setting). */
  STARTER_USD: string;
  DAILY_FREE_USD: string;
  /** Pro's builds each paid period, and how many of the first of them may
   *  use the best tier. */
  PRO_BUILDS: string;
  PRO_BEST_BUILDS: string;
  /** The most one Pro build may cost, in dollars, on the best tier and on
   *  the standard one: a build that reaches it stops. */
  BUILD_MAX_USD_BEST: string;
  BUILD_MAX_USD_STANDARD: string;
  /** The most all of a Pro period's builds may cost together, in dollars:
   *  a backstop typical use doesn't reach. */
  PRO_MONTHLY_MAX_USD: string;
  /** How far below zero a build already going may finish, in dollars. */
  OVERDRAFT_USD: string;
  /** Free: the most unused daily budget that piles up, in dollars (unset or 0: none carries over). */
  FREE_CARRY_MAX_USD?: string;
  /** Pro: the most unused monthly budget carried into a new paid period, in dollars (unset or 0: none). */
  PRO_CARRY_MAX_USD?: string;
  /** What a new build needs left to start, in dollars; once it has that, its calls may hold down to the overdraft
   *  (unset or 0: a new build's first call must fit whole, as before credits). */
  START_MIN_USD?: string;
  /** Dollars of model cost a credit is (the app's unit). */
  CREDIT_USD?: string;
  /** About what a new app costs on the best tier, in dollars (the credits it says, for words only). */
  BUILD_USD_BEST?: string;
  /** How long after its first call a build counts as going, in minutes. */
  BUILD_MINUTES: string;
  /** How long after its last call began or ended a Pro build counts as
   *  going, in minutes (default 1; a build's calls come back to back): until then what it may still need (its
   *  reserve less what it spent) is kept free in Pro's month for it
   *  (credits.ts claimBuild). */
  BUILD_RESERVE_MINUTES?: string;
  /** What is kept free in Pro's month for a build going, in dollars, on the
   *  best tier (default 3.5) and the standard one (default 0.25): about the
   *  most a build was seen to cost. A new build needs room for its reserve. */
  BUILD_RESERVE_USD_BEST?: string;
  BUILD_RESERVE_USD_STANDARD?: string;
  /** Calls to the model one account may have running at once. */
  CALLS_AT_ONCE: string;
  /** What free use may cost everyone together a UTC day, in dollars. */
  FREE_CAP_USD: string;

  // Pro through Paddle (paddle.ts).
  PADDLE_API_KEY: string;
  /** https://sandbox-api.paddle.com while testing, https://api.paddle.com live. */
  PADDLE_API_URL: string;
  /** Pro's monthly price, `pri_…`. */
  PADDLE_PRO_PRICE_ID: string;
  /** The page that opens Paddle checkout; empty for Paddle's default payment link. */
  PADDLE_CHECKOUT_URL: string;
}

export interface Deps {
  fetch: typeof fetch;
  now: () => number;
  /** Work that finishes after the answer is sent (charging for a stream). */
  waitUntil: (p: Promise<unknown>) => void;
}
