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

/* A port's role (`kinds` of `build`). */
#define EZSDR_REPLAY_ROLE_UNUSED 0
#define EZSDR_REPLAY_ROLE_TX 1
#define EZSDR_REPLAY_ROLE_RX 2

typedef struct ezsdr_replay ezsdr_replay;

typedef struct ezsdr_replay_report {
    int32_t event;
    size_t port;
    int32_t has_time;
    int64_t full_secs;
    double frac_secs;
} ezsdr_replay_report;

/* One `recv`'s raw metadata; `error` is UHD's `rx_metadata_t::error_code`. */
typedef struct ezsdr_replay_packet {
    int32_t error;
    int32_t out_of_sequence;
    size_t samples;
    int32_t has_time;
    int32_t eob;
    int64_t full_secs;
    double frac_secs;
} ezsdr_replay_packet;

/* `open` takes the graph and the block and STOPs every port and every radio's receive ports, wiring nothing. A non-null `*out` with a non-zero code is a handle that exists with what the setup made so far: the caller frees it (`free`, which releases the pieces in reverse order of making) or, when the device is lost, keeps it. */
int ezsdr_replay_open(const char* args, ezsdr_replay** out, char* err, size_t errlen);
int ezsdr_replay_info(ezsdr_replay* h, uint64_t* mem_bytes, uint32_t* word_bytes, size_t* ports, char* err, size_t errlen);
/* Wires port `p` < `n` for role `kinds[p]` (EZSDR_REPLAY_ROLE_*) of the radio `0/Radio#<slots[p]>` (a transmit port to its port 0, a receive port from its port `frontends[p]`), commits once and reads back. Once per handle. */
int ezsdr_replay_build(ezsdr_replay* h, const int32_t* kinds, const size_t* slots, const size_t* frontends, size_t n, uint32_t* rx_packet, size_t* rx_recv_max, char* err, size_t errlen);
/* An untimed STOP of the radio of receive port `port`, or with `all` of every receive port of every radio. */
int ezsdr_replay_rx_stop(ezsdr_replay* h, size_t port, int32_t all, char* err, size_t errlen);
/* A timed NUM_SAMPS_AND_DONE to the radio of receive port `port`; 0 samples or more than 48 bits of them are refused (43). */
int ezsdr_replay_rx_start(ezsdr_replay* h, size_t port, uint64_t radio_samples, int64_t full_secs, double frac_secs, char* err, size_t errlen);
/* One packet of receive port `port`'s readout into `iq` (`cap` samples, at least the streamer's largest packet, else 43). Calls for different ports may run at once, and beside every other function but `build` and `free`. */
int ezsdr_replay_recv(ezsdr_replay* h, size_t port, int16_t* iq, size_t cap, double timeout, ezsdr_replay_packet* out, char* err, size_t errlen);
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
/* The record side's error codes (`rx_metadata_t::error_code`), up to `cap`, without waiting. */
int ezsdr_replay_record_poll(ezsdr_replay* h, int32_t* out, size_t cap, size_t* n, char* err, size_t errlen);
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
/* With a null `h`: the release lines of the substitutes freed since the last such call. */
int ezsdr_replay_selftest_log(ezsdr_replay* h, char* out, size_t outlen);
int ezsdr_replay_selftest_blocked(ezsdr_replay* h, int32_t* n);
int ezsdr_replay_selftest_stats(int64_t* calls, int64_t* live, int64_t* frees);

#ifdef __cplusplus
}
#endif

#endif
