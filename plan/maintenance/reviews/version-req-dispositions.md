# Dispositions: version requirements (pre-freeze finding A7)

Reviews of 2026-12-27: Astra (FAIL, six majors) and Neon (FAIL, five majors). Decisions by the orchestrator.

## Astra

| # | Finding | Disposition |
|---|---|---|
| 1 | Missing and foreign component hashes accepted | **fixed**: an Island's report names exactly its components and no other report names any; the Manifest's records come from those reports (MA-19b, VRQ-5, VRQ-6, VRQ-12) |
| 2 | RS-25a resolves the child in the parent's registry | **fixed**: each side in its own registry, an unresolved binding is that error (VRQ-7, VRQ-8) |
| 3 | `connect` cannot use KC-4's one object | **open**, older than A7: confirmed in `implicit_spec`, row A36 |
| 4 | A wedged instance loses its profile | **fixed**: the admitted `ProfileRef` is kept with the slot (MA-10, VRQ-9) |
| 5 | A named profile is ignored when none is reported | **fixed**: refused (SB-22f, VRQ-10); one version of each profile name is a producer obligation (MA-10) |
| 6 | A refused Run records written hashes | **fixed** for `components`: only reported hashes, also those before a later failure (VRQ-4, VRQ-11, VRQ-12). `modules[]` unchanged: KC-45 says that in a refused Run it is what would have run |
| 7 | `^0.0.3` admits `0.0.4` | **refused**: the owner accepted "for 0.x the minor number agrees", which is MA-33; pinned in `ma_33_caret_table` |
| 8 | Selector JSON splits `1` and `1.0` | **open**, row A37: `canonical_json` gives SB-6's equality only up to 2^53 |
| 9 | Documents still say `impl.hash` is mandatory | **fixed** |
| 10 | Profile refusals hide what was asked | **fixed** by `ProfileReq::resolve` |

## Neon

| # | Finding | Disposition |
|---|---|---|
| 1 | Component hashes | as Astra 1 |
| 2 | RS-25a registry; child's profile version | registry as Astra 2; profile version **refused** as a separate check: one resolved Module has one version of each profile name, so the Module comparison covers it |
| 3 | `profile` present on one side only | named and not reported as Astra 5; reported and not named **refused**: it stays accepted, a binding that names none requires none (SB-22f) |
| 4 | Profile lost in cleanup | as Astra 4 |
| 5 | No `ProfileReq::resolve`; the Mock takes the first match | **fixed**: one helper for both `resolve`s, used by the Mock and the UHD Module; `admits` stays for SB-22f |
| 6 | A wrong id reads "registered: none"; no dedup | wrong id **fixed** (`ModuleReq::resolve_own`, VRQ-13); dedup **refused**: a registry cannot hold one version twice |
| 7 | Refusal texts; `catalogue::assemble` checks no Executor version | texts **fixed** ("resolves to", the `catalogue.rs` comment). The Executor's version is **unchanged**: `validate` compares the resolved Module with the Executor's descriptor and refuses a requirement nothing satisfies (SB-22e, SB-22f), so no wrong version runs; it is a failed Run rather than `EA-7`, as for a Link |
| 8 | Stale text in specs 04, 06, 14 and a doc comment | **fixed** |
| 9 | Tests that pass with the defects | **fixed** with the tests above, and `from_binding` cases for the Mock, UHD and the simulation engine |
| surface | `Ord`/`Hash` on the requirement types, `ModuleReq::admits` | **refused**: each can be added later without a break (`ProfileRef` gained `Ord` for the shared helper) |

Re-check (Neon, FAIL with two minor findings): the refusal of an unknown profile name now lists the profiles there are (`no profile is named ideal; available: x3xx 0.1.0`), and rows VRQ-14 and VRQ-15 cover the profile's own resolution.

Blind prediction (2026-12-27, nine cases): every predicted behaviour was right; the reader did not know "caret requirement", so the schema texts say it in plain words, and the refusal of an unknown profile name says that the name is unknown. The first gate failed on row J104, whose mutant named a variable the change removed; the row was repaired.
