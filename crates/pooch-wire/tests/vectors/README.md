# Golden wire vectors

`entries.txt` holds one block per entry, separated by blank lines. Lines
starting with `#` are comments.

```
name: <vector name>
seed: <hex, 32 bytes: the Ed25519 secret seed of the signing device>
hex:  <hex of the full encoded entry, signature included>
id:   <hex of the entry ID = BLAKE3-256 of the encoded entry>
```

What an implementation should check for each block:

1. `BLAKE3(hex) == id`.
2. The bytes decode as an entry (see `../../cddl/entry.cddl`), and
   re-encoding the decoded entry gives back exactly the same bytes.
3. The `device` field is the public key of `seed`, and the signature
   verifies (Ed25519, strict) over the signed form: the same map with the
   `sig` pair (key 13) removed and the header changed from 14 pairs (`0xae`)
   to 13 (`0xad`).
4. Ed25519 signing is deterministic, so signing the same fields with `seed`
   gives exactly `hex`.

The entries come from `../golden.rs`, which builds them from fixed seeds
and a fixed timestamp (2026-01-01T00:00:00Z). Reference IDs are mostly
fixed filler hashes (`0x0a0a…`, `0xc1c1…`), so the entries are not a
consistent community history; they exist to pin the encoding.

The test `golden_vectors_match` fails if the encoding changes in any way
and prints the blocks it expected. Only update this file on purpose,
together with a protocol version bump once the format is released.

## Heads statements (spike 8)

`statements.txt` holds heads statements in the same block format. `seed`
is the signing device's seed, `hex` the full encoded statement and `id` the
statement's ID. For each block:

1. The bytes decode as `[head, base / null, [[log, [head…]]…]]` and
   re-encode to the same bytes, where `head` is `[community, signer, device,
   seq, prev / null, step / null, mail, list, sig]`.
2. `BLAKE3(head) == id`.
3. If there is a `base`, it is the ID of an earlier block, and the logs are
   those whose heads differ from that statement's: the others are the same.
4. `list` is BLAKE3 of `["pooch/heads-list/v1", [[log, [head…]]…]]` with
   all logs.
5. `device` is the public key of `seed`, and `sig` verifies (Ed25519,
   strict) over `["pooch/heads-statement/v4", community, signer, device,
   seq, prev / null, step / null, mail, list]`.

The test `statement_vectors_match` in `../golden.rs` builds them.

## Files (spike 9)

`files.txt` holds a file manifest, the associated data of a sealed chunk
and one of each file channel message (`../../cddl/file.cddl`), as `hex` and
`id` (BLAKE3-256 of the bytes; for the manifest that is the file's ID).
There is no `seed`: none of them is signed. Each decodes and re-encodes to
the same bytes. The test `file_vectors_match` builds them.
