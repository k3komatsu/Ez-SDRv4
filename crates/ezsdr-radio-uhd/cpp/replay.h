/* UR-3b: the native layer of the Replay block. Declarations only; `src/uhd.rs` re-declares each by hand and `rp2_u05` compares the two texts, so one
 * declaration stays on one line, in the form `int name(type name, ...);`. Every function answers a UHD error code (0: success) and, for a non-zero
 * code, a NUL-terminated text in `err` (cut to `errlen`, never longer); none throws, and none calls back into Rust. */
#ifndef EZSDR_REPLAY_H
#define EZSDR_REPLAY_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* The only code that is not UHD's: `play` found the command FIFO full (UHD's `op_failed` carrying its full-queue text; any other `op_failed` is error 47). */
#define EZSDR_REPLAY_QUEUE_FULL 1000

typedef struct ezsdr_replay ezsdr_replay;

typedef struct ezsdr_replay_report {
    int32_t event;
    size_t port;
    int32_t has_time;
    int64_t full_secs;
    double frac_secs;
} ezsdr_replay_report;

/* A non-null `*out` with a non-zero code is a handle that exists with what the setup made so far: the caller frees it (`free`, which releases the pieces in reverse order of making) or, when the device is lost, keeps it. */
int ezsdr_replay_open(const char* args, ezsdr_replay** out, char* err, size_t errlen);
int ezsdr_replay_info(ezsdr_replay* h, uint64_t* mem_bytes, uint32_t* word_bytes, size_t* ports, char* err, size_t errlen);
/* Port `port` to the radio of board `slot` (`0/Radio#<slot>`, its port 0), through whatever blocks lie between. */
int ezsdr_replay_connect(ezsdr_replay* h, size_t port, size_t slot, char* err, size_t errlen);
/* The graph's active connections as text, one `<src block>:<port> -> <dst block>:<port>` line each, cut to `outlen`. */
int ezsdr_replay_routes(ezsdr_replay* h, char* out, size_t outlen, char* err, size_t errlen);
int ezsdr_replay_record(ezsdr_replay* h, size_t port, uint64_t offset, uint64_t bytes, char* err, size_t errlen);
/* `timeout` (seconds) is the whole call's deadline; `*sent` is how many samples went when it ran out (zero is an error, UHD's `op_timeout`). */
int ezsdr_replay_send(ezsdr_replay* h, size_t port, const int16_t* iq, size_t samples, double timeout, size_t* sent, char* err, size_t errlen);
int ezsdr_replay_fullness(ezsdr_replay* h, size_t port, uint64_t* bytes, char* err, size_t errlen);
int ezsdr_replay_restart(ezsdr_replay* h, size_t port, char* err, size_t errlen);
int ezsdr_replay_play(ezsdr_replay* h, size_t port, uint64_t offset, uint64_t buffer_bytes, uint64_t num_samps, int32_t has_time, int64_t full_secs, double frac_secs, int32_t eob, char* err, size_t errlen);
int ezsdr_replay_stop(ezsdr_replay* h, size_t port, char* err, size_t errlen);
int ezsdr_replay_poll(ezsdr_replay* h, ezsdr_replay_report* out, size_t cap, size_t* n, char* err, size_t errlen);
/* Frees the handle and zeroes `*h`; a null or an already zeroed `*h` is a no-op. */
int ezsdr_replay_free(ezsdr_replay** h, char* err, size_t errlen);

/* Test support (a recording substitute for UHD; see `replay.cpp`). Compiled into the production object on purpose: it is what makes call order,
 * arguments, locks and open failures testable without a device. Production code calls only `stats` (the live-handle count, the witness of `hw_8c_replay_free`). */
int ezsdr_replay_selftest_handle(ezsdr_replay** out, char* err, size_t errlen);
int ezsdr_replay_selftest_open(const char* script, ezsdr_replay** out, char* err, size_t errlen);
int ezsdr_replay_selftest_streams(ezsdr_replay* h, int64_t* held);
int ezsdr_replay_selftest_empty(ezsdr_replay** out, char* err, size_t errlen);
int ezsdr_replay_selftest_throw(int32_t kind, char* err, size_t errlen);
int ezsdr_replay_selftest_ctl(ezsdr_replay* h, const char* command, char* err, size_t errlen);
int ezsdr_replay_selftest_log(ezsdr_replay* h, char* out, size_t outlen);
int ezsdr_replay_selftest_blocked(ezsdr_replay* h, int32_t* n);
int ezsdr_replay_selftest_stats(int64_t* calls, int64_t* live, int64_t* frees);

#ifdef __cplusplus
}
#endif

#endif
