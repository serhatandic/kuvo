// What an ended rental's export is, whatever provider holds its disk: the files the person gets,
// each one its chunks in order, every chunk with its size, SHA-256 and a time-limited link. The
// owner's box downloads and checks it; the service never sees the bytes, and names no provider in it.

/** The one format there is. */
export const EXPORT_FORMAT = "chunks-v1";

export interface ExportChunk {
  size: number;
  /** Lowercase hex SHA-256 of the chunk's bytes. */
  sha256: string;
  /** Where its bytes are (signed, time-limited, no credentials of the service's). */
  url: string;
}

/** One file of the export: its bytes are its chunks' bytes in order. */
export interface ExportEntry {
  /** Its file name: plain, no folders, never `README.txt` (the box writes that). */
  name: string;
  size: number;
  chunks: ExportChunk[];
}

export interface ExportManifest {
  format: typeof EXPORT_FORMAT;
  entries: ExportEntry[];
}

/** Bounds a box holds an export to: the same, so the service never passes one a box would refuse. */
export const EXPORT_LIMITS = { bytes: 1024 ** 4, entries: 8192, chunks: 8192 } as const;
/** A plain file name any computer can write, that fits a tar header (100 bytes): no folders, no leading or trailing dot, no Windows device name. */
const NAME = /^[A-Za-z0-9](?:[A-Za-z0-9._-]{0,98}[A-Za-z0-9_-])?$/;
const DEVICE = /^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\.|$)/i;
const SHA256 = /^[a-f0-9]{64}$/;

class InvalidExport extends Error {
  constructor(reason: string) { super(`Invalid export manifest: ${reason}`); }
}

function link(given: unknown): string {
  if (typeof given !== "string" || given.length > 4096) throw new InvalidExport("link");
  let parsed: URL;
  try { parsed = new URL(given); } catch { throw new InvalidExport("link"); }
  // (Plain http only to this machine: a provider's stand-in in tests. A release box refuses it too.)
  if (parsed.username || parsed.password || parsed.hash || !(parsed.protocol === "https:" || (parsed.protocol === "http:" && parsed.hostname === "127.0.0.1"))) {
    throw new InvalidExport("link");
  }
  return parsed.toString();
}

/**
 * A provider's manifest checked whole, or an error: every file named once, with at least one chunk,
 * its size its chunks' sizes, every chunk's digest and link well formed, within the bounds. What's
 * returned has only these fields, so nothing else a provider adds reaches the box.
 */
export function checkExportManifest(given: unknown): ExportManifest {
  const manifest = given as Partial<ExportManifest> | null;
  if (!manifest || manifest.format !== EXPORT_FORMAT || !Array.isArray(manifest.entries)) throw new InvalidExport("format");
  if (!manifest.entries.length || manifest.entries.length > EXPORT_LIMITS.entries) throw new InvalidExport("entries");
  const names = new Set<string>(["readme.txt"]);
  let total = 0, chunks = 0;
  const entries = manifest.entries.map((entry: Partial<ExportEntry>) => {
    if (typeof entry?.name !== "string" || !NAME.test(entry.name) || DEVICE.test(entry.name) || names.has(entry.name.toLowerCase())) throw new InvalidExport("name");
    names.add(entry.name.toLowerCase());
    if (!Array.isArray(entry.chunks) || !entry.chunks.length) throw new InvalidExport("chunks");
    chunks += entry.chunks.length;
    if (chunks > EXPORT_LIMITS.chunks) throw new InvalidExport("chunks");
    let size = 0;
    const checked = entry.chunks.map((chunk: Partial<ExportChunk>) => {
      if (!Number.isSafeInteger(chunk?.size) || chunk!.size! < 1 || typeof chunk!.sha256 !== "string" || !SHA256.test(chunk!.sha256)) throw new InvalidExport("chunk");
      size += chunk!.size!;
      return { size: chunk!.size!, sha256: chunk!.sha256, url: link(chunk!.url) };
    });
    if (entry.size !== size) throw new InvalidExport("size");
    total += size;
    if (total > EXPORT_LIMITS.bytes) throw new InvalidExport("size");
    return { name: entry.name, size, chunks: checked };
  });
  return { format: EXPORT_FORMAT, entries };
}

/**
 * The same export as boxes released before chunks-v1 read it: each file a "generation", its chunks
 * in order, all of one snapshot, and no inventory. Such a box names the files `generation-*.tar.zst`
 * itself. INTERIM: only for those boxes; goes once every box that can export sends `?format=chunks-v1`
 * (released from the commit that added this file on).
 */
export function releasedBoxManifest(manifest: ExportManifest) {
  const snapshotId = "export";
  return {
    type: "snapshot.download", snapshotId, generation: manifest.entries.length - 1, inventory: null,
    chunks: manifest.entries.flatMap((entry, generation) => entry.chunks.map((chunk, chunkIndex) => ({
      snapshotId, generation, chunkIndex, sizeBytes: chunk.size, sha256: chunk.sha256, signedUrl: chunk.url,
    }))),
  };
}
