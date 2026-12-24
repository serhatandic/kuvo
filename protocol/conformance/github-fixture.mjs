import http from "node:http";

/** GitHub with one repository, `repository.files` at `repository.commit`: both can change. */
export async function github(t, repository) {
  const server = http.createServer((request, response) => {
    const parts = new URL(request.url, "http://x").pathname.split("/").filter(Boolean).map(decodeURIComponent);
    const json = (status, body) => response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body));
    if (parts[0] === "repos" && parts[3] === "commits") return json(200, { sha: repository.commit });
    if (parts[0] === "repos" && parts[3] === "git") return json(200, { sha: repository.commit, truncated: false,
      tree: [...repository.files].map(([file, bytes]) => ({ path: file, mode: "100644", type: "blob", size: bytes.length })) });
    if (parts[0] === "repos") return json(200, { default_branch: "main", description: "Fixture" });
    const bytes = repository.files.get(parts.slice(3).join("/"));
    return bytes ? response.writeHead(200).end(bytes) : json(404, { message: "Not Found" });
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => { server.closeAllConnections(); server.close(resolve); }));
  return `http://127.0.0.1:${server.address().port}`;
}
