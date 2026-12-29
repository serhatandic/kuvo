import assert from "node:assert/strict";
import { it } from "node:test";
import {
  adminAlertMail, licencePaidTwiceMail, mainComputerHeldMail, paymentFailedMail, planEndedMail, releaseOutMail,
  rentalExportReminderMail, roomOnWaitlistMail, signInCodeMail,
} from "../src/mail.ts";
import { EXPORT_DAYS } from "../src/plans.ts";

const to = "lea@example.com";
const code = "R7KT38NJ";
const portal = "https://billing.example.com/portal/123";

const messages = {
  "sign-in": signInCodeMail(to, code),
  "waitlist": roomOnWaitlistMail(to, "starter"),
  "release": releaseOutMail(to, "linux", { website: new URL("https://kuvo.run"), unsubscribe: "https://kuvo.run/unsubscribe/123" }),
  "payment-failed": paymentFailedMail(to, null, portal),
  "plan-ended": planEndedMail(to, { plan: "pro", remaining: EXPORT_DAYS }),
  "export-reminder": rentalExportReminderMail(to, "max", 2),
  "main-computer-held": mainComputerHeldMail(to, "starter", Date.UTC(2027, 0, 1)),
  "admin-alert": adminAlertMail(to, "test <alert>", "abc\n<account> & 123"),
};

for (const [kind, mail] of Object.entries(messages)) {
  it(`${kind} has a plain-text part and a Kuvo card`, () => {
    assert.ok(mail.text.trim());
    assert.ok(mail.html);
    assert.ok(mail.html.includes(`data-kuvo-mail="${kind}"`));
    assert.match(mail.html, /<table role="presentation"/);
    assert.match(mail.html, /<h1\b[^>]*>[^<]+<\/h1>/);
    assert.match(mail.html, /prefers-color-scheme:\s*dark/);
  });
}

it("subscription cards omit the footer row while sign-in keeps its warning", () => {
  for (const mail of [messages["payment-failed"], licencePaidTwiceMail(to), messages["plan-ended"],
    planEndedMail(to, null), messages["export-reminder"], messages["main-computer-held"]]) {
    assert.doesNotMatch(mail.html!, /class="muted footer"|We sent this to/);
    assert.doesNotMatch(mail.text, /We sent this to/);
  }
  assert.match(messages["sign-in"].html!, /If it wasn’t you/);
});

it("both versions of the ended and reminder emails explain how to get the files back", () => {
  for (const mail of [messages["plan-ended"], messages["export-reminder"], rentalExportReminderMail(to, "starter", 1)]) {
    for (const part of [mail.text, mail.html!]) {
      assert.match(part, /Resubscribe in Kuvo.*it comes back as it was, or export your files\. After that, it('|&#39;)s deleted\./);
      assert.doesNotMatch(part, /Renew/);
    }
  }
  assert.ok(messages["plan-ended"].text.includes(`Everything on it is kept for ${EXPORT_DAYS} days. `));
  assert.ok(planEndedMail(to, { plan: "pro", remaining: 1 }).text.includes("Everything on it is kept for 1 day. "));
  assert.ok(messages["export-reminder"].text.includes("Everything on it is kept for 2 days more. "));
  assert.ok(rentalExportReminderMail(to, "starter", 1).text.includes("Everything on it is kept for 1 day more. "));
});

it("puts the code first in the subject and in one piece in both bodies", () => {
  const mail = messages["sign-in"];
  assert.equal(mail.subject.split(" ")[0], code);
  assert.ok(mail.text.includes(code));
  assert.ok(mail.html?.includes(`>${code}<`));
});

it("only offers a billing button when there is a portal link", () => {
  assert.ok(messages["payment-failed"].html?.includes(`href="${portal}"`));
  for (const link of [null, "javascript:invalid"]) {
    const fallback = paymentFailedMail(to, "starter", link);
    assert.ok(fallback.html);
    assert.doesNotMatch(fallback.html, /<a\b/);
  }
});

it("treats alert data as text in both parts", () => {
  const mail = messages["admin-alert"];
  assert.ok(mail.text.includes("<account>"));
  assert.ok(mail.html);
  assert.doesNotMatch(mail.html, /<account>|<alert>/);
  assert.ok(mail.html.includes("account"));
});
