import { defineWorkersConfig, readD1Migrations } from '@cloudflare/vitest-pool-workers/config';

export default defineWorkersConfig(async () => {
  const migrations = await readD1Migrations('migrations');
  return {
    test: {
      setupFiles: ['test/setup.ts'],
      // CI's machines are slower: the sign-in budget tests run many requests.
      testTimeout: 30000,
      poolOptions: {
        workers: {
          singleWorker: true,
          // Each test starts from empty tables and an empty bucket (setup.ts):
          // simpler and steadier than the runner's storage snapshots with R2.
          isolatedStorage: false,
          wrangler: { configPath: './wrangler.toml' },
          miniflare: { bindings: { TEST_MIGRATIONS: migrations } },
        },
      },
    },
  };
});
