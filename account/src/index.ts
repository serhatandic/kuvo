// The Worker's only entry point.
import { createWorker, realDeps } from "./app.ts";

export default createWorker(realDeps);
