# Additive document versions (OV-12b): reviews and dispositions (2026-12-26)

Row A1 of [prefreeze-findings.md](prefreeze-findings.md). Owner, 2026-12-26: after the freeze a document may gain members that may be left out and new alternatives; a newer build keeps reading the older versions; an older build refuses the newer version and never skips what it does not know.

| Round | Reviewer | Verdict | Findings and what became of them |
|---|---|---|---|
| 1 | Astra, Neon | FAIL, FAIL | A later member under an older number was not refused by the text; the version of a derived Spec was open; types without a version, opaque Vocabulary content and the default members of RS-45 were not covered; OV-12a contradicted the new rule; RS-48 and the Rust surface were not named as limits. All in OV-12b, OV-12a, RS-45 now. `schema::file_name` knew one version for every document and left the public surface; `document_schemas` stays (Astra: it can return the newest of each) |
| 2 | Astra | FAIL | "the lowest version" could be one the build refuses after a major: "the lowest version it reads". RS-45's sentence on defaults was too broad: corrected |
| 2 | Neon | PASS | The same word as a minor; three places of wording: corrected |

Left for the owner: A20 (a new field or variant breaks Rust users unless the types are prepared) and, with A3, two Kernel sections (`ezsdr.rf_path`, entries of `ezsdr.arm_order`) that pass over members they do not know.
A Python client picks the members it knows from an opaque payload; that is stated in OV-12b, not changed.
