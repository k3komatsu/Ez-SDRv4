# The freeze review of the Kernel, 2026-12-29

Scope and question (owner, 2026-12-29): specs 01 to 06, `ezsdr-kernel`, `schemas/`; is what is there right, and can we keep it? Fable and Astra read the Kernel apart, with no summary of earlier reviews; Neon read what the changes since 2026-12-25 do to each other. Base: `964989e0`'s tree. The orchestrator followed or ran every finding.

| Finding | By | Checked | Done |
|---|---|---|---|
| An integer from 2^63 up becomes a float silently (SB-4) | Fable B-1 | ran | refused by the Kernel, and outside 64 bits by the Python client |
| A float half way between two shortest decimals hashes unlike `Number::toString` (OV-15) | Astra FR-01 | ran; V8 and CPython agree against us | even digit; 4 000 000 numbers equal to V8's |
| A list is read as an object's members in order (OV-10, SB-9) | Astra FR-02 | ran | the four document readers check the JSON types of the generated schema |
| A hot decoder that waits holds the event locks past the cleanup's deadline (KC-44) | Astra FR-03 | read | RS-32d forbids a decoder to wait: it is a `fn` over bytes. Moving the call out of the locks changes no promise and can follow |
| A hot decoder's panic loses the bodies taken from the queues (RS-35) | Astra FR-04 | read | contained; the bytes stay as `undecoded` |
| A registered check's panic at the runtime stage leaves an armed Run without cleanup or Manifest (SB-30) | Astra FR-05 | read | contained; the check refuses |
| A clock ended between its domain and its record stays running in the record (TM-12) | Astra FR-06 | read; the test's race | one hold of the lock; one snapshot for the Manifest |
| A refused Session entry skips the round and the settling (KC-28 step 6) | Astra FR-07 | read | as the rule says |
| No place for the late outcome of a burst that opens and ends in one block (SC-29a) | Astra FR-08 | read | the rule names `then_ended.late_by` |
| A relation's drift product rounds past its bound | Astra FR-09 | read | left: it needs a drift above about 1e-3 over more than 2^53 ticks; repairable in a patch |
| A declared range with its ends in the wrong order overlaps (SB-6) | Astra FR-10 | read | holds nothing |
| The surface guard holds names, not types, signatures or trait methods (OV-12c) | Fable L-1, Astra FR-11, Neon F-4 | ran `cargo-semver-checks` 0.52: 4 of 9 planted breaks | `kernel_surface_signatures.txt` |
| `testing` through a build dependency or a renamed one is not seen (OV-12c) | Neon F-4 | read | seen |
| `ChannelMask` and `BlockFlags` promise a widening their functions forbid | Fable L-2 | read | the text says how they would grow |
| A Module's `Abort` can name the client as the cause (KC-24) | Fable L-3 | read | `Abort { message }` |
| `BuildInfo` cannot gain a field (OV-12c) | Neon F-3 | read | `non_exhaustive`, `new` |
| SB-5 says `nearest` replaces every one-sided wish, SB-6 refuses a value outside the device's range | Neon F-1 | read | SB-5 corrected |
| The schema tools know only `*.v1.json` | Fable L-4, Neon F-2 | read | left: a key can carry the version, and nothing public changes; with the first `v2` |
| Four texts of removed things (RS-38, MA-25, MA-5a, `GapCause`) | Neon F-5 | read | corrected |

The after-freeze Issues #168 to #178 need no change of a Kernel type or document: they are the Python client's, a Module's selector keys and parameters, SigMF metadata, or the simulator's.

## The review of the repairs (Opus: PASS, [report](freeze-fix-opus.md))

| Finding | Done |
|---|---|
| M-1, M-2: the list misses trait implementations for types of other crates, those a macro writes, and the public paths | listed |
| M-3: a refused child Run leaves a requested end pending (KC-29) | settles, `kc_29_a_refused_child_settles_an_end_requested_before_it` |
| M-4: Actions and Events read on their own still take a list as an object | left; OV-10 says such a document is outside every promise |
| M-5: a float of 2^63 or more written as bare digits is refused as an integer | SB-4 says how to write it |
| M-6: nothing holds the Manifest's one reading of the clocks | a comment at the call |

## The review of the repairs (Neon: FAIL with 4 majors, [report](freeze-fix-neon.md))

| Finding | Done |
|---|---|
| Major 1, 2: re-exports and a macro's implementations are not listed | as Opus M-1, M-2 |
| Major 3: a trait implementation's associated types and constants are not listed | listed |
| Major 4: MA-13 still puts the `StopCause` on `Action::Abort` | corrected |
| Minor 1: private `wire` conversions stand in the list | left: a line too many asks a reader once; a testing-only constant is now left out |
| Minor 2, 3: EA-2 lacks the client's refusal, S1 the way a mask widens | written |
| Minor 4: a refusal names another alternative's word instead of the wrong member | names the member |
| Minor 5: two tests do not show what they say | a `range` with a list, and a round after a refusal |

## Neon's re-check (every finding resolved; FAIL with one new major, a text)

| Finding | Done |
|---|---|
| Major: MA-46 also puts the `StopCause` on `Abort` | corrected; no other text does (searched) |
| Minor: an associated type of a Kernel trait on another crate's type is not listed | listed |
| Minor: a member another alternative lacks hides the type refusal | the type refusal first |
