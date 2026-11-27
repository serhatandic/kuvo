import { cloudflareTest, readD1Migrations } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

export default defineConfig(async () => {
  const migrations = await readD1Migrations("migrations");
  return {
    plugins: [
      cloudflareTest({
        // The real Worker, wired with a test clock and a mail catcher (test/worker.ts).
        main: "test/worker.ts",
        wrangler: { configPath: "wrangler.jsonc" },
        miniflare: {
          bindings: {
            TEST_MIGRATIONS: migrations,
            SIGNIN_SECRET: "test-signin-secret-0123456789abcdef0123",
            ADMIN_KEY: "test-admin-key-0123456789abcdef01234567",
          },
        },
      }),
    ],
    test: { setupFiles: ["test/setup.ts"] },
  };
});
