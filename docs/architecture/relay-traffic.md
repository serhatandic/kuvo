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

Each cell shows baseline (`86183c883e` with the debug counter) → revised (`de1550ad95`).
A dash means zero. The counter groups unclassified mail, including setup authority messages,
under `other`. It counts a directory carrying a request under its directory kind.

| Kind | Idle | One | All |
|---|---:|---:|---:|
| activity | 12/2028 → 6/1014 | 6/1014 → 8/1352 | 12/2028 → 12/2028 |
| agents | – → – | 6/78576 → – | 12/157482 → – |
| agentsAt | – → – | – → 6/828 | – → 12/1686 |
| archiveCopy | 12/5640 → 6/2820 | 6/2820 → 8/3760 | 12/5640 → 12/5640 |
| ask | – → – | 4/440 → 4/440 | 10/1100 → 10/1100 |
| docs | 110/102140 → 26/14780 | 8/7094 → 2/854 | 48/43630 → 11/5462 |
| libraryCopy | – → – | 4/908 → 4/908 | 6/1362 → 7/1589 |
| limits | – → – | 4/1154 → 4/1154 | 8/2330 → 8/2330 |
| noticeCopy | 12/2040 → 6/1020 | 6/1020 → 8/1360 | 12/2040 → 12/2040 |
| noticeMarks | 12/1848 → 6/924 | 6/924 → 8/1232 | 12/1848 → 12/1848 |
| other | 20/4770 → 20/4770 | 7/1030 → 7/1030 | 19/3024 → 19/3024 |
| seat | 6/5796 → 6/5796 | 10/5538 → 10/5538 | 26/14092 → 26/14092 |
| setupLists | – → – | 6/84874 → – | 12/170353 → – |
| setupListsAck | 12/1656 → 6/828 | 6/828 → 8/1104 | 10/1380 → 10/1380 |
| setupListsDelta | 12/2016 → 6/1008 | – → 8/1344 | – → 12/2016 |
| vaultCopies | – → – | 1/280 → 1/280 | 2/560 → 2/560 |
| workQueue | 22/4410 → 22/4410 | 5/949 → 5/949 | 18/3415 → 18/3415 |
| Total | 230/132344 → 110/37370 | 85/187449 → 91/22133 | 219/410284 → 183/48210 |

Session lists and agent directories together made up 80% of the relay restart bytes.
Neither was sent whole on either warm reconnect after the change. The Work Queue already
exchanged positions. Its 300 items went across at startup, then stayed on each computer.
Idle traffic averaged 14,705 → 4,152 bytes per computer per minute. Signed setup documents
accounted for most of the savings. Heartbeats still check document digests, queue positions
and list freshness, including activity, archives and notices. The shorter run can include
different numbers of these heartbeats, so differences of one round are timing noise.

These runs model lost connections with residents still running. A resident restart loses
its in-memory send history. Unknown revisions, a peer missing its base, or an older peer
can still require whole copies. The measurements do not establish the cause of production
bursts with other data sizes, release combinations or active clients.
