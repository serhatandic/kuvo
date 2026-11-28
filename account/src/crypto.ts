// Random ids, codes and tokens, and the keyed hashes that keep codes, IPs and emails out of the database.

import { createHash, createHmac, randomBytes, timingSafeEqual } from "node:crypto";

/** A random id with a readable prefix, such as `acc_3f9a…`. */
export function randomId(prefix: string): string {
  return `${prefix}_${randomBytes(16).toString("hex")}`;
}

/** A token handed out once (a session, a waitlist confirmation): 256 random bits. Only its hash is stored. */
export function randomToken(prefix: string): string {
  return `${prefix}_${randomBytes(32).toString("base64url")}`;
}

export const CODE_ALPHABET = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
export const CODE_LENGTH = 8;

/** A sign-in code. 32 letters divide 256 evenly, so masking a byte keeps every letter equally likely. */
export function randomCode(): string {
  return Array.from(randomBytes(CODE_LENGTH), (b) => CODE_ALPHABET[b & 31]).join("");
}

/** What people type, as the code it means: lowercase, spaces and hyphens accepted. */
export function normalizeCode(typed: string): string {
  return typed.replace(/[\s-]+/g, "").toUpperCase();
}

export function sha256Hex(value: string): string {
  return createHash("sha256").update(value).digest("hex");
}

/** Compares two secrets without leaking where they differ (or their lengths). */
export function secretsEqual(a: string, b: string): boolean {
  return timingSafeEqual(createHash("sha256").update(a).digest(), createHash("sha256").update(b).digest());
}

/** HMAC-SHA-256 of `message` with `key`, as hex. */
export function hmacHex(key: string, message: string): string {
  return createHmac("sha256", key).update(message).digest("hex");
}

/** What a keyed hash is for; part of the hashed text, so one value hashes differently per use. */
export type HashPurpose = "code" | "rate" | "ip";

/** HMAC-SHA-256 with the server secret. */
export class Hasher {
  readonly #secret: string;

  constructor(secret: string) {
    this.#secret = secret;
  }

  hmac(purpose: HashPurpose, value: string): string {
    return hmacHex(this.#secret, `${purpose}:${value}`);
  }
}
