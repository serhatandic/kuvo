// The server reads the published catalog, generated and checked by kuvo_telemetry's Rust test.
// Unknown kinds fail startup rather than silently accepting a new kind of data.
import { readFileSync } from "node:fs";

type Check = (value: unknown) => boolean;
type Fields = Map<string, Check>;
type Spec = { surface: string; fields: Fields };

const root = new URL("../../", import.meta.url);
const read = (path: string) => readFileSync(new URL(path, root), "utf8");
const pricing = (file: string) => JSON.parse(read("box/resources/usage/pricing/" + file));
const models = new Set([
  "other",
  ...Object.keys(pricing("pricing_litellm_snapshot.json").models),
  ...Object.keys(pricing("pricing_models_dev_snapshot.json").models),
  ...Object.keys(pricing("pricing_supplement.json").pricing),
].map((name) => name.toLowerCase()));

// Known maker model families from the bundled price lists, so newly released models that a box's
// refreshed price list knows aren't dropped before the server image is rebuilt. No slashes allowed.
const modelFamilies = [
  "claude-",
  "gpt-",
  "o1-",
  "o3-",
  "o4-",
  "codex-",
  "gemini-",
  "gemma-",
  "grok-",
  "deepseek-",
  "kimi-",
  "glm-",
  "qwen",
  "mistral-",
  "ministral-",
  "devstral-",
  "codestral-",
  "magistral-",
  "llama-",
  "minimax-",
  "composer-",
  "muse-",
  "phi-",
  "command-",
  "nova-",
  "doubao-",
];

function isKnownModel(value: string): boolean {
  if (!/^[a-z0-9._/-]{1,64}$/.test(value)) return false;
  if (models.has(value)) return true;
  if (value.includes("/")) return false;
  return modelFamilies.some((prefix) => value.startsWith(prefix) && value.length > prefix.length);
}

// Only these actual named steps, not strings which merely look like Kuvo function names.
// Keep in step with kuvo_telemetry::steps::step call sites.
const frames = new Set([
  "kuvo_server::dispatch::dispatch_scoped",
  "kuvo_setup::actor::request",
  "kuvo_agents::session_runs::capture_snapshot",
  "kuvo_agents::session_runs::begin",
  "kuvo_work::wakes::fire::wakes",
]);

const sharedSecond = new Set(["ac", "co", "com", "edu", "gov", "ne", "net", "or", "org"]);
function domain(value: string): boolean {
  const labels = value.split(".");
  const tld = labels.at(-1)!;
  if (!labels.every((label) => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(label)) ||
      !/^[a-z]+$/.test(tld) || ["local", "localhost", "internal", "lan", "home", "test"].includes(tld)) return false;
  return labels.length === (tld.length === 2 && sharedSecond.has(labels.at(-2)!) ? 3 : 2);
}

const string = (check: (value: string) => boolean): Check => (value) => typeof value === "string" && value.trim() === value && check(value);
const patterns = (pattern: RegExp): Check => string((value) => pattern.test(value));
export const isId = patterns(/^[0-9a-f]{32}$/);

function checker(description: string): Check {
  const words = [...description.matchAll(/`([^`]+)`/g)].map((m) => m[1]!);
  if (description.startsWith("one of ")) return string((v) => words.includes(v));
  if (description.startsWith("some of ")) return string((v) => {
    const list = v.split(",");
    return v === "" || list.every((word, i) => words.includes(word) && (i === 0 || list[i - 1]! < word));
  });
  const number = description.match(/, 0 to (\d+)$/);
  if (number) return (v) => typeof v === "number" && Number.isFinite(v) && v >= 0 && v <= Number(number[1]);
  switch (description) {
    case "`true` or `false`": return (v) => typeof v === "boolean";
    case "a site's registrable domain only, such as `example.co.uk`": return string(domain);
    case "a model on Kuvo's public price list, or `other`": return string(isKnownModel);
    case "a Kuvo version": return string((v) => v === "0.0.0-dev" || v.length <= 32 && /^\d+\.\d+\.\d+(?:-(?:alpha|beta|rc)\.\d+)?$/.test(v));
    case "the commit Kuvo was built from": return patterns(/^[0-9a-fA-F]{7,40}$/);
    case "a random ID": return isId;
    case "up to 16 names of Kuvo's own functions": return string((v) => {
      const list = v.split(",");
      return list.length <= 16 && list.every((frame) => frames.has(frame));
    });
    default: throw new Error("Unrecognized analytics catalog kind");
  }
}

function loadCatalog(): Map<string, Spec> {
  const section = read("docs/telemetry.md").split("<!-- events:start -->")[1]?.split("<!-- events:end -->")[0];
  if (!section) throw new Error("Missing analytics catalog");
  const common: Fields = new Map();
  let fields = common;
  let surface = "";
  const events = new Map<string, Spec>();
  for (const line of section.split("\n")) {
    if (line === "## Sent by each computer") surface = "box";
    else if (line === "## Sent by the app, through its computer") surface = "desktop";
    else if (line.startsWith("### `")) {
      const name = line.match(/^### `([a-z_]+)`$/)?.[1];
      if (!name || !surface || events.has(name)) throw new Error("Invalid analytics catalog event");
      fields = new Map(common);
      events.set(name, { surface, fields });
    } else if (line.startsWith("| `")) {
      const match = line.match(/^\| `([a-z_0-9]+)` \| (.+) \|$/);
      if (!match || fields.has(match[1]!)) throw new Error("Invalid analytics catalog property");
      fields.set(match[1]!, checker(match[2]!));
    }
  }
  if (common.size !== 7 || !events.size) throw new Error("Incomplete analytics catalog");
  return events;
}

export const catalog = loadCatalog();
