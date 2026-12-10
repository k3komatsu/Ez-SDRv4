# 2026-12-10: 8c-2a smoke — the native Replay layer on both X300s (no transmit)

Code `15171960` (main; the tests landed with 8c-2a in `0399eef7`). Conditions: [conditions.json](conditions.json). Rows (made by script from the logs): [results/smoke.jsonl](results/smoke.jsonl). Raw logs: [raw.txt](raw.txt).

| Board | Test | Result |
|---|---|---|
| #1 (before the board move) | `hw_8c_replay_open_info` | PASS: `ReplayInfo { mem_bytes: 1073741824, word_bytes: 8, ports: 2 }` |
| #1 | `hw_8c_replay_info_matches_the_vocabulary` | PASS |
| #1 | `hw_8c_replay_open_stop` | PASS (the idle ports stayed silent after the open's STOP) |
| #1 | `hw_8c_replay_connect` | PASS (each port reaches its slot's radio) |
| #1 | `hw_8c_replay_free` | PASS (no native handle left after the device's drop; the block opens again) |
| #2 (after the move, UBX in slot A) | `hw_8c_replay_open_info` | PASS: the same 1 GiB, 8-byte words, 2 ports |
| #2 | `hw_8c_replay_connect` | PASS |

The Replay block of both devices matches the Vocabulary's plan (1 GiB, 8-byte words, 2 ports). Board move at about 12:45 (UBX-160 v2 from #1 slot B to #2 slot A), checked with `uhd_usrp_probe` (`probe-after-move.txt` in the raw archive).
