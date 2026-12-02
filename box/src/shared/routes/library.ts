// The Library (PROTOCOL.md, "Per area"): what was handed over to you on each of your computers (a
// file an agent showed, a picture it generated, a file you attached), gathered by the box a client
// asks; an item's file and thumbnail; removing one from it. Times are seconds since 1970.

import { bool, BYTES, list, map, nullable, number, object, type RouteShape, string, words } from "../shape";
import { PENDING_COMPUTERS } from "./list-computers";

/** One thing handed over, with the computer it's on. */
export const LIBRARY_ITEM = object({
  id: string,
  name: string,
  kind: words("image", "document", "page", "other"),
  type: string,
  how: words("shown", "generated", "attached"),
  path: string,
  "originalPath?": string,
  "missing?": bool,
  // True if the image is in this computer's managed store, not just at its source.
  "stored?": bool,
  "bot?": string,
  "session?": string,
  "group?": string,
  "message?": string,
  "part?": string,
  at: number,
  "hidden?": number,
  there: bool,
  thumbnail: bool,
  "computer?": object({ key: string, name: string, "here?": bool }),
});

/** The Library: its newest items across your computers, the bots with something in it and whether
 * your own sessions have, and how each computer's part stands. */
const BOT = { id: string, name: nullable(string), "look?": object({ "color?": string, "shape?": string, "face?": string }) } as const;
export const LIBRARY_COPY = {
  items: list(LIBRARY_ITEM),
  botNames: map(string),
  "storeBytes?": number,
  "storeLimitBytes?": number,
  sources: object({ bots: list(object(BOT)), you: bool }),
};
export const LIBRARY = object({ ...PENDING_COMPUTERS,
  items: list(LIBRARY_ITEM),
  more: bool,
  sources: object({ bots: list(object({ ...BOT, computer: string })), you: bool }),
  computers: list(object({ key: string, name: string, "here?": bool, state: words("here", "there", "receiving", "away", "older", "failed"), "message?": string, "seen?": number, "storeBytes?": number, "storeLimitBytes?": number })),
});

export const LIBRARY_ROUTES: RouteShape[] = [
  // The Library on the line: kept copies of every computer's part, filtered on the box; away rows keep `seen`.
  { route: "GET kuvo/setup/library/events", feature: "line.merged-library", answers: { 200: LIBRARY, 400: object({ message: string }), 405: object({ message: string }) } },
  // The newest 1,000 items across your computers, each with its computer (`source`, `kind`, `q`, `hidden`).
  { route: "GET kuvo/library", feature: "library", answers: { 200: LIBRARY } },
  // One item; `computer=<key>` for one on another computer, asked by mail.
  { route: "GET kuvo/library/:id", feature: "library", answers: { 200: LIBRARY_ITEM } },
  // An item's bytes (the Library copy for saved images; 410 when unavailable).
  { route: "GET kuvo/library/:id/file", feature: "library", answers: { 200: BYTES } },
  // A PNG thumbnail, or the picture as it is; 404 for none.
  { route: "GET kuvo/library/:id/thumbnail", feature: "library", answers: { 200: BYTES } },
  // Removes an item from the Library (`{hidden}`; false puts it back); unreferenced Library image copies are released.
  { route: "POST kuvo/library/:id/hide", feature: "library", answers: { 200: LIBRARY_ITEM } },
];
