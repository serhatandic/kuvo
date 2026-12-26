# Security policy

## Reporting a vulnerability

Please do not open a public issue for a vulnerability. Use GitHub's
[private vulnerability reporting](https://github.com/serhatandic/kuvo/security/advisories/new)
so the report, reproduction steps, and any proposed fix remain private. If you
can't use it, email [info@kuvo.run](mailto:info@kuvo.run) instead.

Include your Kuvo version, the system it runs on (macOS, Windows or Linux) and,
if another of your computers is involved, that one's version and system too.
Describe the impact and the smallest reproduction you can provide. Kuvo's sessions and logs can contain your
prompts, code, file paths and account names, so remove anything identifying
from logs and screenshots before you share them.

You should receive an acknowledgement within seven days. Confirmed issues will
be coordinated privately until a fix and release are available.

## Scope

Reports are especially welcome about:

- signed releases, updates and installers, and what Kuvo checks before it runs them
- adding a computer (the code and its approval), the encrypted connection between
  computers through the relay, and the app's local connection to Kuvo on its computer
- the browser agents use, and what pages in it can reach
- approvals of what an agent may do, and the sandbox on macOS and Linux
- the Vault, sign-ins to agents and services, and API keys
- skills, integrations and bots added from the Marketplace or a link
- attachments, and what Kuvo passes to a model

[Security](docs/architecture/security.md) says what protects each part, and which
gaps are known.

Vulnerabilities in a coding agent itself should go to its maker. Tell us too if
the way Kuvo runs it makes one easier to exploit.

Kuvo does not accept outside pull requests or code contributions. For
non-security bugs and ideas, use [GitHub issues](https://github.com/serhatandic/kuvo/issues).

## Supported versions

Security fixes go into the newest version. Today that is the 0.8 beta, for Mac,
Windows and Linux; 0.8.0 is the next stable version. Older versions, 0.7.2
included, don't get fixes of their own: update to the newest.
