// OpenVaffel's account server: sign-in, OpenVaffel's own model, Pro, and
// publishing to the Gallery. The routes are listed in handler.ts.

import type { Env } from './env';
import { handle } from './handler';
import { DAY, sweep } from './limits';
import { num } from './util';

export default {
  async fetch(req: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    try {
      return await handle(req, env, {
        fetch: (...a) => fetch(...a),
        now: () => Date.now(),
        waitUntil: (p) => ctx.waitUntil(p),
      });
    } catch (e) {
      console.error('unhandled', e instanceof Error ? e.stack : String(e));
      return Response.json(
        { error: { code: 'server_error', message: 'Something went wrong on our side. Try again in a moment.', type: 'server_error' } },
        { status: 500 },
      );
    }
  },

  /** Daily: rate windows over, codes expired and sessions long unused go. */
  async scheduled(_: ScheduledController, env: Env): Promise<void> {
    await sweep(env, Date.now(), num(env.SESSION_IDLE_DAYS, 365) * DAY);
  },
} satisfies ExportedHandler<Env>;
