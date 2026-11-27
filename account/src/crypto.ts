// Random ids, codes and tokens, and the keyed hashes that keep codes, IPs and emails out of the database.

const encoder = new TextEncoder();

function hex(bytes: ArrayBuffer | Uint8Array): string {
  return Array.from(new Uint8Array(bytes), (b) => b.toString(16).padStart(2, "0")).join("");
}

function base64url(bytes: Uint8Array): string {
  let s = "";
  for (const b of bytes) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function randomBytes(length: number): Uint8Array {
  return crypto.getRandomValues(new Uint8Array(length));
}

/** A random id with a readable prefix, such as `acc_3f9a…`. */
export function randomId(prefix: string): string {
  return `${prefix}_${hex(randomBytes(16))}`;
}

/** A session token: 256 random bits. Only its hash is stored. */
export function randomToken(): string {
  return `kas_${base64url(randomBytes(32))}`;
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

export async function sha256Hex(value: string): Promise<string> {
  return hex(await crypto.subtle.digest("SHA-256", encoder.encode(value)));
}

/** Compares two secrets without leaking where they differ (or their lengths). */
export async function secretsEqual(a: string, b: string): Promise<boolean> {
  const [da, db] = await Promise.all([sha256Hex(a), sha256Hex(b)]);
  let diff = 0;
  for (let i = 0; i < da.length; i++) diff |= da.charCodeAt(i) ^ db.charCodeAt(i);
  return diff === 0;
}

/** What a keyed hash is for; part of the hashed text, so one value hashes differently per use. */
export type HashPurpose = "code" | "rate" | "ip";

/** HMAC-SHA-256 with the server secret. */
export class Hasher {
  private readonly key: Promise<CryptoKey>;

  constructor(secret: string) {
    this.key = crypto.subtle.importKey("raw", encoder.encode(secret), { name: "HMAC", hash: "SHA-256" }, false, [
      "sign",
    ]);
  }

  async hmac(purpose: HashPurpose, value: string): Promise<string> {
    return hex(await crypto.subtle.sign("HMAC", await this.key, encoder.encode(`${purpose}:${value}`)));
  }
}
