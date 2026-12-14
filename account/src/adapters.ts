// Every provider the service knows, in the order a new rental tries them. Adding a provider is a
// file of its own (like boat.ts) and a line here; rentals and billing don't change.
import { boatAdapter } from "./boat.ts";
import type { ProviderAdapter } from "./providers.ts";

export const ADAPTERS: readonly ProviderAdapter[] = [boatAdapter];
