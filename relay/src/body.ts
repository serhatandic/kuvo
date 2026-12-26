import type { IncomingMessage } from 'node:http';

/** A request's body, or undefined when it's over `max` bytes. The rest of one too big is let through
 *  unkept: left unread, it would hold up the next request on the same connection. */
export async function readBody(request: IncomingMessage, max: number): Promise<Buffer | undefined> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of request.iterator({ destroyOnReturn: false })) {
    size += chunk.length;
    if (size > max) break;
    chunks.push(chunk);
  }
  if (size <= max) return Buffer.concat(chunks);
  request.resume();
  return undefined;
}
