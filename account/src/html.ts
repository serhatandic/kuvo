import { createHash } from "node:crypto";

interface PageOptions {
  title?: string;
  form?: boolean;
  turnstile?: boolean;
  /** Inline CSS, allowed by its hash and nothing else. */
  style?: string;
  /** Kept out of search engines. */
  noindex?: boolean;
}

export function html(body: string, status = 200, { title = "Kuvo", style, noindex = false, form = false, turnstile = false }: PageOptions = {}): Response {
  const head = [
    `<meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">`,
    noindex ? `<meta name="robots" content="noindex">` : "",
    `<title>${title}</title>`,
    style ? `<style>${style}</style>` : "",
  ].join("");
  const page = `<!doctype html><html lang="en"><head>${head}</head><body>${body}</body></html>`;
  // Only the browser sign-in form loads a third party. No page can be framed.
  let csp = "default-src 'none'; frame-ancestors 'none'; base-uri 'none'";
  csp += form ? "; form-action 'self'" : "; form-action 'none'";
  if (turnstile) csp += "; script-src https://challenges.cloudflare.com; frame-src https://challenges.cloudflare.com";
  if (style) csp += `; style-src 'sha256-${createHash("sha256").update(style).digest("base64")}'`;
  const headers = new Headers({ "content-type": "text/html; charset=utf-8", "content-security-policy": csp, "referrer-policy": form ? "same-origin" : "no-referrer" });
  if (noindex) headers.set("x-robots-tag", "noindex");
  return new Response(page, { status, headers });
}
