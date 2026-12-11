import { describe, expect, it } from 'vitest';
import { costOf, holdFor, tiers } from '../src/credits';
import { ENV, world } from './helpers';

// The standard tier at OpenRouter's Haiku prices: $0.1 in, $0.01 cached,
// $0.5 out, and five times that once a prompt is 100,000 tokens or more.
const LONG = { min_prompt_tokens: 100_000, input: 0.5, cached_input: 0.05, output: 2.5 };
const MODELS = JSON.stringify({
  openvaffel: { model: 'mid-1', input: 0.1, cached_input: 0.01, output: 0.5, pro: false, long_context: LONG },
  'openvaffel-best': { model: 'best-1', input: 4, cached_input: 0.2, output: 20, pro: true },
});
const env = { ...ENV, MODELS };

describe('long-context prices', () => {
  it('reads them per tier, and leaves out a tier whose long-context prices are bad', () => {
    const [std, best] = tiers(env);
    expect(std!.long_context).toEqual(LONG);
    expect(best!.long_context).toBeNull();
    const bad = JSON.stringify({ openvaffel: { model: 'm', input: 0.1, cached_input: 0.01, output: 0.5, long_context: { min_prompt_tokens: 'lots', input: 0.5 } } });
    expect(tiers({ ...env, MODELS: bad })).toEqual([]);
  });

  it('charges a call whose prompt is long enough at the dearer prices, for all of its tokens', () => {
    const [std, best] = tiers(env);
    // 99,999 in, 1,000 out: the plain prices.
    expect(costOf(std!, { prompt_tokens: 99_999, completion_tokens: 1000 })).toBe(Math.ceil(99_999 * 0.1 + 1000 * 0.5));
    // 100,000 in (50,000 of it cached), 1,000 out: five times as much.
    expect(costOf(std!, { prompt_tokens: 100_000, completion_tokens: 1000, prompt_tokens_details: { cached_tokens: 50_000 } })).toBe(
      50_000 * 0.5 + 50_000 * 0.05 + 1000 * 2.5,
    );
    // A tier with no long-context prices stays flat.
    expect(costOf(best!, { prompt_tokens: 200_000, completion_tokens: 0 })).toBe(800_000);
    // The provider's own charge wins, rounded up to a millionth of a dollar; a negative or odd one is ignored.
    expect(costOf(std!, { prompt_tokens: 99_999, completion_tokens: 1000, cost: 0.4441234 })).toBe(444_124);
    expect(costOf(std!, { prompt_tokens: 10, completion_tokens: 0, cost: 0 })).toBe(0);
    expect(costOf(std!, { prompt_tokens: 1000, completion_tokens: 0, cost: -1 })).toBe(Math.ceil(1000 * 0.1));
    expect(costOf(std!, { prompt_tokens: 1000, completion_tokens: 0, cost: Infinity })).toBe(Math.ceil(1000 * 0.1));
  });

  it('holds a request that could be long at the dearer prices', () => {
    const [std] = tiers(env);
    expect(holdFor(std!, { textBytes: 10_000, messages: 1, images: 0 }, 1000)).toBe(Math.ceil((10_016) * 0.1 + 1000 * 0.5));
    expect(holdFor(std!, { textBytes: 100_000, messages: 1, images: 0 }, 1000)).toBe(Math.ceil(100_016 * 0.5 + 1000 * 2.5));
  });

  it('meters a real long call at what the provider charges', async () => {
    const w = world({ MODELS, MAX_OUTPUT_TOKENS: '1000' });
    const token = await w.signIn('ada@example.com');
    w.reply({ json: { choices: [], usage: { prompt_tokens: 150_000, completion_tokens: 1000 } } });
    const ask = { model: 'openvaffel', messages: [{ role: 'user', content: 'x'.repeat(2000) }] };
    expect((await w.call('POST', '/v1/chat/completions', { token, body: ask })).status).toBe(200);
    const a = await w.env.DB.prepare('SELECT starter_micro FROM accounts WHERE email = ?').bind('ada@example.com').first<{ starter_micro: number }>();
    expect(a!.starter_micro).toBe(600_000 - (150_000 * 0.5 + 1000 * 2.5));
  });
});
