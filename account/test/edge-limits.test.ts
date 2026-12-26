import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const conf = (name: string) => readFileSync(new URL(name, import.meta.url), "utf8");
const common = conf("../../relay/nginx/01-kuvo-common.conf");

test("the proxy counts binary IPv6 addresses by their first eight bytes, including zero and newline", () => {
  const map = common.match(/map \$binary_remote_addr \$kuvo_network \{([\s\S]*?)\n\}/)?.[1];
  assert.ok(map);
  assert.match(map, /default\s+\$binary_remote_addr;/);
  // Exercise the actual patterns in the map. PCRE's (?s) is JS's dotAll flag.
  const rules = [...map.matchAll(/"~\(\?s\)([^"]+)"\s+\$(\w+);/g)];
  function network(hex: string) {
    const address = Buffer.from(hex, "hex").toString("latin1");
    for (const [, pattern, variable] of rules) {
      const match = new RegExp(pattern!, "s").exec(address);
      if (match) return match.groups?.[variable!];
    }
    return address;
  }
  const a = network("20010db8000a00ff000000000000000a");
  assert.equal(a?.length, 8);
  assert.equal(a, network("20010db8000a00ff000000000000ffff"));
  assert.notEqual(a, network("20010db8000a00fe000000000000ffff"));
  assert.equal(network("00000000000000000000ffffc000020a"), network("c000020a"));
  assert.notEqual(network("c000020a"), network("c000020b"));
});

test("every address limit uses the network key and the site snippets reference the new zones", () => {
  const zones = new Set<string>();
  for (const [, key, name] of common.matchAll(/^limit_\w+_zone\s+(\S+)\s+zone=(\w+):/gm)) {
    assert.equal(key, name === "kuvobroker_rental" ? "$uri" : "$kuvo_network");
    zones.add(name!);
  }
  for (const file of ["../../relay/nginx/kuvo-link-proxy.conf", "../nginx/kuvo-account.conf", "../nginx/kuvo-sandbox-broker.conf"]) {
    for (const [, name] of conf(file).matchAll(/^\s*limit_(?:req zone=|conn )(\w+)/gm)) assert.ok(zones.has(name!), name);
  }
});

test("all proxied HTTPS hosts require authenticated origin pulls", () => {
  const relay = conf("../../relay/nginx/kuvo-link-proxy.conf");
  for (const file of ["../../relay/nginx/kuvo-link.conf", "../nginx/kuvo-account.conf", "../nginx/kuvo-sandbox-broker.conf"]) {
    const tls = conf(file).split(/^server \{/m).filter(block => block.includes("listen-https.conf"));
    assert.ok(tls.length);
    for (const block of tls) {
      assert.match(block.replace("include /opt/edge/nginx/kuvo-link-proxy.conf;", () => relay),
        /include \/opt\/edge\/nginx\/cloudflare-aop\.conf;/, file);
    }
  }
});
