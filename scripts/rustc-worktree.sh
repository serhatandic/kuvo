#!/bin/sh
# Cargo hashes this absolute path for workspace members, so their build products
# cannot be mistaken for another checkout's (env!("CARGO_MANIFEST_DIR"), etc.).
exec "$@"
