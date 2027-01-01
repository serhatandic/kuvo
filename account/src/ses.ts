// Amazon SES v2 SendEmail. No automatic retries here: each request can deliver a new copy.
import { createHmac } from "node:crypto";
import type { SesConfig } from "./config.ts";
import { sha256Hex } from "./crypto.ts";
import { MailRefused, type Mail, type Mailer } from "./mail.ts";

/** SigV4 for a POST to a fixed ASCII path with no query. Sign exactly the bytes fetch will send. */
export function signedPost(config: SesConfig, url: URL, service: string, contentType: string, body: string, now: Date) {
  const time = now.toISOString().replace(/[:-]|\.\d{3}/g, "");
  const day = time.slice(0, 8);
  const headers = "content-type;host;x-amz-date";
  const canonical = [
    "POST", url.pathname, "",
    `content-type:${contentType}`, `host:${url.host}`, `x-amz-date:${time}`, "",
    headers, sha256Hex(body),
  ].join("\n");
  const scope = `${day}/${config.region}/${service}/aws4_request`;
  const toSign = `AWS4-HMAC-SHA256\n${time}\n${scope}\n${sha256Hex(canonical)}`;
  const hmac = (key: string | Buffer, data: string) => createHmac("sha256", key).update(data).digest();
  const regionKey = hmac(hmac("AWS4" + config.secretAccessKey, day), config.region);
  const signingKey = hmac(hmac(regionKey, service), "aws4_request");
  const signature = hmac(signingKey, toSign).toString("hex");
  return {
    "content-type": contentType,
    "x-amz-date": time,
    authorization: `AWS4-HMAC-SHA256 Credential=${config.accessKeyId}/${scope}, SignedHeaders=${headers}, Signature=${signature}`,
  };
}

export class SesMailer implements Mailer {
  readonly keyLifetimeMs = 0;
  readonly #config: SesConfig;
  readonly #from: string;
  readonly #url: URL;

  constructor(config: SesConfig, from: string, origin = `https://email.${config.region}.amazonaws.com`) {
    this.#config = config;
    this.#from = from;
    this.#url = new URL("/v2/email/outbound-emails", origin);
  }

  async send(mail: Mail, signal = AbortSignal.timeout(15_000)): Promise<void> {
    const part = (Data: string) => ({ Charset: "UTF-8", Data });
    const body = JSON.stringify({
      FromEmailAddress: this.#from,
      Destination: { ToAddresses: [mail.to] },
      ReplyToAddresses: mail.replyTo ? [mail.replyTo] : undefined,
      Content: { Simple: {
        Subject: part(mail.subject),
        Body: { Text: part(mail.text), Html: mail.html === undefined ? undefined : part(mail.html) },
        Headers: mail.headers && Object.entries(mail.headers).map(([Name, Value]) => ({ Name, Value })),
      } },
    });
    const response = await fetch(this.#url, {
      method: "POST", body, redirect: "error", signal,
      headers: signedPost(this.#config, this.#url, "ses", "application/json", body, new Date()),
    });
    // Never pass through AWS's message. It can contain addresses or parts of the signed request.
    const answer = await response.json().catch(() => null) as Record<string, unknown> | null;
    if (!response.ok) throw sesFailure(response, answer);
    if (typeof answer?.MessageId !== "string" || !answer.MessageId) {
      throw new MailRefused(response.status, "unclear", "Amazon SES didn’t confirm the send.", null, "MissingMessageId");
    }
  }
}

const SES_ERRORS = new Set([
  "AccessDenied", "AccountSuspended", "BadRequest", "ExpiredToken", "IncompleteSignature",
  "InternalFailure", "InternalServerError", "InvalidClientTokenId", "InvalidSignature",
  "LimitExceeded", "MailFromDomainNotVerified", "MessageRejected", "MissingAuthenticationToken",
  "NotFound", "RequestEntityTooLarge", "RequestExpired", "RequestTimeTooSkewed", "RequestTimeout",
  "SendingPaused", "ServiceUnavailable", "SignatureDoesNotMatch", "Throttling", "TooManyRequests",
  "UnrecognizedClient", "Validation",
]);

/** https://docs.aws.amazon.com/ses/latest/APIReference-V2/API_SendEmail.html
 * A server error or timeout can come after acceptance. A 4xx usually means nothing was sent,
 * but may apply to the entire account. Only a definite message failure gives up this address. */
function sesFailure(response: Response, body: Record<string, unknown> | null): MailRefused {
  const { status } = response;
  // AWS restJson1 permits a namespace before '#' and extra detail after ':'.
  const type = response.headers.get("x-amzn-errortype") ?? body?.code ?? body?.Code ?? body?.__type;
  const name = typeof type === "string" ? type.split(":")[0]!.split("#").pop()! : "";
  const code = name.replace(/Exception$/, "");
  const reason = body?.message ?? body?.Message;
  let errorType = SES_ERRORS.has(code) ? name : "unknown";
  if (code === "AccessDenied" && typeof reason === "string") {
    if (/:configuration-set\//i.test(reason)) errorType += " (configuration set)";
    else if (/:identity\//i.test(reason)) errorType += " (identity)";
  }
  const failure = (kind: MailRefused["kind"], why: string) =>
    new MailRefused(status, kind, why, kind === "retry" ? response.headers.get("retry-after") : null, errorType);
  const retry = (why: string) => failure("retry", why);
  if (status >= 500 || status === 408 || code === "RequestTimeout") {
    return failure("unclear", "Amazon SES didn’t confirm the send.");
  }
  if (status === 401 || status === 403) return retry("Amazon SES denied access. Check the key, permissions and server clock.");
  if (status === 429) return retry("Amazon SES asked for a slower pace.");
  switch (code) {
    case "AccountSuspended":
    case "SendingPaused":
      return retry("Amazon SES has stopped sending for this account.");
    case "MailFromDomainNotVerified":
      return retry("Amazon SES couldn’t verify the sending domain.");
    case "LimitExceeded":
    case "TooManyRequests":
    case "Throttling":
      return retry("Amazon SES reached a sending limit.");
    case "NotFound":
      return retry("Amazon SES couldn’t find a resource. Check the region and sending settings.");
    case "RequestEntityTooLarge":
      return failure("refused", "This email is too large for Amazon SES.");
    case "BadRequest":
    case "MessageRejected": {
      // Either can refer to the sender (including an unverified identity). A missing or
      // unfamiliar explanation is insufficient evidence to discard someone's mail.
      if (typeof reason === "string") {
        if (/\b(invalid (recipient|destination|to address)|recipient (address )?is (invalid|malformed))\b/i.test(reason)) {
          return failure("refused", "Amazon SES rejected the recipient address.");
        }
        if (/\b(invalid (message )?content|message (is )?too large|message contains a virus)\b/i.test(reason)) {
          return failure("refused", "Amazon SES rejected the message content.");
        }
      }
      return retry("Amazon SES rejected the request. Check the sending settings and verified addresses.");
    }
    default:
      return retry(`Amazon SES refused the request (HTTP ${status}). Check the sending settings.`);
  }
}
