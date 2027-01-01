# #181: a receive Replay record behind one that never began (2027-01-01)

Found while designing #168. Below about 290 kS/s the Replay owner's sweep `w_r` is longer than the start lead, and the stream's line counted it only after a readout. Repair: the line's wait behind a cut is one Replay packet and the allowance in both Providers (RM-25). This replaces the decision of RX-2 (Neon B3), which looked at the readout only.

| From | Finding | Decision |
|---|---|---|
| Design and plan reviews of #168 (Fable, Astra, Neon) | the low-rate cases must not be skipped; cover a refusal by the device, a calculated origin, a low-rate run of the model; write the delay down | done: `rm_40_the_record_behind_one_that_never_began_is_whole` (85 cases, 18 records short before), the parity test at 98 kS/s, the model at 100 kS/s. MockRadio has no device that refuses a booked start, so that case is the UHD Module's |
| Astra, code review (PASS) | the change row promised an exact delay | accepted: the row states the bound |

Not run on hardware: `hw_8c_rx_replay_module` is to be run again on the first bench day.
