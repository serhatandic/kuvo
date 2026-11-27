// The website's waitlist form proves a person sent it: a Cloudflare Turnstile token, checked here
// with Cloudflare before the join counts. The app's joins are signed in and skip it.

export interface HumanCheck {
  /** Whether `token` (from the form) proves a person, asked from `ip`. */
  verify(token: string | null, ip: string): Promise<boolean>;
}

/** No secret set: every join passes (local runs, or before the website adds Turnstile). */
export const noHumanCheck: HumanCheck = { verify: async () => true };

/** https://developers.cloudflare.com/turnstile/get-started/server-side-validation/ */
export class Turnstile implements HumanCheck {
  readonly #secret: string;
  readonly #endpoint: string;

  constructor(secret: string, endpoint = "https://challenges.cloudflare.com/turnstile/v0/siteverify") {
    this.#secret = secret;
    this.#endpoint = endpoint;
  }

  async verify(token: string | null, ip: string): Promise<boolean> {
    if (!token) return false;
    const response = await fetch(this.#endpoint, {
      method: "POST",
      body: new URLSearchParams({ secret: this.#secret, response: token, remoteip: ip }),
      signal: AbortSignal.timeout(10_000),
    });
    if (!response.ok) throw new Error(`Turnstile answered ${response.status}`);
    const answer = (await response.json()) as { success?: unknown };
    return answer.success === true;
  }
}
