// Mail through Loops' transactional API: only the sign-in code, as the
// template LOOPS_CODE_ID with one data variable, `code`.

import type { Deps, Env } from './env';

export async function sendCode(env: Env, deps: Deps, email: string, code: string): Promise<boolean> {
  if (env.DEV_LOG_CODES === '1') {
    console.log(`sign-in code for ${email}: ${code}`);
    return true;
  }
  if (!env.LOOPS_CODE_ID || !env.LOOPS_API_KEY) return false;
  const res = await deps
    .fetch('https://app.loops.so/api/v1/transactional', {
      method: 'POST',
      headers: { authorization: `Bearer ${env.LOOPS_API_KEY}`, 'content-type': 'application/json' },
      body: JSON.stringify({ transactionalId: env.LOOPS_CODE_ID, email, dataVariables: { code } }),
    })
    .catch(() => null);
  // The status only: Loops' answer may echo the address.
  if (!res?.ok) console.error('loops failed', res?.status ?? 'unreachable');
  return !!res?.ok;
}
