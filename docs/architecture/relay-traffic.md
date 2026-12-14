# Relay traffic on three computers

Run `scripts/cargo-box.sh build -p kuvo-box` then
`KUVO_BOX_BIN=$PWD/box/target/debug/kuvo-box scripts/heavy.sh box node protocol/conformance/relay-traffic.mjs`.
The conformance relay has presence events enabled. Each native resident has 60 sessions
and a bot with its own conversation. The main has 300 queue items. After startup, the
harness checks all three can read the last item. No desktop or agent is active.

Idle covers three minutes. One covers 30 seconds including Lab's three seconds offline.
All covers 30 seconds from the relay dropping all sockets together. Each cell counts
outgoing encrypted frames/bytes across all three computers including 17 bytes per relay
header, by the resident's traffic counter. This includes sends to absent recipients.
It excludes control frames, self-addressed fences, HTTP leases and transport overhead.
Multipart copies count once per part. Heartbeat timing and reconnect order vary between runs.

Baseline at `86183c883e` with the debug counter enabled.

| Kind | Idle | One | All |
|---|---:|---:|---:|
| activity | 12/2028 | 6/1014 | 12/2028 |
| agents | – | 6/78576 | 12/157482 |
| archiveCopy | 12/5640 | 6/2820 | 12/5640 |
| ask | – | 4/440 | 10/1100 |
| docs | 110/102140 | 8/7094 | 48/43630 |
| libraryCopy | – | 4/908 | 6/1362 |
| limits | – | 4/1154 | 8/2330 |
| noticeCopy | 12/2040 | 6/1020 | 12/2040 |
| noticeMarks | 12/1848 | 6/924 | 12/1848 |
| other | 20/4770 | 7/1030 | 19/3024 |
| seat | 6/5796 | 10/5538 | 26/14092 |
| setupLists | – | 6/84874 | 12/170353 |
| setupListsAck | 12/1656 | 6/828 | 10/1380 |
| setupListsDelta | 12/2016 | – | – |
| vaultCopies | – | 1/280 | 2/560 |
| workQueue | 22/4410 | 5/949 | 18/3415 |
| Total | 230/132344 | 85/187449 | 219/410284 |
