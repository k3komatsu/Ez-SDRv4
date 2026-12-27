# Small Kernel fixes (D18, A15, A36, A37): dispositions

Reviews of the code, 2026-12-28: Astra PASS (4 minor), Neon FAIL (1 major, 3 minor).

| Finding | Disposition |
|---|---|
| Neon 1 (major): two blocks with the same bytes differ when one lies in a longer pool slot, and `buffer().len_bytes` states the slot's length | taken: `new_host` states the block's own length (row KS2-16) |
| Neon 2: `hd_03_a_buffer_short_for_the_consumers_contract_reads_empty` tested an empty slice | taken: the block holds 8 bytes of the 16 the consumer needs |
| Neon 3, Astra A36: an object handed over under an executor's or a Sink's name can satisfy another binding's search | not taken: such a call is refused either way, at derivation or by KC-4 at `validate`, and no Module of the tree has both roles |
| Neon 4, Astra A15: the test helper inferred the channels from the bytes; texts call the new hashes historical | taken: the helper reads the header and asserts the length. The code before the change, run with this helper, gives the seven new hashes: only the phantom channel left them |
| Astra D18: the declared inputs are searched for every burst of a Module | taken in part: only when the burst leaves a field out. No index: a Spec declares a handful of inputs |
| Astra A37: a negative case accepts any refusal | taken: it asserts RS-25a's text |
