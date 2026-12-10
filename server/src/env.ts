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
  /** Sessions unused this many days end. */
  SESSION_IDLE_DAYS: string;

  /** OpenAI-compatible, e.g. https://api.example.com/v1 (no trailing /). */
  PROVIDER_BASE_URL: string;
  /** JSON: the tiers offered, by the name the app asks for, each with the
   *  provider's model id, its prices in dollars per million tokens, and
   *  whether only Pro may use it:
   *  {"openvaffel": {"model", "input", "cached_input", "output", "pro": false}, ...} */
  MODELS: string;
  /** The tier used when the app names none of them. */
  DEFAULT_TIER: string;
  /** What a typical build costs on the standard model, in dollars: only to
   *  show budgets as about how many builds (account.ts). */
  BUILD_USD: string;
  /** The most output tokens one call may ask for. */
  MAX_OUTPUT_TOKENS: string;
  /** Budgets in dollars of model cost: once at sign-up, each UTC day (the
   *  default of the free_daily_usd setting), and Pro's each paid month. */
  STARTER_USD: string;
  DAILY_FREE_USD: string;
  PRO_MONTHLY_USD: string;
  /** How far below zero a build already going may finish, in dollars. */
  OVERDRAFT_USD: string;
  /** How long after its first call a build counts as going, in minutes. */
  BUILD_MINUTES: string;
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
