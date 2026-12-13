# Claude Subagent Usage Policy (Claude Code only)

Applies only when the agent working in this repository is Claude (Claude Code). Not applicable to Codex, Antigravity, or OpenCode agents.

The rules below are defaults, not a lookup table. Deviate when the task calls for it and state why in one line. Exceptions requiring explicit user permission: **Fable outside design reviews** and **parallel subagents**.

## Whether to Delegate

The tier table chooses which model a subagent uses, not that work must leave the main session. When the main session already runs the right model, do judgment work directly.

Delegate only:
- an independent review (separate implementer and reviewer),
- a large implementation that would flood main context,
- reading-heavy investigations whose answer is a fact.

Keep analysis, owner decisions, and small/medium investigations in the main session so follow-ups come from direct reading. Saving main context justifies delegation only when the return value is a fact; heavy reading ending in a judgment stays in the main session (relying on auto-compaction).

## Fact vs Judgment & Evidence

- **Fact or judgment picks the tier**, not topic or tool: facts (where X is defined, callers of Y, citation checks) go to a cheap tier; conclusions (soundness, VERIFIED vs INFERRED, design recommendations) go to Opus.
- **Evidence:** every delegated finding returns `path:line` or a URL. Every negative result ("not found") names the exact search run so the main session can rerun it. The same evidence rule applies to the orchestrator's own claims: cite the summary section and raw records it points to, and name the search for any "not found".

## Model Tier Table

| Tier | Character | Use it for | Launch |
|---|---|---|---|
| Haiku | Cheapest, fastest; misses things more often | Reading-heavy fact-finding (callers, UHD value sites, log grep, `§N` / `v3/...` citation checks). Bulk mechanical edits settled by machine check (renames, fixtures, `mutations.json` updates followed by tests). | `general-purpose`, `model: haiku` (explicitly read-only for research) |
| Sonnet | Solid coding and reading at moderate cost | Implementation bounded by an accepted spec and its tests; reading external docs or UHD C++ source for factual questions. Kernel/Stream Contract interpretation stays with Opus; Opus/Neon review what Sonnet writes. | `sonnet-researcher` (research); `general-purpose`, `model: sonnet` (implementation) |
| Opus | Strongest judgment in normal use | Independent review, architecture critique, VERIFIED vs INFERRED calls, drafting/editing design docs, recommendations, adversarial critique. | `general-purpose`, `model: opus`, effort `max` (or `high` for sub-step/re-check reviews) |
| Fable | Different model family; most expensive | Step 0 design review ([workflow-ops.md](workflow-ops.md)). Otherwise only when explicitly requested by the user in that session as a second opinion on an Opus judgment. Never first pass, never mechanical work; report model and cost. | `model: fable` (verify ID first); if not mapped to `claude-fable-5-2`, run `claude -p --model claude-fable-5-2` with prompt on stdin |

Relative cost: Haiku << Sonnet < Opus < Fable. After a Claude Code or model release, verify alias resolution with a tiny subagent that reports its system-prompt model ID. Built-in `Explore` runs on the main session's model (Opus); use `general-purpose` with `model: haiku` for cheap searches. Custom agent definitions live in `~/.claude/agents/` (`sonnet-researcher`).

## Parallelism

Default to **one subagent at a time**. Launching multiple subagents in parallel requires the user's explicit permission first — ask before fanning out, every time.

Standing exceptions (no permission needed):
- the re-check reviewer running beside another subagent,
- one agent per approved parallel lane (implementer, reviewer, or design agent; see [workflow-ops.md](workflow-ops.md)).
