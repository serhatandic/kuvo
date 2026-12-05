# boat.dev API shapes

Answers as boat.dev's API reference documents them (https://docs.boat.dev/api/v1 and the
`api/reference/*` pages, read 5 December 2026): field names, wrapping keys, status codes and
error bodies. They are written from the documentation's schemas and examples, not captured from
the live API, and hold no real ids or keys. `test/fake-boat.ts` answers with them; the account
service's boat client is tested against it. When a live answer differs, change the sample first,
then the client.
