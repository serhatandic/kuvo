// Generate the app's HTTP and line-topic inventory from its request builders.
// Only expressions assembled through helpers or supplied by a box need a resolution
// in app-route-dynamic.json. Key by the expression (not a line number), so a changed
// or newly added builder cannot silently inherit an obsolete entry.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const dynamic = JSON.parse(fs.readFileSync(new URL("app-route-dynamic.json", import.meta.url)));
const boxSource = "gpui/kuvo_box/src";
export const appSourceAvailable = fs.existsSync(path.join(root, boxSource));

function argumentsAt(source, at) {
  const args = [], nesting = [];
  let start = at, quoted = false;
  for (let i = at; i < source.length; i++) {
    const c = source[i];
    if (quoted) {
      if (c === "\\") i++;
      else if (c === '"') quoted = false;
      continue;
    }
    if (c === '"') quoted = true;
    else if ("([{".includes(c)) nesting.push(c);
    else if (")]}".includes(c)) {
      if (!nesting.length) { args.push(source.slice(start, i).trim()); return args; }
      nesting.pop();
    } else if (c === "," && !nesting.length) {
      args.push(source.slice(start, i).trim());
      start = i + 1;
    }
  }
  return args;
}

const normalize = value => value.replace(/\s+/g, " ");
export const pattern = value => value.replace(/:[a-zA-Z0-9_]+/g, ":param");

function rustFiles(folder) {
  return fs.readdirSync(path.join(root, folder), { withFileTypes: true }).flatMap(entry => {
    if (["bin", "stand_in", "stand_in.rs", "tests"].includes(entry.name)) return [];
    const file = `${folder}/${entry.name}`;
    return entry.isDirectory() ? rustFiles(file) : entry.name.endsWith(".rs") && !entry.name.endsWith("_tests.rs") ? [file] : [];
  });
}

export function appRoutes() {
  const files = [...rustFiles(boxSource), ...rustFiles("gpui/kuvo/src")];
  const seen = new Set(), found = new Map();
  for (const file of files) {
    const source = fs.readFileSync(path.join(root, file), "utf8").split("#[cfg(test)]")[0];
    // Keep the original line offsets for inventory reports.
    const code = source.replace(/^[ \t]*\/\/.*$/gm, text => " ".repeat(text.length));
    const constants = new Map([...code.matchAll(/\bconst\s+(\w+):\s*&str\s*=\s*"([^"\n]+)"/g)].map(m => [m[1], m[2]]));
    // A file's own `fn route(…) -> String { format!("…") }`.
    const helpers = new Map([...code.matchAll(/\bfn (\w+)\([^)]*\) -> String \{\s*format!\("([^"\n]+)"/g)].map(m => [m[1], m[2]]));
    // What an expression's text is: a literal, a constant's, a helper's, a format string that may start with a helper's,
    // or what the same function just put in `let path = …`.
    function textOf(expression, body) {
      const literal = expression.match(/^(?:&?format!\(\s*)?"([^"\n]+)"/)?.[1];
      const helper = expression.match(literal ? /^&?format!\(\s*"\{\}[^"\n]*",\s*(\w+)\(/ : /^&?(\w+)\([^()]*\)$/)?.[1];
      if (constants.has(expression)) return constants.get(expression);
      if (helpers.has(helper)) return literal ? literal.replace("{}", () => helpers.get(helper)) : helpers.get(helper);
      if (literal || !/^&?\w+$/.test(expression)) return literal;
      const set = [...body.matchAll(new RegExp(`\\blet (?:mut )?${expression.replace("&", "")} = `, "g"))].at(-1);
      return set && textOf(normalize(body.slice(set.index + set[0].length).split(";\n")[0]), "");
    }
    function add(index, method, argument) {
      if (!argument || argument === "&self" || (argument.includes(": &") && !argument.includes("format!"))) return;
      const before = code.slice(0, index);
      const location = `${file}:${before.split("\n").length}`;
      const inside = [...before.matchAll(/\bfn (\w+)/g)].at(-1), name = inside?.[1];
      const expression = normalize(argument);
      const key = `${path.basename(file)}:${name} ${method} ${expression}`;
      let routes;
      // Query parameters removed and path segments represented as parameters. What the reader can't
      // follow must be explicitly resolved.
      const template = textOf(expression, before.slice(inside?.index ?? 0))?.replace(/\{([A-Z_]+)\}/g, (all, name) => constants.get(name) ?? all).split("?")[0];
      if (Object.hasOwn(dynamic, key)) {
        seen.add(key);
        routes = dynamic[key].split(" ").filter(route => route !== "-");
      } else {
        assert.ok(template && /^(?:kuvo|api)\//.test(template), `${location}: unresolved ${method} ${expression}`);
        assert.ok(!/\{[^}]*\}[^/]/.test(template) && !/[^/]\{/.test(template), `${location}: resolve joined path fragments: ${expression}`);
        routes = [template.replace(/\{[^}]*\}/g, ":param")];
      }
      for (const route of routes) {
        const key = `${method} ${pattern(route)}`;
        if (!found.has(key)) found.set(key, { method, path: route, callers: [] });
        found.get(key).callers.push(location);
      }
    }
    const builders = /(?:Request::(get|post|put|delete)|\b(self|client)(?:\.client|\.setup_reader\(\)|\.settings_reader\(section\))?\.get(?:::<[^\n(]+>)?|\b(follow_lines\w*|follow_changes|with_method)\s*|\b(?:line\(\)|line)\.watch(?:_negotiated)?)\s*\(/g;
    for (const match of code.matchAll(builders)) {
      // Only in the client crate is `self.get` the HTTP helper; a view can
      // call it on a BoxClient named `client`, as Insights does today.
      if (match[2] === "self" && !file.startsWith(boxSource + "/")) continue;
      const args = argumentsAt(code, match.index + match[0].length);
      const helper = match[3];
      if (helper === "with_method" && !args[0]?.startsWith('"')) continue;
      const method = match[1]?.toUpperCase() ?? (helper === "with_method" ? JSON.parse(args[0]) : "GET");
      add(match.index, method, args[helper?.startsWith("follow_") || helper === "with_method" ? 1 : 0]);
    }
    for (const match of code.matchAll(/\bRequest\s*\{\s*method:\s*"(\w+)"\.into\(\),\s*path:\s*/g)) {
      add(match.index, match[1], argumentsAt(code, match.index + match[0].length)[0]);
    }
  }
  assert.deepEqual(Object.keys(dynamic).filter(key => !seen.has(key)), [], "Remove or update stale dynamic route expressions");
  return [...found.values()].sort((a, b) => `${a.method} ${a.path}`.localeCompare(`${b.method} ${b.path}`));
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  console.log(JSON.stringify(appRoutes(), null, 2));
}
