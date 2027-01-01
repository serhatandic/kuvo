// A process of its own that sends the release email's next one and is killed on the way, as a crash
// would: no cleanup runs, and only what's in the database file is left. release-mail.test.ts starts it:
//   release-mail-crash.ts <data folder> <sender's address> <now> <where it dies> <settings, JSON>
import { parseConfig } from "../src/config.ts";
import { Hasher } from "../src/crypto.ts";
import { Db, databasePath } from "../src/db.ts";
import type { Deps } from "../src/deps.ts";
import { ResendMailer, type Mail, type Mailer } from "../src/mail.ts";
import { sendNext } from "../src/release-mail.ts";
import { SesMailer } from "../src/ses.ts";

const [folder, endpoint, now, dies, env] = process.argv.slice(2) as [string, string, string, string, string];
const config = parseConfig(JSON.parse(env));
const sender = config.ses ? new SesMailer(config.ses, config.mailFrom, endpoint) : new ResendMailer("test", config.mailFrom, endpoint);
const die = () => process.kill(process.pid, "SIGKILL");
const mailer: Mailer = {
  keyLifetimeMs: sender.keyLifetimeMs,
  async send(mail: Mail) {
    if (dies === "before the sender is asked") die();
    const use = await sender.send(mail);
    if (dies === "before the answer is noted") die();
    return use;
  },
};
const deps = { db: new Db(databasePath(folder)), clock: { now: () => Number(now) }, config, hasher: new Hasher(config.signinSecret), mailer } as unknown as Deps;
await sendNext(deps);
die();
