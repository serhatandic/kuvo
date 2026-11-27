import "./safety"
import { expect, test } from "bun:test";
import { spendTitle, workAccountTitle } from "../src/shared/account-names";

test("work titles retain account words and labels, unknown providers retain their name", () => {
  for (const [provider, name] of Object.entries({"claude-code": "Claude", "codex-cli": "Codex", "grok-cli": "Grok", cursor: "Cursor", antigravity: "Antigravity", "github-copilot": "Copilot", openrouter: "OpenRouter", zai: "Z.ai", "zai-coding-plan": "Z.ai", "opencode-go": "OpenCode Go"})) {
    expect(workAccountTitle(provider + "@work", "Provider", "Work")).toBe(name + " · Work");
    expect(workAccountTitle(provider, "Provider", name)).toBe(name);
  }
  expect(workAccountTitle("new-provider", "New Provider")).toBe("New Provider");
  expect(workAccountTitle("constructor", "Constructor Account")).toBe("Constructor Account");
});

test("spend titles keep card words and capitalize unknown services", () => {
  expect(spendTitle("constructor")).toBe("Constructor");
  expect(spendTitle("opencode")).toBe("OpenCode");
  expect(spendTitle("future-service")).toBe("Future-Service");
});


test("work catalog names are read once for all its sessions", async () => {
  const { workAccounts } = await import("../src/link/work/accounts");
  const providers = [
    { id: "github-copilot", name: "GitHub Copilot" },
    { id: "constructor", name: "Constructor Account" },
    { id: "new-provider", name: "New Provider", metadata: { source: "agent", accountLabel: " Work " } },
  ];
  let reads = 0;
  const server = Bun.serve({ port: 0, fetch: () => { reads++; return Response.json({ data: providers }); } });
  try {
    const target = { port: server.port!, password: "test" };
    const result = await workAccounts(providers.map((provider, i) => ({ id: `ses_named${i}`, target, provider: provider.id })));
    expect(reads).toBe(1);
    expect(Object.fromEntries(result)).toEqual({
      ses_named0: { name: "GitHub Copilot", title: "Copilot" },
      ses_named1: { name: "Constructor Account", title: "Constructor Account" },
      ses_named2: { name: "New Provider", title: "New Provider · Work", label: "Work" },
    });
  } finally { server.stop(true); }
});
