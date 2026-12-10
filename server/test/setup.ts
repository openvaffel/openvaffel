import { applyD1Migrations, env, fetchMock } from 'cloudflare:test';
import { beforeEach } from 'vitest';

await applyD1Migrations(env.DB, env.TEST_MIGRATIONS);
// No test reaches the network: every outside call goes through the stand-ins
// in helpers.ts, and a stray real fetch fails.
fetchMock.activate();
fetchMock.disableNetConnect();

// Every test starts from empty tables and an empty bucket.
beforeEach(async () => {
  const { results } = await env.DB.prepare(
    "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '_cf_%' AND name != 'd1_migrations'",
  ).all<{ name: string }>();
  await env.DB.batch(results.map((t) => env.DB.prepare(`DELETE FROM "${t.name}"`)));
  for (;;) {
    const page = await env.FILES.list();
    if (!page.objects.length) break;
    await env.FILES.delete(page.objects.map((o) => o.key));
  }
});
