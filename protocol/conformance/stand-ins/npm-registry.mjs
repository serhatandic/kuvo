import http from "node:http";

/** npm's registry, as far as the boxes ask it: an agent's newest (`said.fails`: it can't say). */
export async function registry(latest, name = "@openai/codex") {
  const said = { latest };
  const server = http.createServer((ask, answer) => {
    const found = ask.url === `/${name.replace("/", "%2F")}/latest` && said.latest;
    answer.writeHead(said.fails ? 500 : found ? 200 : 404, { "content-type": "application/json" });
    answer.end(found ? JSON.stringify({ name, version: said.latest }) : "{}");
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return { said, url: `http://127.0.0.1:${server.address().port}`, close: () => new Promise((done) => server.close(done)) };
}
