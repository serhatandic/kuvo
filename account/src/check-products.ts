// An operator's read-only check before enabling sales. No database or
// checkout. Unlike the startup probe, any inconclusive response fails.
import { creemSetupProblem, parseConfig, type Config } from "./config.ts";
import { CREEM_BASE_URLS, CreemClient } from "./creem.ts";
import { LICENCE, PLANS, PRODUCTS, productKey } from "./plans.ts";

export async function checkProducts(client: CreemClient, settings: Config["creem"]) {
  const products = await client.catalogue();
  return PRODUCTS.map(product => {
    const key = productKey(product);
    const price = (product.kind === "licence" ? LICENCE : PLANS[product.plan]).cents[product.billing];
    const period = product.billing === "monthly" ? "every-month" : "every-year";
    const matches = products.filter(p => p.id === settings.products.get(key));
    const item = matches[0];
    if (matches.length !== 1 || !item || item.status !== "active" || item.currency !== "USD" ||
        item.price !== price || item.billing_type !== "recurring" || item.billing_period !== period ||
        item.tax_mode !== "exclusive" || item.trial_period_days) {
      throw new Error(`Check ${key} in the ${settings.mode} store. Expected active, USD ${price} cents, ${period}, tax extra, no trial.`);
    }
    return `${key} OK (USD ${price} cents)`;
  });
}

if (import.meta.main) {
  try {
    const { creem } = parseConfig(process.env);
    const problem = creemSetupProblem(creem, "licence") ?? creemSetupProblem(creem, "sandbox");
    if (problem) throw new Error(problem);
    const client = new CreemClient(CREEM_BASE_URLS[creem.mode], creem.apiKey);
    const checked = await checkProducts(client, creem);
    console.log(`Creem ${creem.mode} key accepted\n${checked.join("\n")}`);
  } catch (error) {
    console.error(error instanceof Error && error.message.startsWith("Check ") ? error.message :
      "Could not verify Creem settings and prices. Leave sales closed.");
    process.exitCode = 1;
  }
}
