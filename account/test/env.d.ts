import type { D1Migration } from "@cloudflare/vitest-plugin";
import type { Env as AccountEnv } from "../src/config.ts";

declare global {
  namespace Cloudflare {
    interface Env extends AccountEnv {
      TEST_MIGRATIONS: D1Migration[];
    }
    interface GlobalProps {
      mainModule: typeof import("./worker.ts");
    }
  }
}
