// Every refusal the service gives, with its HTTP status: the one place they are named.

const STATUS = {
  invalid_request: 400,
  invalid_email: 400,
  missing_idempotency_key: 400,
  no_client_address: 400,
  idempotency_key_reused: 409,
  rate_limited: 429,
  code_recently_sent: 429,
  mail_unavailable: 503,
  unknown_challenge: 400,
  wrong_code: 400,
  code_expired: 400,
  code_used: 400,
  code_replaced: 400,
  too_many_attempts: 429,
  signed_out: 401,
  account_mismatch: 409,
  not_found: 404,
  too_large: 413,
  hold_ended: 409,
  pause_ended: 409,
  flag_ended: 409,
  sales_paused: 409,
  plan_change_unsupported: 409,
  not_resumable: 409,
  sold_out: 409,
  too_many_holds: 429,
  sandbox_limit: 409,
  account_blocked: 403,
  human_check_failed: 403,
  payments_unavailable: 503,
  bad_signature: 401,
  licence_active: 409,
  subscription_ended: 409,
  subscription_change_refused: 409,
  /** It bills several sandboxes: which one to cancel has to be said. */
  several_sandboxes: 409,
  rental_not_stopped: 409,
  export_update_required: 426,
  export_key_missing: 422,
  export_not_holder: 403,
  same_plan: 409,
  no_billing_account: 409,
  /** A sandbox the admin granted: there's no payment to cancel or change. */
  granted_plan: 409,
} as const;

export type ErrorCode = keyof typeof STATUS;

export interface ErrorDetails {
  /** Sent as Retry-After too. */
  retryAfterSeconds?: number;
  attemptsLeft?: number;
}

export class ApiError extends Error {
  readonly code: ErrorCode;
  readonly details: ErrorDetails;
  readonly status: (typeof STATUS)[ErrorCode];

  constructor(code: ErrorCode, details: ErrorDetails = {}) {
    super(code);
    this.code = code;
    this.details = details;
    this.status = STATUS[code];
  }

  toResponse(): Response {
    const headers = new Headers({ "content-type": "application/json" });
    if (this.details.retryAfterSeconds !== undefined) headers.set("retry-after", String(this.details.retryAfterSeconds));
    return new Response(JSON.stringify({ error: this.code, ...this.details }), { status: this.status, headers });
  }
}

export function parseErrorCode(value: string): ErrorCode {
  if (!Object.hasOwn(STATUS, value)) throw new Error(`unknown refusal from the database: ${value}`);
  return value as ErrorCode;
}

export function secondsUntil(at: number, now: number): number {
  return Math.max(1, Math.ceil((at - now) / 1000));
}
