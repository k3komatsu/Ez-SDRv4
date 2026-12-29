//! `UhdDevice`: [`Device`] on UHD's own C API (UR-3), the crate's only `unsafe` code
//! (GZ-3). Every C entry point is `UHD_SAFE_C`-wrapped by UHD, so a C++ exception
//! arrives here as a `uhd_error` and its text from `uhd_get_last_error`.
//!
//! Threads: every control call is made under one mutex (the command-time bracket is
//! per-motherboard state), and each streamer has one owning thread at a time, which
//! holds it through an `Arc` so that `close_streams` frees only one nobody holds.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ezsdr_kernel::module_api::{CoercionFidelity, EnvelopeFidelity, Fidelity, RfFidelity, TransportFidelity};

use crate::device::{Applied, Device, DeviceError, Dir, HOST_CPU_FORMAT, Iq, OTW_FORMAT, RxRecv, Settings, TxCode, TxReport, from_time_spec, to_time_spec};
use crate::replay::{
    PlayOutcome, REPLAY_QUEUE, ReplayInfo, ReplayPlay, ReplayPoll, ReplayRecv, ReplayRole, check_connected, check_host_channels, check_play, check_port, check_record, check_recv_buffer, check_roles,
    check_rx_count, check_same_roles, check_send_role, check_spec_free, check_streamer_channels, role, spec_places,
};

#[allow(non_camel_case_types, dead_code)]
mod ffi {
    use std::ffi::{c_char, c_int, c_void};

    pub type uhd_error = c_int;
    pub const UHD_ERROR_NONE: uhd_error = 0;
    pub const UHD_ERROR_USB: uhd_error = 21;
    pub const UHD_ERROR_IO: uhd_error = 30;
    pub const UHD_ERROR_OS: uhd_error = 31;
    pub const UHD_ERROR_RUNTIME: uhd_error = 44;
    pub const UHD_ERROR_EXCEPT: uhd_error = 47;

    pub type uhd_usrp_handle = *mut c_void;
    pub type uhd_rx_streamer_handle = *mut c_void;
    pub type uhd_tx_streamer_handle = *mut c_void;
    pub type uhd_rx_metadata_handle = *mut c_void;
    pub type uhd_tx_metadata_handle = *mut c_void;
    pub type uhd_async_metadata_handle = *mut c_void;
    pub type uhd_string_vector_handle = *mut c_void;
    pub type uhd_sensor_value_handle = *mut c_void;
    pub type uhd_subdev_spec_handle = *mut c_void;
    pub type uhd_meta_range_handle = *mut c_void;

    /// `uhd/usrp/usrp.h`: 40 bytes on LP64.
    #[repr(C)]
    pub struct uhd_stream_args_t {
        pub cpu_format: *mut c_char,
        pub otw_format: *mut c_char,
        pub args: *mut c_char,
        pub channel_list: *mut usize,
        pub n_channels: c_int,
    }

    /// `uhd/types/ranges.h`: 24 bytes.
    #[repr(C)]
    #[derive(Default)]
    pub struct uhd_range_t {
        pub start: f64,
        pub stop: f64,
        pub step: f64,
    }

    /// `uhd/types/usrp_info.h`: 64 bytes on LP64.
    #[repr(C)]
    pub struct uhd_usrp_rx_info_t {
        pub mboard_id: *mut c_char,
        pub mboard_name: *mut c_char,
        pub mboard_serial: *mut c_char,
        pub rx_id: *mut c_char,
        pub rx_subdev_name: *mut c_char,
        pub rx_subdev_spec: *mut c_char,
        pub rx_serial: *mut c_char,
        pub rx_antenna: *mut c_char,
    }

    pub const UHD_STREAM_MODE_START_CONTINUOUS: c_int = 97;
    pub const UHD_STREAM_MODE_STOP_CONTINUOUS: c_int = 111;

    /// `uhd/usrp/usrp.h`: 40 bytes on LP64.
    #[repr(C)]
    pub struct uhd_stream_cmd_t {
        pub stream_mode: c_int,
        pub num_samps: usize,
        pub stream_now: bool,
        pub time_spec_full_secs: i64,
        pub time_spec_frac_secs: f64,
    }

    pub const UHD_TUNE_REQUEST_POLICY_NONE: c_int = 78;
    pub const UHD_TUNE_REQUEST_POLICY_AUTO: c_int = 65;
    pub const UHD_TUNE_REQUEST_POLICY_MANUAL: c_int = 77;

    /// `uhd/types/tune_request.h`: 48 bytes on LP64.
    #[repr(C)]
    pub struct uhd_tune_request_t {
        pub target_freq: f64,
        pub rf_freq_policy: c_int,
        pub rf_freq: f64,
        pub dsp_freq_policy: c_int,
        pub dsp_freq: f64,
        pub args: *mut c_char,
    }

    /// `uhd/types/tune_result.h`: 40 bytes.
    #[repr(C)]
    #[derive(Default)]
    pub struct uhd_tune_result_t {
        pub clipped_rf_freq: f64,
        pub target_rf_freq: f64,
        pub actual_rf_freq: f64,
        pub target_dsp_freq: f64,
        pub actual_dsp_freq: f64,
    }

    // `uhd/types/metadata.h:80-92`.
    pub const UHD_RX_METADATA_ERROR_CODE_NONE: c_int = 0x0;
    pub const UHD_RX_METADATA_ERROR_CODE_TIMEOUT: c_int = 0x1;
    pub const UHD_RX_METADATA_ERROR_CODE_LATE_COMMAND: c_int = 0x2;
    pub const UHD_RX_METADATA_ERROR_CODE_BROKEN_CHAIN: c_int = 0x4;
    pub const UHD_RX_METADATA_ERROR_CODE_OVERFLOW: c_int = 0x8;
    pub const UHD_RX_METADATA_ERROR_CODE_ALIGNMENT: c_int = 0xC;
    pub const UHD_RX_METADATA_ERROR_CODE_BAD_PACKET: c_int = 0xF;
    // `uhd/types/metadata.h:232-244`.
    pub const UHD_ASYNC_METADATA_EVENT_CODE_BURST_ACK: c_int = 0x1;
    pub const UHD_ASYNC_METADATA_EVENT_CODE_UNDERFLOW: c_int = 0x2;
    pub const UHD_ASYNC_METADATA_EVENT_CODE_SEQ_ERROR: c_int = 0x4;
    pub const UHD_ASYNC_METADATA_EVENT_CODE_TIME_ERROR: c_int = 0x8;
    pub const UHD_ASYNC_METADATA_EVENT_CODE_UNDERFLOW_IN_PACKET: c_int = 0x10;
    pub const UHD_ASYNC_METADATA_EVENT_CODE_SEQ_ERROR_IN_BURST: c_int = 0x20;

    /// `cpp/replay.h` (UR-3b): the native Replay layer's handle, report and functions. `rp2_u05` compares these declarations with the header's text.
    pub const EZSDR_REPLAY_QUEUE_FULL: c_int = 1000;

    #[repr(C)]
    pub struct ezsdr_replay {
        _private: [u8; 0],
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct ezsdr_replay_report {
        pub event: i32,
        pub port: usize,
        pub has_time: i32,
        pub full_secs: i64,
        pub frac_secs: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct ezsdr_replay_packet {
        pub error: i32,
        pub out_of_sequence: i32,
        pub samples: usize,
        pub has_time: i32,
        pub eob: i32,
        pub full_secs: i64,
        pub frac_secs: f64,
    }

    unsafe extern "C" {
        pub fn ezsdr_replay_open(args: *const c_char, out: *mut *mut ezsdr_replay, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_info(h: *mut ezsdr_replay, mem_bytes: *mut u64, word_bytes: *mut u32, ports: *mut usize, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_build(
            h: *mut ezsdr_replay,
            kinds: *const i32,
            slots: *const usize,
            frontends: *const usize,
            n: usize,
            rx_packet: *mut u32,
            rx_recv_max: *mut usize,
            err: *mut c_char,
            errlen: usize,
        ) -> c_int;
        pub fn ezsdr_replay_rx_stop(h: *mut ezsdr_replay, port: usize, all: i32, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_rx_start(h: *mut ezsdr_replay, port: usize, radio_samples: u64, full_secs: i64, frac_secs: f64, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_recv(h: *mut ezsdr_replay, port: usize, iq: *mut i16, cap: usize, timeout: f64, out: *mut ezsdr_replay_packet, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_routes(h: *mut ezsdr_replay, out: *mut c_char, outlen: usize, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_record(h: *mut ezsdr_replay, port: usize, offset: u64, bytes: u64, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_send(h: *mut ezsdr_replay, port: usize, iq: *const i16, samples: usize, timeout: f64, sent: *mut usize, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_fullness(h: *mut ezsdr_replay, port: usize, bytes: *mut u64, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_restart(h: *mut ezsdr_replay, port: usize, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_play(
            h: *mut ezsdr_replay,
            port: usize,
            offset: u64,
            buffer_bytes: u64,
            num_samps: u64,
            has_time: i32,
            full_secs: i64,
            frac_secs: f64,
            eob: i32,
            err: *mut c_char,
            errlen: usize,
        ) -> c_int;
        pub fn ezsdr_replay_stop(h: *mut ezsdr_replay, port: usize, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_poll(h: *mut ezsdr_replay, out: *mut ezsdr_replay_report, cap: usize, n: *mut usize, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_record_poll(h: *mut ezsdr_replay, out: *mut i32, cap: usize, n: *mut usize, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_free(h: *mut *mut ezsdr_replay, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_selftest_handle(out: *mut *mut ezsdr_replay, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_selftest_open(script: *const c_char, out: *mut *mut ezsdr_replay, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_selftest_streams(h: *mut ezsdr_replay, held: *mut i64) -> c_int;
        pub fn ezsdr_replay_selftest_empty(out: *mut *mut ezsdr_replay, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_selftest_throw(kind: i32, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_selftest_ctl(h: *mut ezsdr_replay, command: *const c_char, err: *mut c_char, errlen: usize) -> c_int;
        pub fn ezsdr_replay_selftest_log(h: *mut ezsdr_replay, out: *mut c_char, outlen: usize) -> c_int;
        pub fn ezsdr_replay_selftest_blocked(h: *mut ezsdr_replay, n: *mut i32) -> c_int;
        pub fn ezsdr_replay_selftest_stats(calls: *mut i64, live: *mut i64, frees: *mut i64) -> c_int;
    }

    unsafe extern "C" {
        pub fn uhd_get_last_error(error_out: *mut c_char, strbuffer_len: usize) -> uhd_error;
        pub fn uhd_get_version_string(version_out: *mut c_char, buffer_len: usize) -> uhd_error;
        pub fn uhd_set_thread_priority(priority: f32, realtime: bool) -> uhd_error;

        pub fn uhd_string_vector_make(h: *mut uhd_string_vector_handle) -> uhd_error;
        pub fn uhd_string_vector_free(h: *mut uhd_string_vector_handle) -> uhd_error;
        pub fn uhd_string_vector_size(h: uhd_string_vector_handle, size_out: *mut usize) -> uhd_error;
        pub fn uhd_string_vector_at(h: uhd_string_vector_handle, index: usize, value_out: *mut c_char, strbuffer_len: usize) -> uhd_error;

        pub fn uhd_usrp_find(args: *const c_char, strings_out: *mut uhd_string_vector_handle) -> uhd_error;
        pub fn uhd_usrp_make(h: *mut uhd_usrp_handle, args: *const c_char) -> uhd_error;
        pub fn uhd_usrp_free(h: *mut uhd_usrp_handle) -> uhd_error;
        pub fn uhd_usrp_last_error(h: uhd_usrp_handle, error_out: *mut c_char, strbuffer_len: usize) -> uhd_error;
        pub fn uhd_usrp_get_pp_string(h: uhd_usrp_handle, pp_string_out: *mut c_char, strbuffer_len: usize) -> uhd_error;
        pub fn uhd_usrp_get_master_clock_rate(h: uhd_usrp_handle, mboard: usize, clock_rate_out: *mut f64) -> uhd_error;
        pub fn uhd_usrp_get_time_now(h: uhd_usrp_handle, mboard: usize, full_secs_out: *mut i64, frac_secs_out: *mut f64) -> uhd_error;
        pub fn uhd_usrp_set_time_now(h: uhd_usrp_handle, full_secs: i64, frac_secs: f64, mboard: usize) -> uhd_error;
        // `uhd/usrp/usrp.h:357-358`, `:371-372` (UHD 4.10): `mboard` is second in the getter and last in the setter.
        pub fn uhd_usrp_get_time_last_pps(h: uhd_usrp_handle, mboard: usize, full_secs_out: *mut i64, frac_secs_out: *mut f64) -> uhd_error;
        pub fn uhd_usrp_set_time_next_pps(h: uhd_usrp_handle, full_secs: i64, frac_secs: f64, mboard: usize) -> uhd_error;
        pub fn uhd_usrp_set_command_time(h: uhd_usrp_handle, full_secs: i64, frac_secs: f64, mboard: usize) -> uhd_error;
        pub fn uhd_usrp_clear_command_time(h: uhd_usrp_handle, mboard: usize) -> uhd_error;
        pub fn uhd_usrp_set_clock_source(h: uhd_usrp_handle, clock_source: *const c_char, mboard: usize) -> uhd_error;
        pub fn uhd_usrp_set_time_source(h: uhd_usrp_handle, time_source: *const c_char, mboard: usize) -> uhd_error;
        pub fn uhd_usrp_get_mboard_sensor(h: uhd_usrp_handle, name: *const c_char, mboard: usize, sensor_value_out: *mut uhd_sensor_value_handle) -> uhd_error;
        pub fn uhd_usrp_get_mboard_sensor_names(h: uhd_usrp_handle, mboard: usize, mboard_sensor_names_out: *mut uhd_string_vector_handle) -> uhd_error;

        pub fn uhd_sensor_value_make(h: *mut uhd_sensor_value_handle) -> uhd_error;
        pub fn uhd_sensor_value_free(h: *mut uhd_sensor_value_handle) -> uhd_error;
        pub fn uhd_sensor_value_to_bool(h: uhd_sensor_value_handle, value_out: *mut bool) -> uhd_error;

        pub fn uhd_subdev_spec_make(h: *mut uhd_subdev_spec_handle, markup: *const c_char) -> uhd_error;
        pub fn uhd_subdev_spec_free(h: *mut uhd_subdev_spec_handle) -> uhd_error;

        pub fn uhd_meta_range_make(h: *mut uhd_meta_range_handle) -> uhd_error;
        pub fn uhd_meta_range_free(h: *mut uhd_meta_range_handle) -> uhd_error;
        pub fn uhd_meta_range_size(h: uhd_meta_range_handle, size_out: *mut usize) -> uhd_error;
        pub fn uhd_meta_range_at(h: uhd_meta_range_handle, num: usize, range_out: *mut uhd_range_t) -> uhd_error;

        pub fn uhd_usrp_get_rx_info(h: uhd_usrp_handle, chan: usize, info_out: *mut uhd_usrp_rx_info_t) -> uhd_error;
        pub fn uhd_usrp_rx_info_free(info: *mut uhd_usrp_rx_info_t) -> uhd_error;
        pub fn uhd_usrp_set_rx_subdev_spec(h: uhd_usrp_handle, subdev_spec: uhd_subdev_spec_handle, mboard: usize) -> uhd_error;
        pub fn uhd_usrp_set_tx_subdev_spec(h: uhd_usrp_handle, subdev_spec: uhd_subdev_spec_handle, mboard: usize) -> uhd_error;
        pub fn uhd_usrp_get_tx_subdev_spec(h: uhd_usrp_handle, mboard: usize, subdev_spec_out: uhd_subdev_spec_handle) -> uhd_error;
        pub fn uhd_usrp_get_rx_subdev_spec(h: uhd_usrp_handle, mboard: usize, subdev_spec_out: uhd_subdev_spec_handle) -> uhd_error;
        pub fn uhd_subdev_spec_to_string(h: uhd_subdev_spec_handle, string_out: *mut c_char, strbuffer_len: usize) -> uhd_error;

        pub fn uhd_usrp_get_rx_num_channels(h: uhd_usrp_handle, num_channels_out: *mut usize) -> uhd_error;
        pub fn uhd_usrp_get_rx_subdev_name(h: uhd_usrp_handle, chan: usize, rx_subdev_name_out: *mut c_char, strbuffer_len: usize) -> uhd_error;
        pub fn uhd_usrp_get_rx_rates(h: uhd_usrp_handle, chan: usize, rates_out: uhd_meta_range_handle) -> uhd_error;
        pub fn uhd_usrp_set_rx_rate(h: uhd_usrp_handle, rate: f64, chan: usize) -> uhd_error;
        pub fn uhd_usrp_get_rx_rate(h: uhd_usrp_handle, chan: usize, rate_out: *mut f64) -> uhd_error;
        pub fn uhd_usrp_set_rx_freq(h: uhd_usrp_handle, tune_request: *mut uhd_tune_request_t, chan: usize, tune_result: *mut uhd_tune_result_t) -> uhd_error;
        pub fn uhd_usrp_get_rx_freq(h: uhd_usrp_handle, chan: usize, freq_out: *mut f64) -> uhd_error;
        pub fn uhd_usrp_set_rx_gain(h: uhd_usrp_handle, gain: f64, chan: usize, gain_name: *const c_char) -> uhd_error;
        pub fn uhd_usrp_get_rx_gain(h: uhd_usrp_handle, chan: usize, gain_name: *const c_char, gain_out: *mut f64) -> uhd_error;
        pub fn uhd_usrp_set_rx_antenna(h: uhd_usrp_handle, ant: *const c_char, chan: usize) -> uhd_error;
        pub fn uhd_usrp_get_rx_sensor(h: uhd_usrp_handle, name: *const c_char, chan: usize, sensor_value_out: *mut uhd_sensor_value_handle) -> uhd_error;
        pub fn uhd_usrp_get_rx_sensor_names(h: uhd_usrp_handle, chan: usize, sensor_names_out: *mut uhd_string_vector_handle) -> uhd_error;
        pub fn uhd_usrp_get_tx_sensor(h: uhd_usrp_handle, name: *const c_char, chan: usize, sensor_value_out: *mut uhd_sensor_value_handle) -> uhd_error;
        pub fn uhd_usrp_get_tx_sensor_names(h: uhd_usrp_handle, chan: usize, sensor_names_out: *mut uhd_string_vector_handle) -> uhd_error;
        pub fn uhd_usrp_get_rx_antenna(h: uhd_usrp_handle, chan: usize, ant_out: *mut c_char, strbuffer_len: usize) -> uhd_error;

        pub fn uhd_usrp_get_tx_num_channels(h: uhd_usrp_handle, num_channels_out: *mut usize) -> uhd_error;
        pub fn uhd_usrp_get_tx_subdev_name(h: uhd_usrp_handle, chan: usize, tx_subdev_name_out: *mut c_char, strbuffer_len: usize) -> uhd_error;
        pub fn uhd_usrp_get_tx_rates(h: uhd_usrp_handle, chan: usize, rates_out: uhd_meta_range_handle) -> uhd_error;
        pub fn uhd_usrp_set_tx_rate(h: uhd_usrp_handle, rate: f64, chan: usize) -> uhd_error;
        pub fn uhd_usrp_get_tx_rate(h: uhd_usrp_handle, chan: usize, rate_out: *mut f64) -> uhd_error;
        pub fn uhd_usrp_set_tx_freq(h: uhd_usrp_handle, tune_request: *mut uhd_tune_request_t, chan: usize, tune_result: *mut uhd_tune_result_t) -> uhd_error;
        pub fn uhd_usrp_get_tx_freq(h: uhd_usrp_handle, chan: usize, freq_out: *mut f64) -> uhd_error;
        pub fn uhd_usrp_set_tx_gain(h: uhd_usrp_handle, gain: f64, chan: usize, gain_name: *const c_char) -> uhd_error;
        pub fn uhd_usrp_get_tx_gain(h: uhd_usrp_handle, chan: usize, gain_name: *const c_char, gain_out: *mut f64) -> uhd_error;
        pub fn uhd_usrp_set_tx_antenna(h: uhd_usrp_handle, ant: *const c_char, chan: usize) -> uhd_error;
        pub fn uhd_usrp_get_tx_antenna(h: uhd_usrp_handle, chan: usize, ant_out: *mut c_char, strbuffer_len: usize) -> uhd_error;

        pub fn uhd_rx_streamer_make(h: *mut uhd_rx_streamer_handle) -> uhd_error;
        pub fn uhd_rx_streamer_free(h: *mut uhd_rx_streamer_handle) -> uhd_error;
        pub fn uhd_usrp_get_rx_stream(h: uhd_usrp_handle, stream_args: *mut uhd_stream_args_t, h_out: uhd_rx_streamer_handle) -> uhd_error;
        pub fn uhd_rx_streamer_max_num_samps(h: uhd_rx_streamer_handle, max_num_samps_out: *mut usize) -> uhd_error;
        pub fn uhd_rx_streamer_recv(
            h: uhd_rx_streamer_handle,
            buffs: *mut *mut c_void,
            samps_per_buff: usize,
            md: *mut uhd_rx_metadata_handle,
            timeout: f64,
            one_packet: bool,
            items_recvd: *mut usize,
        ) -> uhd_error;
        pub fn uhd_rx_streamer_issue_stream_cmd(h: uhd_rx_streamer_handle, stream_cmd: *const uhd_stream_cmd_t) -> uhd_error;
        pub fn uhd_rx_streamer_last_error(h: uhd_rx_streamer_handle, error_out: *mut c_char, strbuffer_len: usize) -> uhd_error;

        pub fn uhd_rx_metadata_make(handle: *mut uhd_rx_metadata_handle) -> uhd_error;
        pub fn uhd_rx_metadata_free(handle: *mut uhd_rx_metadata_handle) -> uhd_error;
        pub fn uhd_rx_metadata_has_time_spec(h: uhd_rx_metadata_handle, result_out: *mut bool) -> uhd_error;
        pub fn uhd_rx_metadata_time_spec(h: uhd_rx_metadata_handle, full_secs_out: *mut i64, frac_secs_out: *mut f64) -> uhd_error;
        pub fn uhd_rx_metadata_error_code(h: uhd_rx_metadata_handle, error_code_out: *mut c_int) -> uhd_error;
        pub fn uhd_rx_metadata_out_of_sequence(h: uhd_rx_metadata_handle, result_out: *mut bool) -> uhd_error;
        pub fn uhd_rx_metadata_strerror(h: uhd_rx_metadata_handle, strerror_out: *mut c_char, strbuffer_len: usize) -> uhd_error;

        pub fn uhd_tx_streamer_make(h: *mut uhd_tx_streamer_handle) -> uhd_error;
        pub fn uhd_tx_streamer_free(h: *mut uhd_tx_streamer_handle) -> uhd_error;
        pub fn uhd_usrp_get_tx_stream(h: uhd_usrp_handle, stream_args: *mut uhd_stream_args_t, h_out: uhd_tx_streamer_handle) -> uhd_error;
        pub fn uhd_tx_streamer_max_num_samps(h: uhd_tx_streamer_handle, max_num_samps_out: *mut usize) -> uhd_error;
        pub fn uhd_tx_streamer_send(h: uhd_tx_streamer_handle, buffs: *mut *const c_void, samps_per_buff: usize, md: *mut uhd_tx_metadata_handle, timeout: f64, items_sent: *mut usize) -> uhd_error;
        pub fn uhd_tx_streamer_recv_async_msg(h: uhd_tx_streamer_handle, md: *mut uhd_async_metadata_handle, timeout: f64, valid: *mut bool) -> uhd_error;
        pub fn uhd_tx_streamer_last_error(h: uhd_tx_streamer_handle, error_out: *mut c_char, strbuffer_len: usize) -> uhd_error;

        pub fn uhd_tx_metadata_make(handle: *mut uhd_tx_metadata_handle, has_time_spec: bool, full_secs: i64, frac_secs: f64, start_of_burst: bool, end_of_burst: bool) -> uhd_error;
        pub fn uhd_tx_metadata_free(handle: *mut uhd_tx_metadata_handle) -> uhd_error;

        pub fn uhd_async_metadata_make(handle: *mut uhd_async_metadata_handle) -> uhd_error;
        pub fn uhd_async_metadata_free(handle: *mut uhd_async_metadata_handle) -> uhd_error;
        pub fn uhd_async_metadata_channel(h: uhd_async_metadata_handle, channel_out: *mut usize) -> uhd_error;
        pub fn uhd_async_metadata_has_time_spec(h: uhd_async_metadata_handle, result_out: *mut bool) -> uhd_error;
        pub fn uhd_async_metadata_time_spec(h: uhd_async_metadata_handle, full_secs_out: *mut i64, frac_secs_out: *mut f64) -> uhd_error;
        pub fn uhd_async_metadata_event_code(h: uhd_async_metadata_handle, event_code_out: *mut c_int) -> uhd_error;
    }
}

use ffi::*;

/// The structs' sizes as this build lays them out (UR-3's `size_of` check).
pub fn struct_sizes() -> [(&'static str, usize); 6] {
    [
        ("uhd_stream_args_t", std::mem::size_of::<uhd_stream_args_t>()),
        ("uhd_stream_cmd_t", std::mem::size_of::<uhd_stream_cmd_t>()),
        ("uhd_tune_request_t", std::mem::size_of::<uhd_tune_request_t>()),
        ("uhd_tune_result_t", std::mem::size_of::<uhd_tune_result_t>()),
        ("uhd_range_t", std::mem::size_of::<uhd_range_t>()),
        ("uhd_usrp_rx_info_t", std::mem::size_of::<uhd_usrp_rx_info_t>()),
    ]
}

/// An error text read into a buffer by one of UHD's `*_last_error` calls.
fn text(read: impl FnOnce(*mut c_char, usize) -> uhd_error) -> String {
    let mut buffer = [0 as c_char; 1024];
    read(buffer.as_mut_ptr(), buffer.len() - 1);
    // SAFETY: UHD's wrappers `strncpy` at most the length passed, one short of the
    // zeroed buffer, so its last byte stays a NUL (Review of 09f11b4, P2-4).
    unsafe { CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned() }
}

/// The one place a UHD return code is classified (UR-29): a `uhd_error` as a [`DeviceError`] whose text `message` reads; `streaming` says
/// whether a `RUNTIME` error counts as a lost device (INFERRED). An `EXCEPT` counts as one only at the two stream opens, where a dead
/// link's transport timeout surfaces as one (UHD 4.10 `error_c.cpp:20-35`; UR-29). A `lost` error sets the device's shared flag (`device`: the `UhdDevice`'s or its
/// streamers', one `Arc`) before it is returned, so whatever is dropped on the way out, a half-made streamer or the last `Arc` of one, is kept, not freed on a dead
/// device; `None` for the calls made before a `UhdDevice` exists or on no device's behalf. No other code in this file classifies a UHD error
/// (`uhd_every_uhd_return_code_is_classified_by_check_with` scans for it).
// shortcut: the two opens are named by their call text, so a renamed call literal silently loses the rule; `uhd_47_at_a_stream_open_is_a_lost_device` goes through the real opens.
fn check_with(device: Option<&AtomicBool>, call: &str, code: uhd_error, streaming: bool, message: impl FnOnce() -> String) -> Result<(), DeviceError> {
    if code == UHD_ERROR_NONE {
        return Ok(());
    }
    let stream_open = matches!(call, "uhd_usrp_get_rx_stream" | "uhd_usrp_get_tx_stream");
    let lost = matches!(code, UHD_ERROR_IO | UHD_ERROR_USB | UHD_ERROR_OS) || (streaming && code == UHD_ERROR_RUNTIME) || (stream_open && code == UHD_ERROR_EXCEPT);
    if lost {
        if let Some(device) = device {
            device.store(true, Ordering::Release);
        }
    }
    Err(DeviceError { lost, message: format!("{call}: UHD error {code}: {}", message()), device: None, reached: true })
}

/// A call with no handle of its own: UHD's process-global text, which another
/// thread's call may already have overwritten (Review L, P1-2), so only for calls
/// made before the Module's threads run or on objects no other thread touches.
fn check(device: Option<&AtomicBool>, call: &str, code: uhd_error, streaming: bool) -> Result<(), DeviceError> {
    // SAFETY: the buffer is writable for the length passed.
    check_with(device, call, code, streaming, || text(|b, n| unsafe { uhd_get_last_error(b, n) }))
}

/// A call on a receive streamer, with that streamer's own error text.
fn check_rx(device: &AtomicBool, h: uhd_rx_streamer_handle, call: &str, code: uhd_error) -> Result<(), DeviceError> {
    // SAFETY: `h` is a live streamer; the buffer is writable for the length passed.
    check_with(Some(device), call, code, true, || text(|b, n| unsafe { uhd_rx_streamer_last_error(h, b, n) }))
}

/// A call on a transmit streamer, with that streamer's own error text.
fn check_tx(device: &AtomicBool, h: uhd_tx_streamer_handle, call: &str, code: uhd_error) -> Result<(), DeviceError> {
    // SAFETY: as for `check_rx`.
    check_with(Some(device), call, code, true, || text(|b, n| unsafe { uhd_tx_streamer_last_error(h, b, n) }))
}

fn cstring(s: &str) -> Result<CString, DeviceError> {
    CString::new(s).map_err(|_| DeviceError::failed(format!("UR-3: {s:?} holds a NUL")))
}

fn strings(h: uhd_string_vector_handle) -> Vec<String> {
    let mut n = 0usize;
    let mut out = Vec::new();
    // SAFETY: `h` is a live string vector; each read writes into a sized buffer.
    unsafe {
        uhd_string_vector_size(h, &mut n);
        for i in 0..n {
            let mut buffer = [0 as c_char; 1024];
            uhd_string_vector_at(h, i, buffer.as_mut_ptr(), buffer.len() - 1);
            out.push(CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned());
        }
    }
    out
}

/// Lists the devices UHD finds for `args` (`uhd_usrp_find`).
pub fn find(args: &str) -> Result<Vec<String>, DeviceError> {
    let args = cstring(args)?;
    let mut vector: uhd_string_vector_handle = std::ptr::null_mut();
    // SAFETY: the vector is made, filled and freed here; `args` outlives the call.
    unsafe {
        check(None, "uhd_string_vector_make", uhd_string_vector_make(&mut vector), false)?;
        let found = check(None, "uhd_usrp_find", uhd_usrp_find(args.as_ptr(), &mut vector), false).map(|()| strings(vector));
        uhd_string_vector_free(&mut vector);
        found
    }
}

struct RxStream {
    h: uhd_rx_streamer_handle,
    call: Mutex<()>,
    md: uhd_rx_metadata_handle,
    /// The device's lost mark: a lost device's streamer is not freed (F4).
    lost: Arc<AtomicBool>,
    channels: usize,
    /// Samples per packet (`uhd_rx_streamer_max_num_samps`).
    spp: usize,
}

struct TxStream {
    h: uhd_tx_streamer_handle,
    call: Mutex<()>,
    md: uhd_async_metadata_handle,
    pointers: Mutex<Vec<*const c_void>>,
    /// As for `RxStream`.
    lost: Arc<AtomicBool>,
    channels: usize,
}

impl Drop for RxStream {
    fn drop(&mut self) {
        // A lost device's handles are leaked: UHD's teardown writes to the device and,
        // over a dead link, throws out of a destructor (design-notes §17, F4).
        if self.lost.load(Ordering::Acquire) {
            return;
        }
        // SAFETY: the last `Arc` holder frees the handles it made, once.
        unsafe {
            uhd_rx_metadata_free(&mut self.md);
            uhd_rx_streamer_free(&mut self.h);
        }
    }
}

impl Drop for TxStream {
    fn drop(&mut self) {
        if self.lost.load(Ordering::Acquire) {
            return;
        }
        // SAFETY: as for `RxStream`.
        unsafe {
            uhd_async_metadata_free(&mut self.md);
            uhd_tx_streamer_free(&mut self.h);
        }
    }
}

impl RxStream {
    /// Makes a receive streamer and its metadata, `attach` binding it to a device;
    /// the value owns both handles from the first, so an early return frees them
    /// once, and the caller moves it into its `Arc` (Review L, P0-1).
    fn make(channels: usize, lost: Arc<AtomicBool>, attach: impl FnOnce(uhd_rx_streamer_handle) -> Result<usize, DeviceError>) -> Result<RxStream, DeviceError> {
        let mut h: uhd_rx_streamer_handle = std::ptr::null_mut();
        // SAFETY: `h` is written by the call.
        unsafe { check(Some(&lost), "uhd_rx_streamer_make", uhd_rx_streamer_make(&mut h), true)? };
        let mut stream = RxStream { h, call: Mutex::new(()), md: std::ptr::null_mut(), lost, channels, spp: 0 };
        stream.spp = attach(stream.h)?;
        // SAFETY: the metadata handle is written into the value that frees it.
        unsafe { check(Some(&stream.lost), "uhd_rx_metadata_make", uhd_rx_metadata_make(&mut stream.md), true)? };
        Ok(stream)
    }
}

impl TxStream {
    /// As [`RxStream::make`], for transmit.
    fn make(channels: usize, lost: Arc<AtomicBool>, attach: impl FnOnce(uhd_tx_streamer_handle) -> Result<(), DeviceError>) -> Result<TxStream, DeviceError> {
        let mut h: uhd_tx_streamer_handle = std::ptr::null_mut();
        // SAFETY: `h` is written by the call.
        unsafe { check(Some(&lost), "uhd_tx_streamer_make", uhd_tx_streamer_make(&mut h), true)? };
        let mut stream = TxStream { h, call: Mutex::new(()), md: std::ptr::null_mut(), pointers: Mutex::new(vec![std::ptr::null(); channels]), lost, channels };
        attach(stream.h)?;
        // SAFETY: as above.
        unsafe { check(Some(&stream.lost), "uhd_async_metadata_make", uhd_async_metadata_make(&mut stream.md), true)? };
        Ok(stream)
    }
}

/// Makes and drops one unattached streamer per direction, through the same path as
/// `rx_open` and `tx_open`, so that each handle's make/free path runs: UHD's
/// `uhd_{rx,tx}_streamer_free` stores NULL in the slot it is given (`usrp_c.cpp:97-101`,
/// `:153-157`), while freeing a copy of a handle twice aborts (Review L, P0-1).
pub fn streamer_lifecycle() -> Result<(), DeviceError> {
    let lost = Arc::new(AtomicBool::new(false));
    let rx = Arc::new(RxStream::make(1, lost.clone(), |_| Ok(0))?);
    let tx = Arc::new(TxStream::make(1, lost, |_| Ok(()))?);
    drop((rx.clone(), tx.clone()));
    drop((rx, tx));
    Ok(())
}

/// The subdev spec `set_subdev_spec` sets, made from `markup` (UR-3). UHD 4.10's
/// `uhd_subdev_spec_make` allocates the handle before it parses the markup
/// (`subdev_spec_c.cpp:31-36`), so a refused markup leaves an allocated handle: that handle
/// is freed here and only the error is returned. The caller frees the handle on `Ok`.
fn made_subdev_spec(markup: &CStr) -> Result<uhd_subdev_spec_handle, DeviceError> {
    let mut spec: uhd_subdev_spec_handle = std::ptr::null_mut();
    // SAFETY: `spec` is written by the call, and a handle the failed make allocated is
    // freed once here.
    let made = unsafe { check(None, "uhd_subdev_spec_make", uhd_subdev_spec_make(&mut spec, markup.as_ptr()), false) };
    if made.is_err() && !spec.is_null() {
        // SAFETY: the handle is freed once, and the make's own error is the one returned.
        unsafe { uhd_subdev_spec_free(&mut spec) };
    }
    made.map(|()| spec)
}

/// The subdev spec's own lifetime, without a device: a refused markup returns UHD's error
/// with the handle it allocated before parsing already freed (`made_subdev_spec`), and an
/// accepted one is freed after it is made. UHD's `uhd_subdev_spec_free` stores NULL in the
/// handle's slot (`subdev_spec_c.cpp:41`), so a second free through that slot deletes
/// nothing; the count each path frees is pinned by the replaced calls in `ffi_tests`. Called
/// by `tests/uhd_api.rs` (feature `uhd`).
pub fn subdev_spec_lifecycle(markup: &str) -> Result<(), DeviceError> {
    let markup = cstring(markup)?;
    let mut spec = made_subdev_spec(&markup)?;
    // SAFETY: the handle `made_subdev_spec` handed over is freed exactly once.
    unsafe { check(None, "uhd_subdev_spec_free", uhd_subdev_spec_free(&mut spec), false) }
}

// SAFETY (UR-3): every published streamer's native calls, metadata and error-text
// access are serialized by its call mutex; the Arc keeps its handles alive.
// Private construction and final drop have exclusive access to those handles.
unsafe impl Send for RxStream {}
unsafe impl Sync for RxStream {}
unsafe impl Send for TxStream {}
unsafe impl Sync for TxStream {}

/// A USRP opened with `uhd_usrp_make` (UR-3, UR-4).
pub struct UhdDevice {
    usrp: uhd_usrp_handle,
    args: String,
    mcr: u64,
    control: Mutex<()>,
    /// The open receive and transmit streamers, by stream number (design 33 D5: several
    /// per direction).
    rx: Mutex<BTreeMap<usize, Arc<RxStream>>>,
    tx: Mutex<BTreeMap<usize, Arc<TxStream>>>,
    /// Each direction's channels some streamer was ever opened on (`Dir as usize`); only grows: a closed streamer is freed by the last call that holds it, so no Replay role takes its channel (UR-3b).
    hosted: Mutex<[BTreeSet<usize>; 2]>,
    /// Whether each direction's channel lists the sensor `lo_locked`, once read (UR-42); `set_subdev_spec` clears it.
    lo_sensor: Mutex<BTreeMap<(usize, usize), bool>>,
    /// Set by `mark_lost`: the device and its streamers are then never freed (F4).
    lost: Arc<AtomicBool>,
    /// The Replay block's native handle (UR-3b), once `replay_open` made it; freed before the device, never on a lost one.
    replay: Mutex<Option<Arc<ReplayHandle>>>,
    /// Set just before the native build of the Replay graph and cleared once the handle is published: what a failed build leaves on the shared graph cannot be built over (UR-3b).
    half_built: AtomicBool,
}

// SAFETY (UR-3, INFERRED from UHD's documented thread safety of multi_usrp control
// calls): every control call is made under `control`; streamer access is locked as above.
unsafe impl Send for UhdDevice {}
unsafe impl Sync for UhdDevice {}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl UhdDevice {
    /// A device with no streamer and no Replay handle (the one place the struct is written out).
    pub(crate) fn new(usrp: uhd_usrp_handle, args: &str, mcr: u64, lost: Arc<AtomicBool>) -> UhdDevice {
        UhdDevice {
            usrp,
            args: args.to_owned(),
            mcr,
            control: Mutex::new(()),
            rx: Mutex::new(BTreeMap::new()),
            tx: Mutex::new(BTreeMap::new()),
            hosted: Mutex::default(),
            lo_sensor: Mutex::default(),
            lost,
            replay: Mutex::new(None),
            half_built: AtomicBool::new(false),
        }
    }

    /// A call on the device handle, with the handle's own error text; made under the
    /// control mutex, so the text is this call's (Review L, P1-2).
    fn check_usrp(&self, call: &str, code: uhd_error, streaming: bool) -> Result<(), DeviceError> {
        let usrp = self.usrp;
        // SAFETY: the device handle lives as long as `self`; the buffer is writable.
        check_with(Some(&self.lost), call, code, streaming, || text(|b, n| unsafe { uhd_usrp_last_error(usrp, b, n) }))
    }

    /// A direction's subdev spec as UHD's markup (`A:0 B:0`), read from the device; the caller holds `control`.
    fn subdev_spec(&self, dir: Dir) -> Result<String, DeviceError> {
        let mut spec = made_subdev_spec(c"")?;
        // SAFETY: `spec` is a live handle made above and freed once below; the device handle lives as long as `self`.
        let read = unsafe {
            if dir == Dir::Rx {
                self.check_usrp("uhd_usrp_get_rx_subdev_spec", uhd_usrp_get_rx_subdev_spec(self.usrp, 0, spec), false)
            } else {
                self.check_usrp("uhd_usrp_get_tx_subdev_spec", uhd_usrp_get_tx_subdev_spec(self.usrp, 0, spec), false)
            }
        };
        // SAFETY: the same live handle and a writable buffer.
        let markup = text(|b, n| unsafe { uhd_subdev_spec_to_string(spec, b, n) });
        // SAFETY: freed once, here.
        unsafe { uhd_subdev_spec_free(&mut spec) };
        read.map(|()| markup)
    }

    /// The Replay handle, cloned out of its slot (no lock held after this).
    fn replay_slot(&self) -> Result<Arc<ReplayHandle>, DeviceError> {
        // A lost device answers lost before anything else, opened or not (UR-29: the Fake's order).
        if self.lost.load(Ordering::Acquire) {
            return Err(DeviceError::lost_before_call());
        }
        lock(&self.replay).clone().ok_or_else(|| DeviceError::failed("UR-2b: the Replay block is not open").unsent())
    }

    /// One call under the handle's control mutex, with the loss checked under it.
    fn replay_op<T>(&self, call: impl FnOnce(&ReplayHandle) -> Result<T, DeviceError>) -> Result<T, DeviceError> {
        let h = self.replay_slot()?;
        let _control = lock(&h.control);
        h.check_not_lost()?;
        call(&h)
    }

    /// The open sequence after the native handle exists: `acquire` makes it (the native open, or a substitute; it has STOPped every port and radio), then the registers are read, `roles` are checked,
    /// the graph is built in one commit and every port is STOPped again, in port order, before the handle is published (UR-2b). A second open on a live device takes the same roles: the radios and
    /// ports are STOPped again and the first answer is returned. A failure keeps no handle: freed, or kept in the slot when the answer was a loss, so that `Drop` keeps it and `reclaim` frees it.
    pub(crate) fn replay_open_from(&self, roles: &[ReplayRole], acquire: impl FnOnce(&AtomicBool) -> Result<*mut ffi::ezsdr_replay, PartialOpen>) -> Result<ReplayInfo, DeviceError> {
        let _control = lock(&self.control);
        if self.lost.load(Ordering::Acquire) {
            return Err(DeviceError::lost_before_call());
        }
        if self.half_built.load(Ordering::Acquire) {
            return Err(half_built());
        }
        if let Some(h) = lock(&self.replay).clone() {
            let _handle = lock(&h.control);
            h.check_not_lost()?;
            let info = h.info()?;
            check_same_roles(h.roles(), roles)?;
            h.call("ezsdr_replay_rx_stop", false, |err, n| unsafe { ffi::ezsdr_replay_rx_stop(h.raw, 0, 1, err, n) })?;
            Self::replay_halt(&h, info.ports)?;
            return Ok(info);
        }
        // Before anything native: a channel that ever had a host streamer takes no role (`rx_open` and `tx_open` take `control` too, so none appears meanwhile).
        for dir in [Dir::Rx, Dir::Tx] {
            check_streamer_channels(roles, dir, &lock(&self.hosted)[dir as usize])?;
        }
        let raw = match acquire(&self.lost) {
            Ok(raw) => raw,
            Err(PartialOpen { raw, error }) => {
                if !raw.is_null() {
                    // The native setup failed with its handle made (holding every piece made so far): a loss keeps it, as below; any other failure frees it, which releases those pieces.
                    let handle = ReplayHandle::new(raw, &self.lost);
                    if error.lost || self.lost.load(Ordering::Acquire) {
                        *lock(&self.replay) = Some(Arc::new(handle));
                    }
                }
                return Err(error);
            }
        };
        let handle = ReplayHandle::new(raw, &self.lost);
        match self.replay_build(&handle, roles) {
            Ok(info) => {
                let _ = handle.info.set(info);
                *lock(&self.replay) = Some(Arc::new(handle));
                self.half_built.store(false, Ordering::Release);
                Ok(info)
            }
            Err(error) => {
                // A loss: the handle must not be freed (its device is gone) and must not be forgotten either: the slot keeps it, `Drop` moves it to `KEPT` and `reclaim` frees it.
                if error.lost || self.lost.load(Ordering::Acquire) {
                    *lock(&self.replay) = Some(Arc::new(handle));
                }
                Err(error)
            }
        }
    }

    /// The registers, refused when they cannot be the block's (a zero word or port count, a memory that is not whole words), the role table's check against the device's specs, the build of the
    /// graph, and the STOP of every port. The caller holds `control`.
    fn replay_build(&self, handle: &ReplayHandle, roles: &[ReplayRole]) -> Result<ReplayInfo, DeviceError> {
        let (mut mem_bytes, mut word_bytes, mut ports) = (0u64, 0u32, 0usize);
        handle.call("ezsdr_replay_info", false, |err, n| unsafe { ffi::ezsdr_replay_info(handle.raw, &mut mem_bytes, &mut word_bytes, &mut ports, err, n) })?;
        if word_bytes == 0 || ports == 0 || mem_bytes % u64::from(word_bytes) != 0 {
            return Err(DeviceError::failed(format!("UR-2b: the Replay block's registers are not a block's: {mem_bytes} bytes of {word_bytes}-byte words on {ports} ports")));
        }
        let mut info = ReplayInfo { mem_bytes, word_bytes, ports, rx_packet: None, rx_recv_max: None };
        let places = |dir: Dir, used: bool| if used { self.subdev_spec(dir).map(|markup| spec_places(&markup)) } else { Ok(Vec::new()) };
        let tx_spec = places(Dir::Tx, roles.iter().any(|r| matches!(r, ReplayRole::Tx { .. })))?;
        let rx_spec = places(Dir::Rx, roles.iter().any(|r| matches!(r, ReplayRole::Rx { .. })))?;
        check_roles(&info, roles, &tx_spec, &rx_spec)?;
        let table: Vec<ReplayRole> = (0..ports).map(|port| role(roles, port)).collect();
        let (mut kinds, mut slots, mut frontends) = (Vec::new(), Vec::new(), Vec::new());
        for of_port in &table {
            let (kind, slot, frontend) = match *of_port {
                ReplayRole::Unused => (0, 0, 0),
                ReplayRole::Tx { slot, .. } => (1, slot, 0),
                ReplayRole::Rx { slot, frontend, .. } => (2, slot, frontend),
            };
            kinds.push(kind);
            slots.push(slot);
            frontends.push(frontend);
        }
        let (mut rx_packet, mut rx_recv_max) = (0u32, 0usize);
        self.half_built.store(true, Ordering::Release);
        handle.call("ezsdr_replay_build", false, |err, n| unsafe {
            ffi::ezsdr_replay_build(handle.raw, kinds.as_ptr(), slots.as_ptr(), frontends.as_ptr(), ports, &mut rx_packet, &mut rx_recv_max, err, n)
        })?;
        Self::replay_halt(handle, ports)?;
        info.rx_packet = (rx_packet > 0).then_some(rx_packet);
        info.rx_recv_max = (rx_recv_max > 0).then_some(rx_recv_max);
        let _ = handle.recv.set((0..ports).map(|_| Mutex::new(())).collect());
        let _ = handle.roles.set(table);
        Ok(info)
    }

    /// The caller holds `control`, so no `replay_open` changes the roles under the streamer it is about to make.
    fn check_host_channels(&self, dir: Dir, channels: &[usize]) -> Result<(), DeviceError> {
        self.unless_lost(lock(&self.replay).as_ref().map_or(Ok(()), |h| check_host_channels(h.roles(), dir, channels)))
    }

    /// A refusal for a role held, which a lost device answers as its loss (only here: a lost device with nothing to refuse goes on to its call).
    fn unless_lost(&self, answer: Result<(), DeviceError>) -> Result<(), DeviceError> {
        answer.map_err(|error| if self.lost.load(Ordering::Acquire) { DeviceError::lost_before_call() } else { error })
    }

    /// The STOP of every port of the block, in port order.
    fn replay_halt(handle: &ReplayHandle, ports: usize) -> Result<(), DeviceError> {
        for port in 0..ports {
            handle.call("ezsdr_replay_stop", false, |err, n| unsafe { ffi::ezsdr_replay_stop(handle.raw, port, err, n) })?;
        }
        Ok(())
    }

    /// The graph's active connections, one `<src>:<port> -> <dst>:<port>` per line (the witness of `hw_8c_replay_roles`).
    pub fn replay_routes(&self) -> Result<String, DeviceError> {
        let _control = lock(&self.control);
        self.replay_op(|h| {
            let mut out = vec![0 as c_char; 8192];
            let (code, buffer) = native_text(|err, n| unsafe { ffi::ezsdr_replay_routes(h.raw, out.as_mut_ptr(), out.len(), err, n) });
            check_replay(&h.lost, "ezsdr_replay_routes", code, false, &buffer)?;
            // SAFETY: the native layer ends its text with a NUL inside `out`.
            Ok(unsafe { CStr::from_ptr(out.as_ptr()) }.to_string_lossy().into_owned())
        })
    }

    /// A report as the Device's: the event's code and, when it has one, its time as a tick.
    fn tx_report(&self, event: c_int, channel: usize, has_time: bool, full: i64, frac: f64) -> TxReport {
        let code = match event {
            UHD_ASYNC_METADATA_EVENT_CODE_BURST_ACK => TxCode::BurstAck,
            UHD_ASYNC_METADATA_EVENT_CODE_UNDERFLOW => TxCode::Underflow,
            UHD_ASYNC_METADATA_EVENT_CODE_UNDERFLOW_IN_PACKET => TxCode::UnderflowInPacket,
            UHD_ASYNC_METADATA_EVENT_CODE_SEQ_ERROR => TxCode::SeqError,
            UHD_ASYNC_METADATA_EVENT_CODE_SEQ_ERROR_IN_BURST => TxCode::SeqErrorInBurst,
            UHD_ASYNC_METADATA_EVENT_CODE_TIME_ERROR => TxCode::TimeError,
            other => TxCode::Other(other),
        };
        TxReport { code, tick: if has_time { from_time_spec(full, frac, self.mcr).ok() } else { None }, channel }
    }

    /// Opens the device `args` names; refuses one whose master clock is not a positive
    /// whole number of hertz (UR-3).
    pub fn open(args: &str) -> Result<UhdDevice, DeviceError> {
        // One open at a time: a reclaim waits for a kept Replay's reports, and an open of the same `args` in that time would find neither the kept entry nor a live handle (NB-T4).
        let _claim = lock(&OPEN_CLAIM);
        reclaim(args)?;
        let c_args = cstring(args)?;
        let mut usrp: uhd_usrp_handle = std::ptr::null_mut();
        // SAFETY: `usrp` is written by the call; `c_args` outlives it.
        unsafe { check(None, "uhd_usrp_make", uhd_usrp_make(&mut usrp, c_args.as_ptr()), false) }?;
        let mut mcr = 0.0;
        // The handle exists from here, so its read answers through the classifier with a flag of its own: a loss keeps the handle (UR-29), as a dropped `UhdDevice` would.
        let gone = AtomicBool::new(false);
        // SAFETY: `usrp` was made above.
        let rate = unsafe { check(Some(&gone), "uhd_usrp_get_master_clock_rate", uhd_usrp_get_master_clock_rate(usrp, 0, &mut mcr), false) };
        if rate.is_err() || mcr <= 0.0 || mcr.fract() != 0.0 {
            if gone.load(Ordering::Acquire) {
                lock(&KEPT).push(Kept { args: args.to_owned(), usrp, lost: Arc::new(AtomicBool::new(true)), streams: (BTreeMap::new(), BTreeMap::new()), replay: None });
            } else {
                // SAFETY: freed once, here.
                unsafe { uhd_usrp_free(&mut usrp) };
            }
            // The refusal carries the read's loss, so the caller marks the devices it opened before this one (UR-5h).
            let lost = gone.load(Ordering::Acquire);
            return Err(DeviceError { lost, ..DeviceError::failed(format!("UR-3: the master clock rate {mcr} is not a positive whole number of hertz")) });
        }
        Ok(UhdDevice::new(usrp, args, mcr as u64, Arc::new(AtomicBool::new(false)))).inspect(|_| lock(&LIVE).push(args.to_owned()))
    }

    /// The (`cpu_format`, `otw_format`, empty args) strings of both opens, from the pairing in `device.rs` (UR-3).
    fn stream_formats() -> Result<(CString, CString, CString), DeviceError> {
        Ok((cstring(HOST_CPU_FORMAT)?, cstring(OTW_FORMAT)?, cstring("")?))
    }

    fn stream_args(channels: &mut [usize], cpu: &CString, otw: &CString, empty: &CString) -> uhd_stream_args_t {
        uhd_stream_args_t {
            cpu_format: cpu.as_ptr() as *mut c_char,
            otw_format: otw.as_ptr() as *mut c_char,
            args: empty.as_ptr() as *mut c_char,
            channel_list: channels.as_mut_ptr(),
            n_channels: channels.len() as c_int,
        }
    }

    /// Design note 39's bench probes only: sets the DDC's (receive) or DUC's (transmit) shift
    /// on `chan` to `dsp_hz`, leaving the LO alone (`rf_freq_policy` NONE), at `at` or now;
    /// returns the shift UHD reports.
    pub fn tune_dsp(&self, dir: Dir, chan: usize, dsp_hz: f64, at: Option<i64>) -> Result<f64, DeviceError> {
        let empty = cstring("")?;
        let _control = lock(&self.control);
        // SAFETY: every pointer passed outlives its call; the command time is set and
        // cleared under the control mutex, as `tune_auto` does.
        unsafe {
            if let Some(at) = at {
                let (full, frac) = to_time_spec(at, self.mcr);
                self.check_usrp("uhd_usrp_set_command_time", uhd_usrp_set_command_time(self.usrp, full, frac, 0), false)?;
            }
            let mut request = uhd_tune_request_t {
                target_freq: 0.0,
                rf_freq_policy: UHD_TUNE_REQUEST_POLICY_NONE,
                rf_freq: 0.0,
                dsp_freq_policy: UHD_TUNE_REQUEST_POLICY_MANUAL,
                dsp_freq: dsp_hz,
                args: empty.as_ptr() as *mut c_char,
            };
            let mut result = uhd_tune_result_t::default();
            let tuned = match dir {
                Dir::Rx => self.check_usrp("uhd_usrp_set_rx_freq", uhd_usrp_set_rx_freq(self.usrp, &mut request, chan, &mut result), false),
                Dir::Tx => self.check_usrp("uhd_usrp_set_tx_freq", uhd_usrp_set_tx_freq(self.usrp, &mut request, chan, &mut result), false),
            };
            let cleared = if at.is_some() { self.check_usrp("uhd_usrp_clear_command_time", uhd_usrp_clear_command_time(self.usrp, 0), false) } else { Ok(()) };
            tuned?;
            cleared?;
            Ok(result.actual_dsp_freq)
        }
    }

    /// Design note 42's bench probes only: tunes `chan` to `target_hz` as `apply` does — AUTO
    /// for the LO and for the DSP, at `at` or now —, and returns what UHD reports it chose,
    /// `(actual_rf_freq, actual_dsp_freq)`, so a probe knows whether the DSP value changed.
    pub fn tune_auto(&self, dir: Dir, chan: usize, target_hz: f64, at: Option<i64>) -> Result<(f64, f64), DeviceError> {
        let empty = cstring("")?;
        let _control = lock(&self.control);
        // SAFETY: every pointer passed outlives its call; the command time is set and
        // cleared under the control mutex, as `tune_dsp` does.
        unsafe {
            if let Some(at) = at {
                let (full, frac) = to_time_spec(at, self.mcr);
                self.check_usrp("uhd_usrp_set_command_time", uhd_usrp_set_command_time(self.usrp, full, frac, 0), false)?;
            }
            let mut request = uhd_tune_request_t {
                target_freq: target_hz,
                rf_freq_policy: UHD_TUNE_REQUEST_POLICY_AUTO,
                rf_freq: 0.0,
                dsp_freq_policy: UHD_TUNE_REQUEST_POLICY_AUTO,
                dsp_freq: 0.0,
                args: empty.as_ptr() as *mut c_char,
            };
            let mut result = uhd_tune_result_t::default();
            let tuned = match dir {
                Dir::Rx => self.check_usrp("uhd_usrp_set_rx_freq", uhd_usrp_set_rx_freq(self.usrp, &mut request, chan, &mut result), false),
                Dir::Tx => self.check_usrp("uhd_usrp_set_tx_freq", uhd_usrp_set_tx_freq(self.usrp, &mut request, chan, &mut result), false),
            };
            let cleared = if at.is_some() { self.check_usrp("uhd_usrp_clear_command_time", uhd_usrp_clear_command_time(self.usrp, 0), false) } else { Ok(()) };
            tuned?;
            cleared?;
            Ok((result.actual_rf_freq, result.actual_dsp_freq))
        }
    }

    fn stream_cmd(&self, stream: usize, start: bool, at: Option<i64>) -> Result<(), DeviceError> {
        let Some(stream) = lock(&self.rx).get(&stream).cloned() else {
            return Err(DeviceError::failed("UR-3: the receive streamer is not open"));
        };
        let (full, frac) = at.map_or((0, 0.0), |t| to_time_spec(t, self.mcr));
        let cmd = uhd_stream_cmd_t {
            stream_mode: if start { UHD_STREAM_MODE_START_CONTINUOUS } else { UHD_STREAM_MODE_STOP_CONTINUOUS },
            num_samps: 0,
            stream_now: at.is_none(),
            time_spec_full_secs: full,
            time_spec_frac_secs: frac,
        };
        let _control = lock(&self.control);
        let _call = lock(&stream.call);
        // SAFETY: the streamer is held by the Arc and its call lock.
        unsafe { check_rx(&stream.lost, stream.h, "uhd_rx_streamer_issue_stream_cmd", uhd_rx_streamer_issue_stream_cmd(stream.h, &cmd)) }
    }
}

/// A device kept rather than freed (F4), with its streamers, until a later open of the
/// same `args` finds it answering again (Review S, NB-S2).
struct Kept {
    args: String,
    usrp: uhd_usrp_handle,
    lost: Arc<AtomicBool>,
    streams: (BTreeMap<usize, Arc<RxStream>>, BTreeMap<usize, Arc<TxStream>>),
    /// The device's Replay handle, kept with it: `reclaim` frees it before the usrp.
    replay: Option<Arc<ReplayHandle>>,
}

// SAFETY: a kept handle is touched only under `KEPT`'s lock, by one thread at a time.
unsafe impl Send for Kept {}

static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// A test's hook, run by `Drop` between the removal from `LIVE` and the publication in `KEPT`.
#[cfg(test)]
static DROP_GAP: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

/// Held by `UhdDevice::open` from its reclaim to its registration in `LIVE`.
static OPEN_CLAIM: Mutex<()> = Mutex::new(());

/// The live `UhdDevice`s per `args`: a kept device is freed only when none of its `args`
/// lives, since its teardown writes the X300's registers and releases its claim (Review T,
/// NB-T4).
static LIVE: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What a device answers once a build of the graph failed part way: the edges between blocks stay on the graph the device's other handle shares.
fn half_built() -> DeviceError {
    DeviceError::failed("UR-3b: the Replay graph was left half built; open the device again")
}

/// UR-3b: the seconds `replay_recv` hands UHD, which waits `(timeout * 1000)` cut to an integer of milliseconds: `timeout` rounded up to whole milliseconds, at least 1 (0 would spin), and nudged up where
/// the quotient times 1000 comes out under that number.
fn replay_recv_secs(timeout: Duration) -> f64 {
    let ms = timeout.as_nanos().div_ceil(1_000_000).max(1) as f64;
    let secs = ms / 1000.0;
    if secs * 1000.0 < ms { f64::from_bits(secs.to_bits() + 1) } else { secs }
}

/// A test's hook, run by `replay_recv` just before it takes its port's mutex.
#[cfg(test)]
static RECV_GAP: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

/// The native Replay layer's handle (UR-3b). Not `Clone`: it is freed once, by `Drop`, unless the device is lost (then it is leaked: `rfnoc_graph`'s teardown writes the
/// device, UR-29). `control` serialises every call but `send`, `recv` and `poll`; `send` and each receive port's `recv` have their own mutex, so a call waiting on the link blocks no other.
struct ReplayHandle {
    raw: *mut ffi::ezsdr_replay,
    lost: Arc<AtomicBool>,
    control: Mutex<()>,
    send: Mutex<()>,
    info: std::sync::OnceLock<ReplayInfo>,
    /// The role of every port, set by the build (a play needs a role, a send the transmit role; both subdev specs are fixed while any port has one).
    roles: std::sync::OnceLock<Vec<ReplayRole>>,
    /// One per port of the block, set by the build: a `recv` takes its own port's and nothing else.
    recv: std::sync::OnceLock<Vec<Mutex<()>>>,
    /// One drain of the report queue at a time (a drain that stops at the cap and one that reads the rest never interleave, so "the queue was full" stays one drain's); taken before the loss check.
    drain: Mutex<()>,
}

// SAFETY (UR-3b): the native calls are made under `control`, `send` or a port's `recv` mutex (or are the non-blocking drain), and the handle is freed once, by the last owner.
unsafe impl Send for ReplayHandle {}
unsafe impl Sync for ReplayHandle {}

impl Drop for ReplayHandle {
    fn drop(&mut self) {
        if self.lost.load(Ordering::Acquire) {
            return;
        }
        let mut err = [0 as c_char; 64];
        // SAFETY: `raw` came from the native open and is freed here once; the function zeroes it.
        unsafe { ffi::ezsdr_replay_free(&mut self.raw, err.as_mut_ptr(), err.len()) };
    }
}

/// A native call's code and its error text buffer.
fn native_text(call: impl FnOnce(*mut c_char, usize) -> c_int) -> (c_int, [c_char; 512]) {
    let mut buffer = [0 as c_char; 512];
    let code = call(buffer.as_mut_ptr(), buffer.len() - 1);
    (code, buffer)
}

/// The classifier for the native Replay layer's code and text (UR-29: through `check_with`, with `streaming` as for a streamer call except at open, info and build).
fn check_replay(device: &AtomicBool, call: &str, code: c_int, streaming: bool, buffer: &[c_char; 512]) -> Result<(), DeviceError> {
    // SAFETY: the native layer ends its text with a NUL inside the buffer (`rp2_u04`).
    // R2 (UR-39): the native open's lookup error for a device with no Replay block reads as the one text the Fake gives too (`cpp/replay.cpp`, `setup`).
    check_with(Some(device), call, code, streaming, || unsafe { CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned() })
        .map_err(|error| if !error.lost && error.message.contains(NO_REPLAY_BLOCK_NATIVE) { crate::device::no_replay() } else { error })
}

/// The text `cpp/replay.cpp` throws (a `uhd::lookup_error`) when the graph has no Replay block.
const NO_REPLAY_BLOCK_NATIVE: &str = "this device has no Replay block";

/// A native open that failed: the error and the handle it left, when it made one (null when it made none).
pub(crate) struct PartialOpen {
    pub(crate) raw: *mut ffi::ezsdr_replay,
    pub(crate) error: DeviceError,
}

impl From<DeviceError> for PartialOpen {
    fn from(error: DeviceError) -> PartialOpen {
        PartialOpen { raw: std::ptr::null_mut(), error }
    }
}

impl ReplayHandle {
    fn new(raw: *mut ffi::ezsdr_replay, lost: &Arc<AtomicBool>) -> ReplayHandle {
        ReplayHandle {
            raw,
            lost: lost.clone(),
            control: Mutex::new(()),
            send: Mutex::new(()),
            info: std::sync::OnceLock::new(),
            roles: std::sync::OnceLock::new(),
            recv: std::sync::OnceLock::new(),
            drain: Mutex::new(()),
        }
    }

    fn call(&self, name: &str, streaming: bool, native: impl FnOnce(*mut c_char, usize) -> c_int) -> Result<(), DeviceError> {
        let (code, buffer) = native_text(native);
        check_replay(&self.lost, name, code, streaming, &buffer)
    }

    /// Checked under the call's own lock, so a loss published before the lock was taken is seen (mech `loss-checked-apart-from-call`).
    fn check_not_lost(&self) -> Result<(), DeviceError> {
        if self.lost.load(Ordering::Acquire) {
            return Err(DeviceError::lost_before_call());
        }
        Ok(())
    }

    /// Empty until the build.
    fn roles(&self) -> &[ReplayRole] {
        self.roles.get().map_or(&[], Vec::as_slice)
    }

    fn info(&self) -> Result<ReplayInfo, DeviceError> {
        self.info.get().copied().ok_or_else(|| DeviceError::failed("UR-2b: the Replay block's registers are not read"))
    }

    /// One drain of the two report queues: the record side's error codes and the play side's native reports, each in drain order. The one place `ezsdr_replay_poll` and
    /// `ezsdr_replay_record_poll` are called (`replay_poll` and a reclaim's drain).
    fn poll_raw(&self) -> Result<(Vec<ffi::ezsdr_replay_report>, Vec<i32>), DeviceError> {
        let _drain = lock(&self.drain);
        self.check_not_lost()?;
        // The play reports last: a failure or a loss before them leaves them in UHD's queue, and the record codes already read are of no use to anyone when the second call fails.
        let mut record = vec![0i32; REPLAY_QUEUE + 1];
        let mut n = 0usize;
        self.call("ezsdr_replay_record_poll", true, |err, len| unsafe { ffi::ezsdr_replay_record_poll(self.raw, record.as_mut_ptr(), REPLAY_QUEUE, &mut n, err, len) })?;
        assert!(n <= REPLAY_QUEUE, "UR-3b: the native record drain wrote {n} codes into a cap of {REPLAY_QUEUE}");
        record.truncate(n);
        self.check_not_lost()?;
        let mut out = vec![ffi::ezsdr_replay_report::default(); REPLAY_QUEUE + 1];
        let mut n = 0usize;
        self.call("ezsdr_replay_poll", true, |err, len| unsafe { ffi::ezsdr_replay_poll(self.raw, out.as_mut_ptr(), REPLAY_QUEUE, &mut n, err, len) })?;
        assert!(n <= REPLAY_QUEUE, "UR-3b: the native drain wrote {n} reports into a cap of {REPLAY_QUEUE}");
        out.truncate(n);
        Ok((out, record))
    }

    /// A reclaim's settle (UR-29, 8c-2b): STOP every port and every receive radio through this handle, wait `wait` for the Stop window's reports, drain them, so that a port a dead owner left playing is idle before the handle
    /// is freed. A failure is the call's error and the caller keeps the handle. A handle whose registers were never read has no port to STOP.
    fn settle(&self, wait: Duration) -> Result<(), DeviceError> {
        self.settle_with(|| std::thread::sleep(wait))
    }

    /// `settle`, the wait given as a call (a test observes what has been done when it runs).
    fn settle_with(&self, wait: impl FnOnce()) -> Result<(), DeviceError> {
        let Ok(info) = self.info() else { return Ok(()) };
        {
            let _control = lock(&self.control);
            (0..info.ports).try_for_each(|port| self.call("ezsdr_replay_stop", false, |err, n| unsafe { ffi::ezsdr_replay_stop(self.raw, port, err, n) }))?;
            self.call("ezsdr_replay_rx_stop", false, |err, n| unsafe { ffi::ezsdr_replay_rx_stop(self.raw, 0, 1, err, n) })?;
        }
        wait();
        self.poll_raw().map(|_| ())
    }
}

/// How many Replay handles the native layer holds (the witness of `hw_8c_replay_free`: native-only, no Rust state).
pub fn replay_live_handles() -> i64 {
    let (mut calls, mut live, mut frees) = (0, 0, 0);
    // SAFETY: three writable outputs.
    unsafe { ffi::ezsdr_replay_selftest_stats(&mut calls, &mut live, &mut frees) };
    live
}

/// How many devices this process keeps rather than freed (F4; Review T, TG-T2).
pub fn kept_count() -> usize {
    lock(&KEPT).len()
}

/// Whether the device behind `usrp` answers a time read (the C API catches the
/// exception a dead link throws).
fn answers(usrp: uhd_usrp_handle) -> bool {
    let (mut full, mut frac) = (0i64, 0f64);
    // SAFETY: `usrp` is a live handle; both outputs are written by the call.
    unsafe { uhd_usrp_get_time_now(usrp, 0, &mut full, &mut frac) == UHD_ERROR_NONE }
}

/// Frees every kept device of `args` that answers again: its teardown writes to the
/// device, which a live link takes (NB-S2). Called before a new open of `args`, so that
/// its writes go out on its own transport.
fn reclaim(args: &str) -> Result<(), DeviceError> {
    reclaim_with(args, RECLAIM_WAIT)
}

/// How long a reclaim waits after STOPping a kept device's Replay ports before it drains them: a Stop window and its report (RM-40), with margin. INFERRED (the X310 bench line of 8c-3 measures it).
const RECLAIM_WAIT: Duration = Duration::from_millis(500);

/// `reclaim`, with the wait after the STOPs given (a test passes zero). A kept device with a Replay handle is freed only after every port was STOPped through the handle and its reports drained; a
/// STOP or a drain that fails keeps the device, handle and all, for the next open, and is the answer, not a loss: a new `uhd_usrp_make` would be handed the same graph, still wired (UR-29).
fn reclaim_with(args: &str, wait: Duration) -> Result<(), DeviceError> {
    let mut answer = Ok(());
    if lock(&LIVE).iter().any(|live| live == args) {
        return answer;
    }
    // Taken out of the list and read without its lock: on a dead link each read waits out
    // UHD's timeouts, which would hold up every drop that keeps a device (Review T, NB-T3).
    let mine: Vec<Kept> = {
        let mut kept = lock(&KEPT);
        let (mine, others) = std::mem::take(&mut *kept).into_iter().partition(|k| k.args == args);
        *kept = others;
        mine
    };
    for mut kept in mine {
        if !answers(kept.usrp) {
            lock(&KEPT).push(kept);
            continue;
        }
        kept.lost.store(false, Ordering::Release);
        if let Some(handle) = &kept.replay {
            if let Err(error) = handle.settle(wait) {
                kept.lost.store(true, Ordering::Release);
                lock(&KEPT).push(kept);
                answer = answer.and(Err(DeviceError::failed(format!("UR-29: the kept Replay device of these args could not be settled: {}; open the device again", error.message))));
                continue;
            }
        }
        kept.streams = (BTreeMap::new(), BTreeMap::new());
        // The Replay handle goes before the usrp, as in `Drop for UhdDevice`; its `lost` is the one cleared above, so it is freed now.
        drop(kept.replay.take());
        // SAFETY: the kept handle is freed once, here, its streamers gone first.
        unsafe { uhd_usrp_free(&mut kept.usrp) };
    }
    answer
}

impl Drop for UhdDevice {
    fn drop(&mut self) {
        // A lost device is not freed: `uhd_usrp_free` tears the RFNoC graph down, whose
        // X300 radio `deinit()` writes the device's registers and, over a dead link, throws
        // out of `~rfnoc_graph_impl`, ending the process (`x300_radio_control.cpp:1890–1911`;
        // design-notes §17, F4). Nor is one that no longer answers, though not marked: a
        // dead link the Provider has not found yet (Review S, S-B1). It is kept until a
        // later open of the same `args` finds it answering (`reclaim`); UHD's static
        // registry holds it till the process exits otherwise.
        if !self.lost.load(Ordering::Acquire) && !answers(self.usrp) {
            self.lost.store(true, Ordering::Release);
        }
        // The entry leaves `LIVE` and the kept device joins `KEPT` in one section under the `LIVE` lock (taken before `KEPT`, as nowhere else holds both): an open of the same `args` is then in
        // `reclaim` before the section or after it, never between, where it would find neither and leave a kept Replay handle running.
        let mut live = lock(&LIVE);
        if let Some(i) = live.iter().position(|a| *a == self.args) {
            live.swap_remove(i);
        }
        if self.lost.load(Ordering::Acquire) {
            let streams = (std::mem::take(&mut *lock(&self.rx)), std::mem::take(&mut *lock(&self.tx)));
            let replay = lock(&self.replay).take();
            #[cfg(test)]
            if let Some(hook) = lock(&DROP_GAP).take() {
                hook();
            }
            lock(&KEPT).push(Kept { args: self.args.clone(), usrp: self.usrp, lost: self.lost.clone(), streams, replay });
            return;
        }
        drop(live);
        // The Replay handle is freed before the device (design S12).
        drop(lock(&self.replay).take());
        self.close_streams();
        // SAFETY: the device outlives every streamer made from it, then is freed once.
        unsafe { uhd_usrp_free(&mut self.usrp) };
    }
}

impl Device for UhdDevice {
    fn describe(&self) -> serde_json::Value {
        let mut pp = vec![0 as c_char; 16_384];
        let mut version = [0 as c_char; 256];
        // SAFETY: both buffers are writable for their lengths; as in `text`, UHD is
        // given one byte less, so each ends in a NUL.
        let (pp, version) = unsafe {
            let _control = lock(&self.control);
            // `describe` cannot fail: a pretty-print the device would not give is `null`, after the loss has marked the device, as for the counts.
            let pp = self
                .check_usrp("uhd_usrp_get_pp_string", uhd_usrp_get_pp_string(self.usrp, pp.as_mut_ptr(), pp.len() - 1), false)
                .ok()
                .map(|()| CStr::from_ptr(pp.as_ptr()).to_string_lossy().into_owned());
            uhd_get_version_string(version.as_mut_ptr(), version.len() - 1);
            (pp, CStr::from_ptr(version.as_ptr()).to_string_lossy().into_owned())
        };
        serde_json::json!({
            "args": self.args,
            "master_clock_rate": self.mcr,
            "rx_channels": self.channels(Dir::Rx).ok(),
            "tx_channels": self.channels(Dir::Tx).ok(),
            "pp_string": pp,
            "uhd_version": version,
        })
    }

    fn fidelity(&self) -> Fidelity {
        Fidelity::new(EnvelopeFidelity::Real, EnvelopeFidelity::Real, CoercionFidelity::Real, RfFidelity::Real, TransportFidelity::Real)
    }

    fn master_clock_rate(&self) -> u64 {
        self.mcr
    }

    fn channels(&self, dir: Dir) -> Result<usize, DeviceError> {
        let mut n = 0usize;
        let _control = lock(&self.control);
        // SAFETY: `n` is written by the call.
        let code = unsafe {
            match dir {
                Dir::Rx => uhd_usrp_get_rx_num_channels(self.usrp, &mut n),
                Dir::Tx => uhd_usrp_get_tx_num_channels(self.usrp, &mut n),
            }
        };
        let call = if dir == Dir::Rx { "uhd_usrp_get_rx_num_channels" } else { "uhd_usrp_get_tx_num_channels" };
        self.check_usrp(call, code, false)?;
        Ok(n)
    }

    fn front_end(&self, dir: Dir, chan: usize) -> Result<String, DeviceError> {
        let _control = lock(&self.control);
        let mut code = UHD_ERROR_NONE;
        let name = text(|b, n| {
            // SAFETY: `text`'s buffer is writable for the length passed.
            code = unsafe {
                match dir {
                    Dir::Rx => uhd_usrp_get_rx_subdev_name(self.usrp, chan, b, n),
                    Dir::Tx => uhd_usrp_get_tx_subdev_name(self.usrp, chan, b, n),
                }
            };
            code
        });
        let call = if dir == Dir::Rx { "uhd_usrp_get_rx_subdev_name" } else { "uhd_usrp_get_tx_subdev_name" };
        self.check_usrp(call, code, false)?;
        Ok(name)
    }

    fn serial(&self) -> Result<String, DeviceError> {
        let _control = lock(&self.control);
        // SAFETY: the info struct is written by the call and freed here.
        unsafe {
            let mut info = uhd_usrp_rx_info_t {
                mboard_id: std::ptr::null_mut(),
                mboard_name: std::ptr::null_mut(),
                mboard_serial: std::ptr::null_mut(),
                rx_id: std::ptr::null_mut(),
                rx_subdev_name: std::ptr::null_mut(),
                rx_subdev_spec: std::ptr::null_mut(),
                rx_serial: std::ptr::null_mut(),
                rx_antenna: std::ptr::null_mut(),
            };
            let read = self.check_usrp("uhd_usrp_get_rx_info", uhd_usrp_get_rx_info(self.usrp, 0, &mut info), false);
            // SAFETY: `mboard_serial` is filled in by the call, one NUL-terminated string; the
            // struct's fields are freed here whether it succeeded or not (UR-3).
            let serial = (!info.mboard_serial.is_null()).then(|| CStr::from_ptr(info.mboard_serial).to_string_lossy().into_owned());
            uhd_usrp_rx_info_free(&mut info);
            read?;
            serial.ok_or_else(|| DeviceError::failed("uhd_usrp_get_rx_info: no motherboard serial"))
        }
    }

    fn set_subdev_spec(&self, dir: Dir, markup: &str) -> Result<(), DeviceError> {
        let markup = cstring(markup)?;
        let _control = lock(&self.control);
        lock(&self.lo_sensor).clear();
        // The Replay edges name these maps' channels; UHD leaves them where they are (UR-3b), so both specs are fixed while a port has a role.
        if self.half_built.load(Ordering::Acquire) {
            // A loss that left the graph half built answers as a loss.
            return Err(if self.lost.load(Ordering::Acquire) { DeviceError::lost_before_call() } else { half_built() });
        }
        self.unless_lost(check_spec_free(lock(&self.replay).as_ref().is_some_and(|h| h.roles().iter().any(|r| *r != ReplayRole::Unused))))?;
        // SAFETY: the spec is made from `markup` by `made_subdev_spec`, set on mboard 0 and
        // freed here.
        unsafe {
            let mut spec = made_subdev_spec(&markup)?;
            let call = if dir == Dir::Rx { "uhd_usrp_set_rx_subdev_spec" } else { "uhd_usrp_set_tx_subdev_spec" };
            let set = if dir == Dir::Rx {
                self.check_usrp(call, uhd_usrp_set_rx_subdev_spec(self.usrp, spec, 0), false)
            } else {
                self.check_usrp(call, uhd_usrp_set_tx_subdev_spec(self.usrp, spec, 0), false)
            };
            uhd_subdev_spec_free(&mut spec);
            set?;
        }
        // UR-33: UHD's `set_*_subdev_spec` rebuilds the direction's channel map, so that
        // direction's open streamers are disconnected with it (a thread still inside a call
        // keeps its own `Arc`, UR-16). Nothing here sets a spec with a streamer open.
        match dir {
            Dir::Rx => lock(&self.rx).clear(),
            Dir::Tx => lock(&self.tx).clear(),
        }
        Ok(())
    }

    fn rates(&self, dir: Dir, chan: usize) -> Result<Vec<(f64, f64, f64)>, DeviceError> {
        let _control = lock(&self.control);
        // SAFETY: the meta range is made, read and freed here; each read writes into a local.
        unsafe {
            let mut range: uhd_meta_range_handle = std::ptr::null_mut();
            check(Some(&self.lost), "uhd_meta_range_make", uhd_meta_range_make(&mut range), false)?;
            let read = if dir == Dir::Rx {
                self.check_usrp("uhd_usrp_get_rx_rates", uhd_usrp_get_rx_rates(self.usrp, chan, range), false)
            } else {
                self.check_usrp("uhd_usrp_get_tx_rates", uhd_usrp_get_tx_rates(self.usrp, chan, range), false)
            };
            let mut out = Vec::new();
            let read = read.and_then(|()| {
                let mut size = 0usize;
                check(Some(&self.lost), "uhd_meta_range_size", uhd_meta_range_size(range, &mut size), false)?;
                for index in 0..size {
                    let mut one = uhd_range_t::default();
                    check(Some(&self.lost), "uhd_meta_range_at", uhd_meta_range_at(range, index, &mut one), false)?;
                    out.push((one.start, one.stop, one.step));
                }
                Ok(())
            });
            uhd_meta_range_free(&mut range);
            read.map(|()| out)
        }
    }

    fn set_sources(&self, clock: &str, time: &str) -> Result<(), DeviceError> {
        let (clock_c, time_c) = (cstring(clock)?, cstring(time)?);
        let _control = lock(&self.control);
        // SAFETY: the strings outlive the calls. The clock source first (UR-7).
        unsafe {
            self.check_usrp("uhd_usrp_set_clock_source", uhd_usrp_set_clock_source(self.usrp, clock_c.as_ptr(), 0), false)?;
            self.check_usrp("uhd_usrp_set_time_source", uhd_usrp_set_time_source(self.usrp, time_c.as_ptr(), 0), false)
        }
    }

    fn set_time_now(&self, ticks: i64) -> Result<(), DeviceError> {
        let (full, frac) = to_time_spec(ticks, self.mcr);
        let _control = lock(&self.control);
        // SAFETY: plain call on the device handle, under the control mutex through the error text's read.
        unsafe { self.check_usrp("uhd_usrp_set_time_now", uhd_usrp_set_time_now(self.usrp, full, frac, 0), false) }
    }

    fn time_now(&self) -> Result<i64, DeviceError> {
        let (mut full, mut frac) = (0i64, 0f64);
        let _control = lock(&self.control);
        // SAFETY: both outputs are written by the call.
        unsafe { self.check_usrp("uhd_usrp_get_time_now", uhd_usrp_get_time_now(self.usrp, 0, &mut full, &mut frac), false)? };
        from_time_spec(full, frac, self.mcr)
    }

    fn time_last_pps(&self) -> Result<i64, DeviceError> {
        let (mut full, mut frac) = (0i64, 0f64);
        let _control = lock(&self.control);
        // SAFETY: both outputs are written by the call; the control mutex is held through the error text's read.
        unsafe { self.check_usrp("uhd_usrp_get_time_last_pps", uhd_usrp_get_time_last_pps(self.usrp, 0, &mut full, &mut frac), false)? };
        from_time_spec(full, frac, self.mcr)
    }

    fn set_time_next_pps(&self, ticks: i64) -> Result<(), DeviceError> {
        let (full, frac) = to_time_spec(ticks, self.mcr);
        let _control = lock(&self.control);
        // SAFETY: plain call on the device handle, under the control mutex through the error text's read.
        unsafe { self.check_usrp("uhd_usrp_set_time_next_pps", uhd_usrp_set_time_next_pps(self.usrp, full, frac, 0), false) }
    }

    fn ref_locked(&self) -> Result<Option<bool>, DeviceError> {
        let _control = lock(&self.control);
        let mut names: uhd_string_vector_handle = std::ptr::null_mut();
        // SAFETY: the vector and the sensor value are made and freed here.
        unsafe {
            check(Some(&self.lost), "uhd_string_vector_make", uhd_string_vector_make(&mut names), false)?;
            let listed = self.check_usrp("uhd_usrp_get_mboard_sensor_names", uhd_usrp_get_mboard_sensor_names(self.usrp, 0, &mut names), false).map(|()| strings(names));
            uhd_string_vector_free(&mut names);
            if !listed?.iter().any(|n| n == "ref_locked") {
                return Ok(None);
            }
            let name = cstring("ref_locked")?;
            let mut value: uhd_sensor_value_handle = std::ptr::null_mut();
            check(Some(&self.lost), "uhd_sensor_value_make", uhd_sensor_value_make(&mut value), false)?;
            let mut locked = false;
            let read = self
                .check_usrp("uhd_usrp_get_mboard_sensor", uhd_usrp_get_mboard_sensor(self.usrp, name.as_ptr(), 0, &mut value), false)
                .and_then(|()| check(Some(&self.lost), "uhd_sensor_value_to_bool", uhd_sensor_value_to_bool(value, &mut locked), false));
            uhd_sensor_value_free(&mut value);
            read.map(|()| Some(locked))
        }
    }

    fn lo_locked(&self, dir: Dir, chan: usize) -> Result<Option<bool>, DeviceError> {
        let _control = lock(&self.control);
        // SAFETY: the vector and the sensor value are made and freed here.
        unsafe {
            let known = lock(&self.lo_sensor).get(&(dir as usize, chan)).copied();
            let listed = match known {
                Some(listed) => listed,
                None => {
                    let mut names: uhd_string_vector_handle = std::ptr::null_mut();
                    check(Some(&self.lost), "uhd_string_vector_make", uhd_string_vector_make(&mut names), false)?;
                    let read = match dir {
                        Dir::Rx => self.check_usrp("uhd_usrp_get_rx_sensor_names", uhd_usrp_get_rx_sensor_names(self.usrp, chan, &mut names), false),
                        Dir::Tx => self.check_usrp("uhd_usrp_get_tx_sensor_names", uhd_usrp_get_tx_sensor_names(self.usrp, chan, &mut names), false),
                    }
                    .map(|()| strings(names));
                    uhd_string_vector_free(&mut names);
                    let listed = read?.iter().any(|n| n == "lo_locked");
                    lock(&self.lo_sensor).insert((dir as usize, chan), listed);
                    listed
                }
            };
            if !listed {
                return Ok(None);
            }
            let name = cstring("lo_locked")?;
            let mut value: uhd_sensor_value_handle = std::ptr::null_mut();
            check(Some(&self.lost), "uhd_sensor_value_make", uhd_sensor_value_make(&mut value), false)?;
            let mut locked = false;
            let read = match dir {
                Dir::Rx => self.check_usrp("uhd_usrp_get_rx_sensor", uhd_usrp_get_rx_sensor(self.usrp, name.as_ptr(), chan, &mut value), false),
                Dir::Tx => self.check_usrp("uhd_usrp_get_tx_sensor", uhd_usrp_get_tx_sensor(self.usrp, name.as_ptr(), chan, &mut value), false),
            }
            .and_then(|()| check(Some(&self.lost), "uhd_sensor_value_to_bool", uhd_sensor_value_to_bool(value, &mut locked), false));
            uhd_sensor_value_free(&mut value);
            read.map(|()| Some(locked))
        }
    }

    fn apply(&self, dir: Dir, chan: usize, s: &Settings) -> Result<Applied, DeviceError> {
        let empty = cstring("")?;
        let antenna = s.antenna.as_deref().map(cstring).transpose()?;
        let _control = lock(&self.control);
        // SAFETY: every pointer passed outlives its call; the device's calls are made under the
        // control mutex (UR-3).
        unsafe {
            let applied = (|| {
                if let Some(rate) = s.rate {
                    match dir {
                        Dir::Rx => self.check_usrp("uhd_usrp_set_rx_rate", uhd_usrp_set_rx_rate(self.usrp, rate, chan), false)?,
                        Dir::Tx => self.check_usrp("uhd_usrp_set_tx_rate", uhd_usrp_set_tx_rate(self.usrp, rate, chan), false)?,
                    }
                }
                if let Some(freq) = s.freq {
                    let mut request = uhd_tune_request_t {
                        target_freq: freq,
                        rf_freq_policy: UHD_TUNE_REQUEST_POLICY_AUTO,
                        rf_freq: 0.0,
                        dsp_freq_policy: UHD_TUNE_REQUEST_POLICY_AUTO,
                        dsp_freq: 0.0,
                        args: empty.as_ptr() as *mut c_char,
                    };
                    let mut result = uhd_tune_result_t::default();
                    match dir {
                        Dir::Rx => self.check_usrp("uhd_usrp_set_rx_freq", uhd_usrp_set_rx_freq(self.usrp, &mut request, chan, &mut result), false)?,
                        Dir::Tx => self.check_usrp("uhd_usrp_set_tx_freq", uhd_usrp_set_tx_freq(self.usrp, &mut request, chan, &mut result), false)?,
                    }
                }
                if let Some(gain) = s.gain {
                    match dir {
                        Dir::Rx => self.check_usrp("uhd_usrp_set_rx_gain", uhd_usrp_set_rx_gain(self.usrp, gain, chan, empty.as_ptr()), false)?,
                        Dir::Tx => self.check_usrp("uhd_usrp_set_tx_gain", uhd_usrp_set_tx_gain(self.usrp, gain, chan, empty.as_ptr()), false)?,
                    }
                }
                if let Some(antenna) = &antenna {
                    match dir {
                        Dir::Rx => self.check_usrp("uhd_usrp_set_rx_antenna", uhd_usrp_set_rx_antenna(self.usrp, antenna.as_ptr(), chan), false)?,
                        Dir::Tx => self.check_usrp("uhd_usrp_set_tx_antenna", uhd_usrp_set_tx_antenna(self.usrp, antenna.as_ptr(), chan), false)?,
                    }
                }
                Ok::<(), DeviceError>(())
            })();
            applied?;
            let (mut rate, mut freq, mut gain) = (0.0, 0.0, 0.0);
            match dir {
                Dir::Rx => {
                    self.check_usrp("uhd_usrp_get_rx_rate", uhd_usrp_get_rx_rate(self.usrp, chan, &mut rate), false)?;
                    self.check_usrp("uhd_usrp_get_rx_freq", uhd_usrp_get_rx_freq(self.usrp, chan, &mut freq), false)?;
                    self.check_usrp("uhd_usrp_get_rx_gain", uhd_usrp_get_rx_gain(self.usrp, chan, empty.as_ptr(), &mut gain), false)?;
                }
                Dir::Tx => {
                    self.check_usrp("uhd_usrp_get_tx_rate", uhd_usrp_get_tx_rate(self.usrp, chan, &mut rate), false)?;
                    self.check_usrp("uhd_usrp_get_tx_freq", uhd_usrp_get_tx_freq(self.usrp, chan, &mut freq), false)?;
                    self.check_usrp("uhd_usrp_get_tx_gain", uhd_usrp_get_tx_gain(self.usrp, chan, empty.as_ptr(), &mut gain), false)?;
                }
            }
            // The antenna read back after an untimed change that named one (UR-2, design 33
            // D16): UHD's getter reads the property the setter wrote.
            let antenna = match s.antenna.as_ref() {
                Some(_) => {
                    let mut code = UHD_ERROR_NONE;
                    let read = text(|b, n| {
                        // SAFETY: `text`'s buffer is writable for the length passed.
                        code = match dir {
                            Dir::Rx => uhd_usrp_get_rx_antenna(self.usrp, chan, b, n),
                            Dir::Tx => uhd_usrp_get_tx_antenna(self.usrp, chan, b, n),
                        };
                        code
                    });
                    let call = if dir == Dir::Rx { "uhd_usrp_get_rx_antenna" } else { "uhd_usrp_get_tx_antenna" };
                    self.check_usrp(call, code, false)?;
                    Some(read)
                }
                _ => None,
            };
            Ok(Applied { rate, freq, gain, antenna })
        }
    }

    fn rx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        let (cpu, otw, empty) = Self::stream_formats()?;
        // UHD reads an empty channel list as channel 0 (`sanitize_stream_args`), so the
        // streamer's channel count is what the device streams (UR-33).
        let mut list: Vec<usize> = if channels.is_empty() { vec![0] } else { channels.to_vec() };
        let mut args = Self::stream_args(&mut list, &cpu, &otw, &empty);
        let _control = lock(&self.control);
        self.check_host_channels(Dir::Rx, channels)?;
        // UR-25: this stream's old streamer goes before the new one is made (a thread still
        // inside a call on it keeps it alive through its own Arc, UR-16).
        drop(lock(&self.rx).remove(&stream));
        let made = RxStream::make(list.len(), self.lost.clone(), |h| {
            let mut samples = 0usize;
            // SAFETY: the device handle lives as long as `self`; `args` outlives the call.
            unsafe {
                check_rx(&self.lost, h, "uhd_usrp_get_rx_stream", uhd_usrp_get_rx_stream(self.usrp, &mut args, h))?;
                check_rx(&self.lost, h, "uhd_rx_streamer_max_num_samps", uhd_rx_streamer_max_num_samps(h, &mut samples))?;
            }
            Ok(samples)
        })?;
        lock(&self.rx).insert(stream, Arc::new(made));
        lock(&self.hosted)[Dir::Rx as usize].extend(list);
        Ok(())
    }

    fn rx_start(&self, stream: usize, at: i64) -> Result<(), DeviceError> {
        self.stream_cmd(stream, true, Some(at))
    }

    fn rx_packet_samples(&self, stream: usize) -> usize {
        lock(&self.rx).get(&stream).map_or(0, |stream| stream.spp)
    }

    fn rx_stop(&self, stream: usize) -> Result<(), DeviceError> {
        self.stream_cmd(stream, false, None)
    }

    fn rx_recv(&self, stream: usize, n: usize, timeout: Duration, one_packet: bool) -> RxRecv {
        let Some(stream) = lock(&self.rx).get(&stream).cloned() else {
            return RxRecv::Failed(DeviceError::failed("UR-3: the receive streamer is not open"));
        };
        let _call = lock(&stream.call);
        // ponytail: a fresh buffer per call, because the trait returns owned samples;
        // UR-32's reuse is Phase 8's copy-regression benchmark to settle.
        let mut buffers: Vec<Vec<Iq>> = vec![vec![[0; 2]; n]; stream.channels];
        let mut pointers: Vec<*mut c_void> = buffers.iter_mut().map(|b| b.as_mut_ptr() as *mut c_void).collect();
        let mut md = stream.md;
        let mut received = 0usize;
        // SAFETY: each buffer holds `n` samples per channel; the Arc keeps the streamer.
        let code = unsafe { uhd_rx_streamer_recv(stream.h, pointers.as_mut_ptr(), n, &mut md, timeout.as_secs_f64(), one_packet, &mut received) };
        if let Err(error) = check_rx(&stream.lost, stream.h, "uhd_rx_streamer_recv", code) {
            return RxRecv::Failed(error);
        }
        let mut error_code: c_int = 0;
        // SAFETY: the metadata belongs to this streamer.
        unsafe { uhd_rx_metadata_error_code(md, &mut error_code) };
        match error_code {
            UHD_RX_METADATA_ERROR_CODE_NONE if received > 0 => {
                let (mut has, mut full, mut frac) = (false, 0i64, 0f64);
                // SAFETY: as above.
                unsafe {
                    uhd_rx_metadata_has_time_spec(md, &mut has);
                    uhd_rx_metadata_time_spec(md, &mut full, &mut frac);
                }
                if !has {
                    return RxRecv::Failed(DeviceError::failed("UR-3: samples arrived without a time spec"));
                }
                for buffer in &mut buffers {
                    buffer.truncate(received);
                }
                match from_time_spec(full, frac, self.mcr) {
                    Ok(first_tick) => RxRecv::Samples { first_tick, samples: buffers },
                    Err(error) => RxRecv::Failed(error),
                }
            }
            UHD_RX_METADATA_ERROR_CODE_NONE | UHD_RX_METADATA_ERROR_CODE_TIMEOUT => RxRecv::Timeout,
            UHD_RX_METADATA_ERROR_CODE_OVERFLOW => {
                let mut out_of_sequence = false;
                // SAFETY: as above.
                unsafe { uhd_rx_metadata_out_of_sequence(md, &mut out_of_sequence) };
                RxRecv::Overflow { out_of_sequence }
            }
            UHD_RX_METADATA_ERROR_CODE_LATE_COMMAND => RxRecv::LateCommand,
            UHD_RX_METADATA_ERROR_CODE_ALIGNMENT => RxRecv::Alignment,
            UHD_RX_METADATA_ERROR_CODE_BAD_PACKET => RxRecv::BadPacket,
            other => {
                let mut text = [0 as c_char; 256];
                // SAFETY: the buffer is writable for its length, less its final NUL.
                let text = unsafe {
                    uhd_rx_metadata_strerror(md, text.as_mut_ptr(), text.len() - 1);
                    CStr::from_ptr(text.as_ptr()).to_string_lossy().into_owned()
                };
                // Not a lost device: UR-29's list names none of these codes.
                RxRecv::Failed(DeviceError { lost: false, message: format!("uhd_rx_streamer_recv: metadata error {other:#x}: {text}"), device: None, reached: true })
            }
        }
    }

    fn tx_open(&self, stream: usize, channels: &[usize]) -> Result<(), DeviceError> {
        let (cpu, otw, empty) = Self::stream_formats()?;
        // As in `rx_open`, an empty list is channel 0 (UR-33).
        let mut list: Vec<usize> = if channels.is_empty() { vec![0] } else { channels.to_vec() };
        let mut args = Self::stream_args(&mut list, &cpu, &otw, &empty);
        let _control = lock(&self.control);
        self.check_host_channels(Dir::Tx, channels)?;
        drop(lock(&self.tx).remove(&stream));
        let made = TxStream::make(list.len(), self.lost.clone(), |h| {
            let mut samples = 0usize;
            // SAFETY: as for `rx_open`.
            unsafe {
                check_tx(&self.lost, h, "uhd_usrp_get_tx_stream", uhd_usrp_get_tx_stream(self.usrp, &mut args, h))?;
                check_tx(&self.lost, h, "uhd_tx_streamer_max_num_samps", uhd_tx_streamer_max_num_samps(h, &mut samples))
            }
        })?;
        lock(&self.tx).insert(stream, Arc::new(made));
        lock(&self.hosted)[Dir::Tx as usize].extend(list);
        Ok(())
    }

    fn tx_send(&self, stream: usize, samples: &[&[Iq]], at: Option<i64>, sob: bool, eob: bool, timeout: Duration) -> Result<usize, DeviceError> {
        let Some(streamer) = lock(&self.tx).get(&stream).cloned() else {
            return Err(DeviceError::failed("UR-3: the transmit streamer is not open"));
        };
        if samples.len() != streamer.channels {
            return Err(DeviceError::failed(format!("UR-3: {} buffers for {} channels", samples.len(), streamer.channels)));
        }
        let n = samples.first().map_or(0, |s| s.len());
        if samples.iter().any(|samples| samples.len() < n) {
            return Err(DeviceError::failed(format!("UR-3: a transmit channel buffer is shorter than {n} samples")));
        }
        let _call = lock(&streamer.call);
        let (full, frac) = at.map_or((0, 0.0), |t| to_time_spec(t, self.mcr));
        let mut pointers = lock(&streamer.pointers);
        for (pointer, samples) in pointers.iter_mut().zip(samples) {
            *pointer = samples.as_ptr().cast();
        }
        let mut md = std::ptr::null_mut();
        let mut sent = 0usize;
        // SAFETY: metadata is made for this packet and freed after the send; pointer storage
        // and native calls are serialized by the streamer's call mutex.
        unsafe {
            check(Some(&self.lost), "uhd_tx_metadata_make", uhd_tx_metadata_make(&mut md, at.is_some(), full, frac, sob, eob), true)?;
            let result = check_tx(&streamer.lost, streamer.h, "uhd_tx_streamer_send", uhd_tx_streamer_send(streamer.h, pointers.as_mut_ptr(), n, &mut md, timeout.as_secs_f64(), &mut sent));
            uhd_tx_metadata_free(&mut md);
            result?;
        }
        Ok(sent)
    }

    fn tx_async(&self, stream: usize, timeout: Duration) -> Result<Option<TxReport>, DeviceError> {
        let Some(streamer) = lock(&self.tx).get(&stream).cloned() else { return Ok(None) };
        let _call = lock(&streamer.call);
        let mut md = streamer.md;
        let mut valid = false;
        // SAFETY: the metadata belongs to this streamer, which the Arc keeps.
        unsafe {
            let code = uhd_tx_streamer_recv_async_msg(streamer.h, &mut md, timeout.as_secs_f64(), &mut valid);
            check_tx(&streamer.lost, streamer.h, "uhd_tx_streamer_recv_async_msg", code)?;
            if !valid {
                return Ok(None);
            }
            let (mut event, mut channel, mut has, mut full, mut frac) = (0 as c_int, 0usize, false, 0i64, 0f64);
            uhd_async_metadata_event_code(md, &mut event);
            uhd_async_metadata_channel(md, &mut channel);
            uhd_async_metadata_has_time_spec(md, &mut has);
            uhd_async_metadata_time_spec(md, &mut full, &mut frac);
            Ok(Some(self.tx_report(event, channel, has, full, frac)))
        }
    }

    fn mark_lost(&self) {
        self.lost.store(true, Ordering::Release);
    }

    fn replay_open(&self, roles: &[ReplayRole]) -> Result<ReplayInfo, DeviceError> {
        let args = cstring(&self.args)?;
        self.replay_open_from(roles, |lost| {
            let mut raw: *mut ffi::ezsdr_replay = std::ptr::null_mut();
            let (code, buffer) = native_text(|err, n| unsafe { ffi::ezsdr_replay_open(args.as_ptr(), &mut raw, err, n) });
            check_replay(lost, "ezsdr_replay_open", code, false, &buffer).map_err(|error| PartialOpen { raw, error })?;
            Ok(raw)
        })
    }

    fn replay_rx_stop(&self, port: Option<usize>) -> Result<(), DeviceError> {
        // `control` first, then the handle's mutex (UR-3b: the one order): the STOP reaches a radio. The native layer takes the radio from its role table.
        let _control = lock(&self.control);
        self.replay_op(|h| h.call("ezsdr_replay_rx_stop", true, |err, n| unsafe { ffi::ezsdr_replay_rx_stop(h.raw, port.unwrap_or(0), i32::from(port.is_none()), err, n) }))
    }

    fn replay_rx_start(&self, port: usize, radio_samples: u64, at: i64) -> Result<(), DeviceError> {
        // As `replay_rx_stop`: the command reaches a radio.
        let _control = lock(&self.control);
        self.replay_op(|h| {
            check_rx_count(radio_samples)?;
            let (full, frac) = to_time_spec(at, self.mcr);
            h.call("ezsdr_replay_rx_start", true, |err, n| unsafe { ffi::ezsdr_replay_rx_start(h.raw, port, radio_samples, full, frac, err, n) })
        })
    }

    fn replay_recv(&self, port: usize, buf: &mut [Iq], timeout: Duration) -> Result<ReplayRecv, DeviceError> {
        let h = self.replay_slot()?;
        #[cfg(test)]
        if let Some(hook) = lock(&RECV_GAP).take() {
            hook();
        }
        // Only the port's own mutex: a `recv` waits for its packet and blocks no other call (UR-3b). A port the block does not have is the native layer's refusal.
        let _turn = h.recv.get().and_then(|ports| ports.get(port)).map(lock);
        h.check_not_lost()?;
        if let Some(packet) = h.info.get().and_then(|info| info.rx_recv_max) {
            check_recv_buffer(buf.len(), packet)?;
        }
        let timeout = replay_recv_secs(timeout);
        let mut got = ffi::ezsdr_replay_packet::default();
        h.call("ezsdr_replay_recv", true, |err, n| unsafe { ffi::ezsdr_replay_recv(h.raw, port, buf.as_mut_ptr().cast(), buf.len(), timeout, &mut got, err, n) })?;
        assert!(got.samples <= buf.len(), "UR-3b: the native recv wrote {} samples into {}", got.samples, buf.len());
        Ok(match got.error {
            UHD_RX_METADATA_ERROR_CODE_NONE => {
                let tick = (got.has_time != 0).then(|| from_time_spec(got.full_secs, got.frac_secs, self.mcr)).transpose()?;
                ReplayRecv::Packet { samples: got.samples, tick, eob: got.eob != 0 }
            }
            UHD_RX_METADATA_ERROR_CODE_TIMEOUT => ReplayRecv::Timeout,
            UHD_RX_METADATA_ERROR_CODE_OVERFLOW if got.out_of_sequence != 0 => ReplayRecv::Sequence,
            other => ReplayRecv::Other(other),
        })
    }

    fn replay_record(&self, port: usize, offset_bytes: u64, bytes: u64) -> Result<(), DeviceError> {
        self.replay_op(|h| {
            check_record(&h.info()?, offset_bytes, bytes)?;
            h.call("ezsdr_replay_record", true, |err, n| unsafe { ffi::ezsdr_replay_record(h.raw, port, offset_bytes, bytes, err, n) })
        })
    }

    fn replay_send(&self, port: usize, samples: &[Iq], timeout: Duration) -> Result<usize, DeviceError> {
        let h = self.replay_slot()?;
        // Only this mutex: a send that waits on the link blocks no other Replay call (UR-3b); its native call waits at most `timeout`.
        let _send = lock(&h.send);
        h.check_not_lost()?;
        check_port(&h.info()?, port)?;
        check_send_role(h.roles(), port)?;
        if samples.is_empty() {
            return Ok(0);
        }
        let mut sent = 0usize;
        h.call("ezsdr_replay_send", true, |err, n| unsafe { ffi::ezsdr_replay_send(h.raw, port, samples.as_ptr().cast(), samples.len(), timeout.as_secs_f64(), &mut sent, err, n) })?;
        Ok(sent)
    }

    fn replay_fullness(&self, port: usize) -> Result<u64, DeviceError> {
        self.replay_op(|h| {
            let mut bytes = 0u64;
            h.call("ezsdr_replay_fullness", true, |err, n| unsafe { ffi::ezsdr_replay_fullness(h.raw, port, &mut bytes, err, n) })?;
            Ok(bytes)
        })
    }

    fn replay_record_restart(&self, port: usize) -> Result<(), DeviceError> {
        self.replay_op(|h| h.call("ezsdr_replay_restart", true, |err, n| unsafe { ffi::ezsdr_replay_restart(h.raw, port, err, n) }))
    }

    fn replay_play(&self, play: &ReplayPlay) -> Result<PlayOutcome, DeviceError> {
        self.replay_op(|h| {
            h.info().and_then(|info| check_play(&info, play)).and_then(|()| check_connected(play.port, role(h.roles(), play.port) != ReplayRole::Unused)).map_err(DeviceError::unsent)?;
            let (full, frac) = play.at.map_or((0, 0.0), |t| to_time_spec(t, self.mcr));
            let (code, buffer) = native_text(|err, n| unsafe {
                ffi::ezsdr_replay_play(h.raw, play.port, play.offset_bytes, play.buffer_bytes, play.num_samps, i32::from(play.at.is_some()), full, frac, i32::from(play.eob), err, n)
            });
            if code == ffi::EZSDR_REPLAY_QUEUE_FULL {
                return Ok(PlayOutcome::QueueFull);
            }
            check_replay(&h.lost, "ezsdr_replay_play", code, true, &buffer)?;
            Ok(PlayOutcome::Queued)
        })
    }

    fn replay_stop(&self, port: usize) -> Result<(), DeviceError> {
        self.replay_op(|h| h.call("ezsdr_replay_stop", true, |err, n| unsafe { ffi::ezsdr_replay_stop(h.raw, port, err, n) }))
    }

    fn replay_poll(&self) -> Result<ReplayPoll, DeviceError> {
        // The native drain waits for nothing and takes only the drain mutex (one drain at a time, the loss re-checked after waiting for it); one spare slot, so a cap bug is an assertion and not a smash.
        let h = self.replay_slot()?;
        let (reports, record) = h.poll_raw()?;
        let reports = reports.iter().map(|r| self.tx_report(r.event, r.port, r.has_time != 0, r.full_secs, r.frac_secs)).collect();
        Ok(ReplayPoll { record, ..ReplayPoll::from_drained(reports) })
    }

    fn raise_thread_priority(&self) -> Result<(), DeviceError> {
        // SAFETY: no handle; acts on the calling thread. UHD's number is the verdict; its text is the process's last error.
        // A refusal (EPERM is `UHD_ERROR_OS`, which `check` takes for a loss) is never the device's loss.
        check(None, "uhd_set_thread_priority", unsafe { uhd_set_thread_priority(0.5, true) }, false).map_err(|error| DeviceError { lost: false, ..error })
    }

    fn rx_close(&self, stream: usize) {
        let _control = lock(&self.control);
        #[cfg(test)]
        debug_assert!(self.control.try_lock().is_err(), "rx_close must serialize with rx_open");
        drop(lock(&self.rx).remove(&stream));
    }

    fn tx_close(&self, stream: usize) {
        let _control = lock(&self.control);
        #[cfg(test)]
        debug_assert!(self.control.try_lock().is_err(), "tx_close must serialize with tx_open");
        drop(lock(&self.tx).remove(&stream));
    }

    fn close_streams(&self) {
        // UR-2, UR-16: every streamer of both directions; dropping the device's reference
        // frees each only once no thread still holds its Arc (and never a lost device's, F4).
        lock(&self.rx).clear();
        lock(&self.tx).clear();
    }
}

// Native-boundary regressions without a USRP. Only this unit-test executable
// substitutes streamer calls; integration tests still link real libuhd entry points.
#[cfg(test)]
mod ffi_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Barrier, Condvar};

    pub(super) static TEST_LOCK: Mutex<()> = Mutex::new(());
    static SEND_CALLS: AtomicUsize = AtomicUsize::new(0);
    static PROBE: AtomicBool = AtomicBool::new(false);
    static ASYNC_ERROR: AtomicBool = AtomicBool::new(false);
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    static MAX_ACTIVE: AtomicUsize = AtomicUsize::new(0);
    static ENTERED: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());
    static RX_STREAM_FREES: AtomicUsize = AtomicUsize::new(0);
    static OPEN_STREAM_FAILS: AtomicBool = AtomicBool::new(false);
    /// The code the replaced `uhd_usrp_get_rx_stream` and `uhd_usrp_get_tx_stream` answer when a test sets one; `NO_CODE` leaves their defaults
    /// (receive: success unless `OPEN_STREAM_FAILS`, transmit: `UHD_ERROR_RUNTIME`).
    pub(super) static OPEN_STREAM_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(NO_CODE);
    pub(super) const NO_CODE: i32 = -1;
    static PRIORITY_CALLS: AtomicUsize = AtomicUsize::new(0);
    static PRIORITY_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    static PRIORITY_ARGS: Mutex<Option<(f32, bool)>> = Mutex::new(None);
    static TX_CAPTURE: AtomicBool = AtomicBool::new(false);
    static TX_CAPTURE_CHANNELS: AtomicUsize = AtomicUsize::new(0);
    static TX_METADATA_MAKES: AtomicUsize = AtomicUsize::new(0);
    static TX_METADATA_FREES: AtomicUsize = AtomicUsize::new(0);
    static TX_ASYNC_METADATA_FREES: AtomicUsize = AtomicUsize::new(0);
    static TX_STREAMER_FREES: AtomicUsize = AtomicUsize::new(0);
    static TX_SEND_OBSERVATIONS: Mutex<Vec<TxSendObservation>> = Mutex::new(Vec::new());

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct TxMetadata {
        has_time_spec: bool,
        full_secs: i64,
        frac_secs: f64,
        start_of_burst: bool,
        end_of_burst: bool,
    }

    #[derive(Clone, Debug, PartialEq)]
    struct TxSendObservation {
        /// The samples per buffer the call announced, and the sc16 codes read from each channel's pointer.
        n: usize,
        codes: Vec<Vec<i16>>,
        vector: usize,
        channels: Vec<usize>,
        metadata: TxMetadata,
    }

    fn native_entry() {
        if !PROBE.load(Ordering::SeqCst) {
            return;
        }
        let active = ACTIVE.fetch_add(1, Ordering::SeqCst) + 1;
        MAX_ACTIVE.fetch_max(active, Ordering::SeqCst);
        let mut entered = lock(&ENTERED.0);
        *entered += 1;
        ENTERED.1.notify_all();
        // A missing call lock allows both entries to rendezvous. With the lock,
        // the first waits out the rendezvous, returns, then permits the second.
        let _ = ENTERED.1.wait_timeout_while(entered, Duration::from_millis(500), |n| *n < 2).unwrap_or_else(|e| e.into_inner());
        ACTIVE.fetch_sub(1, Ordering::SeqCst);
    }

    fn pair(device: &Arc<UhdDevice>, a: fn(&UhdDevice), b: fn(&UhdDevice)) {
        ACTIVE.store(0, Ordering::SeqCst);
        MAX_ACTIVE.store(0, Ordering::SeqCst);
        *lock(&ENTERED.0) = 0;
        PROBE.store(true, Ordering::SeqCst);
        let start = Barrier::new(3);
        std::thread::scope(|scope| {
            for call in [a, b] {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    call(device);
                });
            }
            start.wait();
        });
        PROBE.store(false, Ordering::SeqCst);
        assert_eq!(*lock(&ENTERED.0), 2, "both calls entered the native boundary");
        assert_eq!(MAX_ACTIVE.load(Ordering::SeqCst), 1, "safe shared methods must serialize same-streamer native calls");
    }

    fn send(device: &UhdDevice) {
        device.tx_send(0, &[&[[0, 0]]], None, false, false, Duration::from_secs(1)).unwrap();
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_tx_streamer_send(_h: uhd_tx_streamer_handle, buffs: *mut *const c_void, n: usize, md: *mut uhd_tx_metadata_handle, _timeout: f64, sent: *mut usize) -> c_int {
        native_entry();
        drop_maps();
        SEND_CALLS.fetch_add(1, Ordering::SeqCst);
        // SAFETY: tx_send supplies live output, metadata and pointer-array slots. The
        // pointer array has the configured number of channels and metadata is test-owned.
        unsafe {
            *sent = n;
            if TX_CAPTURE.load(Ordering::SeqCst) {
                let channel_count = TX_CAPTURE_CHANNELS.load(Ordering::SeqCst);
                let metadata_handle = *md;
                let metadata = *metadata_handle.cast::<TxMetadata>();
                let channels: Vec<usize> = std::slice::from_raw_parts(buffs, channel_count).iter().map(|pointer| *pointer as usize).collect();
                // The literal bytes the native call would read: `n` sc16 samples (two little-endian i16 each) from every channel's pointer.
                let codes = channels.iter().map(|pointer| (0..n * 2).map(|i| (*pointer as *const i16).add(i).read_unaligned()).collect()).collect();
                lock(&TX_SEND_OBSERVATIONS).push(TxSendObservation { n, codes, vector: buffs as usize, channels, metadata });
            }
        }
        SEND_CODE.load(Ordering::SeqCst)
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_tx_metadata_make(handle: *mut uhd_tx_metadata_handle, has_time_spec: bool, full_secs: i64, frac_secs: f64, start_of_burst: bool, end_of_burst: bool) -> c_int {
        if handle.is_null() {
            return UHD_ERROR_NONE;
        }
        let metadata = Box::new(TxMetadata { has_time_spec, full_secs, frac_secs, start_of_burst, end_of_burst });
        // SAFETY: the caller supplies a live output slot and frees the returned handle once.
        unsafe {
            *handle = Box::into_raw(metadata).cast();
        }
        TX_METADATA_MAKES.fetch_add(1, Ordering::SeqCst);
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_tx_metadata_free(handle: *mut uhd_tx_metadata_handle) -> c_int {
        if handle.is_null() {
            return UHD_ERROR_NONE;
        }
        // SAFETY: every non-null test handle was allocated by `uhd_tx_metadata_make`.
        unsafe {
            if !(*handle).is_null() {
                drop(Box::from_raw((*handle).cast::<TxMetadata>()));
                *handle = std::ptr::null_mut();
                TX_METADATA_FREES.fetch_add(1, Ordering::SeqCst);
            }
        }
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn uhd_async_metadata_free(handle: *mut uhd_async_metadata_handle) -> c_int {
        TX_ASYNC_METADATA_FREES.fetch_add(1, Ordering::SeqCst);
        // SAFETY: the caller supplies a live handle slot; the stub does not inspect the opaque handle.
        unsafe {
            *handle = std::ptr::null_mut();
        }
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn uhd_tx_streamer_free(handle: *mut uhd_tx_streamer_handle) -> c_int {
        TX_STREAMER_FREES.fetch_add(1, Ordering::SeqCst);
        // SAFETY: the caller supplies a live handle slot; the stub does not inspect the opaque handle.
        unsafe {
            *handle = std::ptr::null_mut();
        }
        UHD_ERROR_NONE
    }

    fn dummy(channels: usize) -> Arc<UhdDevice> {
        let lost = Arc::new(AtomicBool::new(true));
        let mut tx = BTreeMap::new();
        tx.insert(
            0,
            Arc::new(TxStream { h: std::ptr::null_mut(), call: Mutex::new(()), md: std::ptr::null_mut(), pointers: Mutex::new(vec![std::ptr::null(); channels]), channels, lost: lost.clone() }),
        );
        let device = UhdDevice::new(std::ptr::null_mut(), "ffi-test-no-device", 200_000_000, lost);
        *lock(&device.tx) = tx;
        Arc::new(device)
    }

    #[test]
    fn uhd_tx_send_makes_metadata_per_call_and_reuses_pointer_vector() {
        let _test = lock(&TEST_LOCK);
        TX_METADATA_MAKES.store(0, Ordering::SeqCst);
        TX_METADATA_FREES.store(0, Ordering::SeqCst);
        lock(&TX_SEND_OBSERVATIONS).clear();
        let device = dummy(2);
        let (timed_0, timed_1) = ([[1, 0], [2, 0]], [[11, 0], [12, 0]]);
        let (continued_0, continued_1) = ([[3, 0], [4, 0]], [[13, 0], [14, 0]]);
        let (tail_0, tail_1) = ([[5, 0]], [[15, 0]]);
        TX_CAPTURE_CHANNELS.store(2, Ordering::SeqCst);
        TX_CAPTURE.store(true, Ordering::SeqCst);
        let timed = device.tx_send(0, &[&timed_0, &timed_1], Some(200_000_000), true, false, Duration::from_millis(1));
        let continued = device.tx_send(0, &[&continued_0, &continued_1], None, false, false, Duration::from_millis(1));
        let eob = device.tx_send(0, &[&tail_0, &tail_1], None, false, true, Duration::from_millis(1));
        TX_CAPTURE.store(false, Ordering::SeqCst);
        assert_eq!((timed.unwrap(), continued.unwrap(), eob.unwrap()), (2, 2, 1));
        let observations = lock(&TX_SEND_OBSERVATIONS).clone();
        assert_eq!(observations.len(), 3);
        assert!(observations.iter().all(|send| send.vector == observations[0].vector), "pointer-vector storage changed: {observations:?}");
        assert_eq!(
            observations.iter().map(|send| send.channels.clone()).collect::<Vec<_>>(),
            [vec![timed_0.as_ptr() as usize, timed_1.as_ptr() as usize], vec![continued_0.as_ptr() as usize, continued_1.as_ptr() as usize], vec![tail_0.as_ptr() as usize, tail_1.as_ptr() as usize],],
            "the reusable vector preserves logical channel order"
        );
        assert_eq!(observations[0].metadata, TxMetadata { has_time_spec: true, full_secs: 1, frac_secs: 0.0, start_of_burst: true, end_of_burst: false });
        assert_eq!(observations[1].metadata, TxMetadata { has_time_spec: false, full_secs: 0, frac_secs: 0.0, start_of_burst: false, end_of_burst: false });
        assert_eq!(observations[2].metadata, TxMetadata { has_time_spec: false, full_secs: 0, frac_secs: 0.0, start_of_burst: false, end_of_burst: true });
        assert_eq!(TX_METADATA_MAKES.load(Ordering::SeqCst), 3);
        assert_eq!(TX_METADATA_FREES.load(Ordering::SeqCst), 3, "each packet's metadata is freed once");
    }

    #[test]
    fn uhd_tx_stream_drop_frees_its_async_metadata_and_streamer() {
        let _test = lock(&TEST_LOCK);
        TX_METADATA_MAKES.store(0, Ordering::SeqCst);
        TX_METADATA_FREES.store(0, Ordering::SeqCst);
        TX_ASYNC_METADATA_FREES.store(0, Ordering::SeqCst);
        TX_STREAMER_FREES.store(0, Ordering::SeqCst);
        let stream = TxStream {
            h: 1usize as uhd_tx_streamer_handle,
            call: Mutex::new(()),
            md: 1usize as uhd_async_metadata_handle,
            pointers: Mutex::new(vec![std::ptr::null()]),
            lost: Arc::new(AtomicBool::new(false)),
            channels: 1,
        };
        drop(stream);
        assert_eq!(TX_ASYNC_METADATA_FREES.load(Ordering::SeqCst), 1);
        assert_eq!(TX_METADATA_FREES.load(Ordering::SeqCst), 0);
        assert_eq!(TX_STREAMER_FREES.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn uhd_tx_send_refuses_short_channels_before_c() {
        let _test = lock(&TEST_LOCK);
        let device = dummy(3);
        let long = vec![[0, 0]; 100];
        let short = [[0, 0]; 1];
        let longer = vec![[0, 0]; 101];
        for samples in [vec![&long[..], &short[..], &long[..]], vec![&long[..], &long[..], &short[..]], vec![&long[..], &[][..], &long[..]]] {
            SEND_CALLS.store(0, Ordering::SeqCst);
            assert!(device.tx_send(0, &samples, None, false, false, Duration::from_millis(1)).is_err());
            assert_eq!(SEND_CALLS.load(Ordering::SeqCst), 0, "short buffers must never reach C");
        }
        SEND_CALLS.store(0, Ordering::SeqCst);
        assert_eq!(device.tx_send(0, &[&long, &long, &longer], None, true, true, Duration::from_millis(1)).unwrap(), 100);
        assert_eq!(SEND_CALLS.load(Ordering::SeqCst), 1, "equal or longer buffers remain accepted");
        assert_eq!(device.tx_send(0, &[&[], &[], &[]], None, false, true, Duration::from_millis(1)).unwrap(), 0);
        assert!(device.tx_send(0, &[&long, &long], None, false, false, Duration::from_millis(1)).is_err());
    }
    #[test]
    fn uhd_safe_shared_device_serializes_send() {
        let _test = lock(&TEST_LOCK);
        pair(&dummy(1), send, send);
    }

    #[test]
    fn uhd_streams_are_looked_up_by_number() {
        // UR-2, design 33 D5: the device holds one streamer per stream number; a call on a
        // number with no streamer fails as UHD's does, and each streamer keeps its own
        // channel count and packet size (the fake's double is `src/device.rs`).
        let _test = lock(&TEST_LOCK);
        let device = dummy(1);
        let wave = [[0i16, 0]; 4];
        assert!(device.tx_send(1, &[&wave], None, false, false, Duration::from_millis(1)).is_err(), "no transmit streamer 1");
        assert!(device.tx_async(1, Duration::ZERO).unwrap().is_none());
        lock(&device.tx).insert(
            1,
            Arc::new(TxStream { h: std::ptr::null_mut(), call: Mutex::new(()), md: std::ptr::null_mut(), pointers: Mutex::new(vec![std::ptr::null(); 2]), channels: 2, lost: device.lost.clone() }),
        );
        assert!(device.tx_send(0, &[&wave, &wave], None, false, false, Duration::from_millis(1)).is_err(), "stream 0 has one channel");
        assert!(device.tx_send(1, &[&wave, &wave], None, false, false, Duration::from_millis(1)).is_ok(), "stream 1 has two");
        let mut md = std::ptr::null_mut();
        // SAFETY: made by real libuhd for rx_recv's metadata getters; the receive
        // replacement never dereferences the dummy streamer or sample pointers.
        unsafe {
            check(None, "uhd_rx_metadata_make", uhd_rx_metadata_make(&mut md), true).unwrap();
        }
        lock(&device.rx).insert(1, Arc::new(RxStream { h: std::ptr::null_mut(), call: Mutex::new(()), md, channels: 2, spp: 7, lost: device.lost.clone() }));
        assert_eq!(device.rx_packet_samples(1), 7);
        assert_eq!(device.rx_packet_samples(0), 0, "stream 0 has no receive streamer");
        assert!(matches!(device.rx_recv(0, 1, Duration::from_millis(1), false), RxRecv::Failed(_)));
        assert!(matches!(device.rx_recv(1, 1, Duration::from_millis(1), false), RxRecv::Timeout));
        // SAFETY: nothing else holds this metadata; the dummy streamer's Drop is skipped.
        unsafe {
            uhd_rx_metadata_free(&mut md);
        }
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_rx_streamer_recv(
        _h: uhd_rx_streamer_handle,
        buffs: *mut *mut c_void,
        n: usize,
        _md: *mut uhd_rx_metadata_handle,
        _timeout: f64,
        _one_packet: bool,
        received: *mut usize,
    ) -> c_int {
        native_entry();
        drop_maps();
        // SAFETY: rx_recv supplies a live output slot and one buffer pointer per channel, each holding `n` sc16 samples; a script writes its codes into them.
        unsafe {
            *received = 0;
            if let Some(script) = lock(&RX_SCRIPT).as_ref() {
                lock(&RX_REQUESTS).push(n);
                for (channel, codes) in script.codes.iter().enumerate() {
                    for (i, code) in codes.iter().enumerate().take(n) {
                        (*buffs.add(channel) as *mut Iq).add(i).write_unaligned(*code);
                    }
                }
                *received = script.codes[0].len().min(n);
            }
        }
        RX_RECV_CODE.load(Ordering::SeqCst)
    }

    /// What the replaced receive call returns when a test sets it: the codes for each channel.
    struct RxScript {
        codes: Vec<Vec<Iq>>,
    }
    static RX_SCRIPT: Mutex<Option<RxScript>> = Mutex::new(None);
    /// The requested sample count of each scripted call.
    static RX_REQUESTS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    /// The receive metadata's time spec; none by default, so a receive that returns samples reads "no time spec" unless a test scripts one.
    static RX_MD_TIME: Mutex<Option<(i64, f64)>> = Mutex::new(None);

    #[unsafe(no_mangle)]
    extern "C" fn uhd_rx_metadata_error_code(_h: uhd_rx_metadata_handle, error_code_out: *mut c_int) -> c_int {
        // SAFETY: rx_recv supplies a live output slot.
        unsafe { *error_code_out = UHD_RX_METADATA_ERROR_CODE_NONE };
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_rx_metadata_has_time_spec(_h: uhd_rx_metadata_handle, result_out: *mut bool) -> c_int {
        // SAFETY: rx_recv supplies a live output slot.
        unsafe { *result_out = lock(&RX_MD_TIME).is_some() };
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_rx_metadata_time_spec(_h: uhd_rx_metadata_handle, full_secs_out: *mut i64, frac_secs_out: *mut f64) -> c_int {
        let (full, frac) = lock(&RX_MD_TIME).unwrap_or((0, 0.0));
        // SAFETY: rx_recv supplies live output slots.
        unsafe {
            *full_secs_out = full;
            *frac_secs_out = frac;
        }
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_rx_streamer_issue_stream_cmd(_h: uhd_rx_streamer_handle, _cmd: *const uhd_stream_cmd_t) -> c_int {
        native_entry();
        drop_maps();
        CMD_CODE.load(Ordering::SeqCst)
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_set_thread_priority(priority: f32, realtime: bool) -> uhd_error {
        PRIORITY_CALLS.fetch_add(1, Ordering::SeqCst);
        *lock(&PRIORITY_ARGS) = Some((priority, realtime));
        PRIORITY_CODE.load(Ordering::SeqCst)
    }

    #[test]
    fn ur_23_f1_the_priority_call_is_uhd_s_realtime_half() {
        let _test = lock(&TEST_LOCK);
        PRIORITY_CALLS.store(0, Ordering::SeqCst);
        PRIORITY_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
        dummy(1).raise_thread_priority().unwrap();
        assert_eq!(PRIORITY_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(*lock(&PRIORITY_ARGS), Some((0.5f32, true)));
    }

    #[test]
    fn ur_23_f2_every_refusal_is_an_error_naming_the_call_and_the_code() {
        let _test = lock(&TEST_LOCK);
        for code in [UHD_ERROR_OS, 20, UHD_ERROR_RUNTIME] {
            PRIORITY_CODE.store(code, Ordering::SeqCst);
            let error = dummy(1).raise_thread_priority().unwrap_err();
            assert!(error.message.contains("uhd_set_thread_priority"), "{}", error.message);
            assert!(error.message.contains(&format!("UHD error {code}")), "{}", error.message);
            assert!(!error.lost, "a refused priority is not a lost device: {}", error.message);
        }
        PRIORITY_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_tx_streamer_recv_async_msg(_h: uhd_tx_streamer_handle, _md: *mut uhd_async_metadata_handle, _timeout: f64, valid: *mut bool) -> c_int {
        native_entry();
        drop_maps();
        // SAFETY: tx_async supplies a live output slot, and reads no metadata on false.
        unsafe {
            *valid = lock(&ASYNC_REPORT).is_some();
        }
        if ASYNC_ERROR.load(Ordering::SeqCst) { UHD_ERROR_IO } else { UHD_ERROR_NONE }
    }

    /// A scripted asynchronous message: `(event code, channel, time spec)`; none by default, so the receive says "no message".
    static ASYNC_REPORT: Mutex<Option<ScriptedAsync>> = Mutex::new(None);
    type ScriptedAsync = (c_int, usize, Option<(i64, f64)>);

    #[unsafe(no_mangle)]
    extern "C" fn uhd_async_metadata_event_code(_h: uhd_async_metadata_handle, event_code_out: *mut c_int) -> c_int {
        // SAFETY: tx_async supplies a live output slot.
        unsafe { *event_code_out = lock(&ASYNC_REPORT).map_or(0, |report| report.0) };
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_async_metadata_channel(_h: uhd_async_metadata_handle, channel_out: *mut usize) -> c_int {
        // SAFETY: tx_async supplies a live output slot.
        unsafe { *channel_out = lock(&ASYNC_REPORT).map_or(0, |report| report.1) };
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_async_metadata_has_time_spec(_h: uhd_async_metadata_handle, result_out: *mut bool) -> c_int {
        // SAFETY: tx_async supplies a live output slot.
        unsafe { *result_out = lock(&ASYNC_REPORT).is_some_and(|report| report.2.is_some()) };
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_async_metadata_time_spec(_h: uhd_async_metadata_handle, full_secs_out: *mut i64, frac_secs_out: *mut f64) -> c_int {
        let (full, frac) = lock(&ASYNC_REPORT).and_then(|report| report.2).unwrap_or((0, 0.0));
        // SAFETY: tx_async supplies live output slots.
        unsafe {
            *full_secs_out = full;
            *frac_secs_out = frac;
        }
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_tx_streamer_last_error(_h: uhd_tx_streamer_handle, buf: *mut c_char, len: usize) -> c_int {
        let text = b"ffi test: async message failed\0";
        // SAFETY: `text` reads the error into a buffer writable for `len` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr() as *const c_char, buf, text.len().min(len));
        }
        UHD_ERROR_NONE
    }

    #[test]
    fn uhd_tx_async_reports_a_failed_call_as_an_error() {
        // UR-3: a failed recv_async_msg is a DeviceError with its text, not "no report".
        let _test = lock(&TEST_LOCK);
        let device = dummy(1);
        assert!(device.tx_async(0, Duration::ZERO).unwrap().is_none());
        ASYNC_ERROR.store(true, Ordering::SeqCst);
        let error = device.tx_async(0, Duration::ZERO);
        ASYNC_ERROR.store(false, Ordering::SeqCst);
        let error = error.unwrap_err();
        assert!(error.lost, "UHD_ERROR_IO is the device's loss");
        assert!(error.message.starts_with("uhd_tx_streamer_recv_async_msg: UHD error"), "{}", error.message);
        assert!(error.message.ends_with("ffi test: async message failed"), "{}", error.message);
    }

    fn receive(device: &UhdDevice) {
        assert!(matches!(device.rx_recv(0, 1, Duration::from_secs(1), false), RxRecv::Timeout));
    }
    fn start(device: &UhdDevice) {
        device.rx_start(0, 0).unwrap();
    }
    fn report(device: &UhdDevice) {
        assert!(device.tx_async(0, Duration::from_secs(1)).unwrap().is_none());
    }

    fn rx_open(device: &UhdDevice) {
        device.rx_open(0, &[0]).unwrap();
    }
    fn rx_open_then_close(device: &UhdDevice) {
        device.rx_open(0, &[0]).unwrap();
        device.rx_close(0);
    }

    fn rx_dummy(lost: bool) -> Arc<UhdDevice> {
        Arc::new(UhdDevice::new(std::ptr::null_mut(), "ffi-rx-test-no-device", 200_000_000, Arc::new(AtomicBool::new(lost))))
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn uhd_rx_streamer_make(h: *mut uhd_rx_streamer_handle) -> c_int {
        if let code @ 1.. = MAKE_CODE.load(Ordering::SeqCst) {
            return code;
        }
        // SAFETY: the caller supplies a live output slot; the paired free stub owns this box.
        unsafe {
            *h = Box::into_raw(Box::new(0u8)) as uhd_rx_streamer_handle;
        }
        UHD_ERROR_NONE
    }

    /// The code the replaced streamer allocations, the transmit streamer's max-samples read, the async metadata make, the receive call, the send and the stream command answer;
    /// `0` is success (the transmit open's `get_tx_stream` answers `NO_CODE` as a failure, so a test of the calls after it sets `OPEN_STREAM_CODE` to 0).
    static MAKE_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    static TX_MAX_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    static ASYNC_MAKE_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    static RX_RECV_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    static SEND_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    static CMD_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    /// Whether the replaced runtime calls empty the device's streamer maps while they run, so that the calling thread holds the streamer's last `Arc`.
    static DROP_MAPS: AtomicBool = AtomicBool::new(false);

    fn drop_maps() {
        let device = PPS_DEVICE.load(Ordering::SeqCst);
        if DROP_MAPS.load(Ordering::SeqCst) && !device.is_null() {
            // SAFETY: the test's `PpsProbe` keeps this device alive until it clears the pointer.
            unsafe {
                lock(&(*device).rx).clear();
                lock(&(*device).tx).clear();
            }
        }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn uhd_tx_streamer_make(h: *mut uhd_tx_streamer_handle) -> c_int {
        if let code @ 1.. = MAKE_CODE.load(Ordering::SeqCst) {
            return code;
        }
        // SAFETY: the caller supplies a live output slot; the free stub does not read the handle.
        unsafe {
            *h = Box::into_raw(Box::new(0u8)) as uhd_tx_streamer_handle;
        }
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn uhd_tx_streamer_max_num_samps(_h: uhd_tx_streamer_handle, n: *mut usize) -> c_int {
        // SAFETY: the caller supplies a live output slot.
        unsafe { *n = 64 };
        TX_MAX_CODE.load(Ordering::SeqCst)
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn uhd_async_metadata_make(h: *mut uhd_async_metadata_handle) -> c_int {
        if let code @ 1.. = ASYNC_MAKE_CODE.load(Ordering::SeqCst) {
            return code;
        }
        // SAFETY: the caller supplies a live output slot; the free stub does not read the handle, and the stub receive never reports a message.
        unsafe { *h = Box::into_raw(Box::new(0u8)) as uhd_async_metadata_handle };
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn uhd_rx_streamer_free(h: *mut uhd_rx_streamer_handle) -> c_int {
        RX_STREAM_FREES.fetch_add(1, Ordering::SeqCst);
        // SAFETY: the test open stub allocated this handle once; the caller frees it once.
        unsafe {
            if !(*h).is_null() {
                drop(Box::from_raw(*h as *mut u8));
                *h = std::ptr::null_mut();
            }
        }
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn uhd_usrp_get_rx_stream(_usrp: uhd_usrp_handle, args: *mut uhd_stream_args_t, _h: uhd_rx_streamer_handle) -> c_int {
        native_entry();
        record_open_formats("rx", args);
        match OPEN_STREAM_CODE.load(Ordering::SeqCst) {
            NO_CODE if OPEN_STREAM_FAILS.load(Ordering::SeqCst) => UHD_ERROR_RUNTIME,
            NO_CODE => UHD_ERROR_NONE,
            code => code,
        }
    }

    /// The `(direction, cpu_format, otw_format)` of every stream open, in order, read from the stream args the native call was given.
    pub(super) static OPEN_FORMATS: Mutex<Vec<(&'static str, String, String)>> = Mutex::new(Vec::new());

    fn record_open_formats(direction: &'static str, args: *mut uhd_stream_args_t) {
        // SAFETY: rx_open and tx_open pass live stream args whose two format strings are NUL-terminated and outlive the call.
        let text = |pointer: *mut c_char| unsafe { std::ffi::CStr::from_ptr(pointer) }.to_string_lossy().into_owned();
        let (cpu, otw) = unsafe { (text((*args).cpu_format), text((*args).otw_format)) };
        lock(&OPEN_FORMATS).push((direction, cpu, otw));
    }

    /// Every test that opens a transmit streamer wants it to fail, so that no real graph is needed.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn uhd_usrp_get_tx_stream(_usrp: uhd_usrp_handle, args: *mut uhd_stream_args_t, _h: uhd_tx_streamer_handle) -> c_int {
        record_open_formats("tx", args);
        match OPEN_STREAM_CODE.load(Ordering::SeqCst) {
            NO_CODE => UHD_ERROR_RUNTIME,
            code => code,
        }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn uhd_rx_streamer_last_error(_h: uhd_rx_streamer_handle, buf: *mut c_char, len: usize) -> c_int {
        let text = b"ffi test: the rx streamer's text\0";
        // SAFETY: `buf` is writable for `len` bytes, as `text` passes it.
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr() as *const c_char, buf, text.len().min(len));
        }
        UHD_ERROR_NONE
    }

    #[test]
    fn uhd_a_failed_streamer_open_reads_its_text_from_the_streamer() {
        // UHD saves the error of `uhd_usrp_get_rx_stream` and `uhd_usrp_get_tx_stream` on the streamer's handle
        // (`UHD_SAFE_C_SAVE_ERROR(h_s, ...)`, usrp_c.cpp, v4.10.0.0), so the device handle's text is another call's.
        let _test = lock(&TEST_LOCK);
        OPEN_STREAM_FAILS.store(true, Ordering::SeqCst);
        let rx = rx_dummy(true).rx_open(0, &[0]);
        OPEN_STREAM_FAILS.store(false, Ordering::SeqCst);
        let tx = dummy(1).tx_open(0, &[0]);
        for (call, texts, error) in [("uhd_usrp_get_rx_stream", "the rx streamer's text", rx), ("uhd_usrp_get_tx_stream", "async message failed", tx)] {
            let error = error.unwrap_err();
            assert!(error.message.starts_with(&format!("{call}: UHD error 44: ")) && error.message.ends_with(texts), "{}", error.message);
            assert!(!error.message.contains("the usrp set failed"), "the device handle's text was read: {}", error.message);
        }
    }

    /// Opens one receive and one transmit stream through the real `rx_open` and `tx_open` and asserts the strings the native calls were given: `sc16` for the host and the wire
    /// (UR-3), each in its own field. Every data-call test below starts with it, so a wrong format fails here by name, before any stub reads a buffer.
    fn assert_open_formats() {
        lock(&OPEN_FORMATS).clear();
        OPEN_STREAM_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
        let device = rx_dummy(false);
        device.rx_open(0, &[0]).unwrap();
        device.tx_open(0, &[0]).unwrap();
        OPEN_STREAM_CODE.store(NO_CODE, Ordering::SeqCst);
        // The stub handles are not libuhd's: marked lost, the streams' drops free nothing.
        device.lost.store(true, Ordering::SeqCst);
        let opens = std::mem::take(&mut *lock(&OPEN_FORMATS));
        assert_eq!(opens, [("rx", HOST_CPU_FORMAT.to_owned(), OTW_FORMAT.to_owned()), ("tx", HOST_CPU_FORMAT.to_owned(), OTW_FORMAT.to_owned())]);
        assert_eq!(opens.iter().map(|(_, cpu, otw)| (cpu.as_str(), otw.as_str())).collect::<Vec<_>>(), [("sc16", "sc16"); 2], "the literal strings");
    }

    #[test]
    fn uhd_n74_stream_args_name_the_pairing_format() {
        let _test = lock(&TEST_LOCK);
        assert_open_formats();
    }

    #[test]
    fn uhd_n74_rx_recv_short_return_on_two_channels() {
        // UR-3: the call asks for 3 samples on two channels and the device returns 2 per channel: the lengths are the returned count, the codes are each channel's own at the sc16 stride,
        // and the tick is the metadata's time spec.
        let _test = lock(&TEST_LOCK);
        assert_open_formats();
        let device = rx_dummy(false);
        device.rx_open(0, &[0, 1]).unwrap();
        lock(&RX_REQUESTS).clear();
        *lock(&RX_SCRIPT) = Some(RxScript { codes: vec![vec![[1, -1], [32767, -32768]], vec![[2, -2], [-32767, 16384]]] });
        *lock(&RX_MD_TIME) = Some((1, 0.5));
        let got = device.rx_recv(0, 3, Duration::from_millis(1), false);
        device.lost.store(true, Ordering::SeqCst);
        *lock(&RX_SCRIPT) = None;
        *lock(&RX_MD_TIME) = None;
        assert_eq!(*lock(&RX_REQUESTS), [3], "the request count");
        let RxRecv::Samples { first_tick, samples } = got else { panic!("{got:?}") };
        assert_eq!(first_tick, from_time_spec(1, 0.5, 200_000_000).unwrap());
        assert_eq!(samples, vec![vec![[1, -1], [32767, -32768]], vec![[2, -2], [-32767, 16384]]], "two samples each, not three");
    }

    #[test]
    fn uhd_n74_tx_send_reads_literal_sc16_bytes_of_two_channels() {
        // UR-3: the native send reads `n` sc16 samples (4 bytes each) from each channel's pointer, at a nonzero slice offset, the second channel's pointer its own.
        let _test = lock(&TEST_LOCK);
        assert_open_formats();
        lock(&TX_SEND_OBSERVATIONS).clear();
        let device = dummy(2);
        // A sentinel sample beyond each sent slice, so a pointer that is off by one reads in bounds and fails the codes, not the allocation.
        let a = [[1i16, -1], [2, -2], [3, -3], [77, 77]];
        let b = [[4096i16, -4096], [-32768, 32767], [5, 6], [88, 88]];
        TX_CAPTURE_CHANNELS.store(2, Ordering::SeqCst);
        TX_CAPTURE.store(true, Ordering::SeqCst);
        let sent = device.tx_send(0, &[&a[1..3], &b[1..3]], None, false, false, Duration::from_millis(1));
        TX_CAPTURE.store(false, Ordering::SeqCst);
        assert_eq!(sent.unwrap(), 2);
        let observed = lock(&TX_SEND_OBSERVATIONS).clone();
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].n, 2);
        assert_eq!(observed[0].codes, vec![vec![2, -2, 3, -3], vec![-32768, 32767, 5, 6]]);
        assert_eq!(observed[0].channels, [a[1..3].as_ptr() as usize, b[1..3].as_ptr() as usize], "each channel's own pointer, at the offset");
    }

    #[test]
    fn uhd_n74_tx_async_reports_a_burst_ack_with_its_channel_position() {
        // UR-3: a positive `BurstAck` carries the channel position and its time spec's tick, and the event code maps to `BurstAck`.
        let _test = lock(&TEST_LOCK);
        assert_open_formats();
        *lock(&ASYNC_REPORT) = Some((UHD_ASYNC_METADATA_EVENT_CODE_BURST_ACK, 1, Some((1, 0.5))));
        let report = dummy(2).tx_async(0, Duration::ZERO);
        *lock(&ASYNC_REPORT) = None;
        let report = report.unwrap().expect("a report");
        assert_eq!(report.code, TxCode::BurstAck);
        assert_eq!(report.channel, 1, "the channel position");
        assert_eq!(report.tick, Some(300_000_000), "1.5 s at 200 MHz");
    }

    #[test]
    fn uhd_47_is_lost_only_at_the_two_stream_opens() {
        // UR-29: `UHD_ERROR_EXCEPT` counts as a lost device at `uhd_usrp_get_rx_stream` and `uhd_usrp_get_tx_stream` alone; the streamer calls that
        // share their `streaming` flag, and the device handle's, keep the rule they had.
        let lost = |call: &str, code: uhd_error, streaming: bool| check_with(None, call, code, streaming, || "text".to_owned()).unwrap_err().lost;
        for call in ["uhd_usrp_get_rx_stream", "uhd_usrp_get_tx_stream"] {
            assert!(lost(call, UHD_ERROR_EXCEPT, true), "{call}: 47 is lost at a stream open");
            assert!(lost(call, UHD_ERROR_RUNTIME, true), "{call}: 44 stays lost");
        }
        for call in ["uhd_rx_streamer_max_num_samps", "uhd_tx_streamer_max_num_samps", "uhd_tx_streamer_send", "uhd_tx_streamer_recv_async_msg", "uhd_rx_streamer_recv", "uhd_usrp_get_time_now"] {
            assert!(!lost(call, UHD_ERROR_EXCEPT, true), "{call}: 47 is not lost off the stream opens");
            assert!(!lost(call, UHD_ERROR_EXCEPT, false), "{call}: nor without `streaming`");
            assert!(lost(call, UHD_ERROR_RUNTIME, true), "{call}: 44 on a streaming call stays lost");
            assert!(!lost(call, UHD_ERROR_RUNTIME, false), "{call}: and is not lost without `streaming`");
            for code in [UHD_ERROR_IO, UHD_ERROR_USB, UHD_ERROR_OS] {
                assert!(lost(call, code, false), "{call}: {code} is lost anywhere");
            }
        }
        assert!(check_with(None, "uhd_usrp_get_tx_stream", UHD_ERROR_NONE, true, || "text".to_owned()).is_ok());
    }

    #[test]
    fn uhd_47_at_a_stream_open_is_a_lost_device() {
        // UR-29: through the real `rx_open` and `tx_open`, which name the two calls the rule is keyed on.
        let _test = lock(&TEST_LOCK);
        for (code, lost) in [(UHD_ERROR_EXCEPT, true), (UHD_ERROR_RUNTIME, true), (UHD_ERROR_IO, true), (20, false)] {
            OPEN_STREAM_CODE.store(code, Ordering::SeqCst);
            let rx = rx_dummy(true).rx_open(0, &[0]);
            let tx = dummy(1).tx_open(0, &[0]);
            OPEN_STREAM_CODE.store(NO_CODE, Ordering::SeqCst);
            for (call, error) in [("uhd_usrp_get_rx_stream", rx), ("uhd_usrp_get_tx_stream", tx)] {
                let error = error.unwrap_err();
                assert!(error.message.starts_with(&format!("{call}: UHD error {code}: ")), "{}", error.message);
                assert_eq!(error.lost, lost, "{call}: code {code}");
            }
        }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn uhd_rx_streamer_max_num_samps(_h: uhd_rx_streamer_handle, n: *mut usize) -> c_int {
        // SAFETY: the caller supplies a live output slot.
        unsafe {
            *n = 64;
        }
        match MAX_SAMPS_CODE.load(Ordering::SeqCst) {
            NO_CODE => UHD_ERROR_NONE,
            code => code,
        }
    }

    /// The code the replaced `uhd_rx_streamer_max_num_samps` answers; `NO_CODE` leaves success.
    static MAX_SAMPS_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(NO_CODE);

    #[test]
    fn uhd_a_lost_answer_at_a_streamer_creation_call_marks_the_device_before_the_half_made_streamer_is_dropped() {
        // UR-29: `rx_open` and `tx_open` return through a temporary streamer whose drop frees it; a `lost: true` answer from a creation call must mark the device first, so the drop keeps the handles. The dummies have no handle: each device is marked lost again before any assertion, so the mutant cannot free it.
        let _test = lock(&TEST_LOCK);
        let mut seen = Vec::new();
        for (what, open, max, lost) in [("get_rx_stream", UHD_ERROR_IO, NO_CODE, true), ("max_num_samps", NO_CODE, UHD_ERROR_IO, true), ("get_rx_stream refused, not lost", 20, NO_CODE, false)] {
            RX_STREAM_FREES.store(0, Ordering::SeqCst);
            OPEN_STREAM_CODE.store(open, Ordering::SeqCst);
            MAX_SAMPS_CODE.store(max, Ordering::SeqCst);
            let device = rx_dummy(false);
            let error = device.rx_open(0, &[0]).unwrap_err();
            seen.push((what, lost, error.lost, device.lost.swap(true, Ordering::SeqCst), RX_STREAM_FREES.load(Ordering::SeqCst)));
        }
        TX_STREAMER_FREES.store(0, Ordering::SeqCst);
        OPEN_STREAM_CODE.store(UHD_ERROR_IO, Ordering::SeqCst);
        MAX_SAMPS_CODE.store(NO_CODE, Ordering::SeqCst);
        let device = rx_dummy(false);
        let error = device.tx_open(0, &[0]).unwrap_err();
        seen.push(("get_tx_stream", true, error.lost, device.lost.swap(true, Ordering::SeqCst), TX_STREAMER_FREES.load(Ordering::SeqCst)));
        OPEN_STREAM_CODE.store(NO_CODE, Ordering::SeqCst);
        for (what, lost, answered_lost, marked, frees) in seen {
            assert_eq!((answered_lost, marked), (lost, lost), "{what}");
            assert_eq!(frees, usize::from(!lost), "{what}: a lost device's half-made streamer is kept, a refusal's is freed");
        }
    }

    #[test]
    fn uhd_close_drops_its_map_reference_but_an_in_flight_arc_keeps_the_streamer() {
        let _test = lock(&TEST_LOCK);
        RX_STREAM_FREES.store(0, Ordering::SeqCst);
        let device = rx_dummy(false);
        device.rx_open(0, &[0]).unwrap();
        let held = lock(&device.rx).get(&0).unwrap().clone();
        assert_eq!(Arc::strong_count(&held), 2, "the map and the call hold the streamer");
        device.rx_close(0);
        assert!(lock(&device.rx).get(&0).is_none(), "close removed the map entry");
        assert_eq!(Arc::strong_count(&held), 1, "the in-flight call still owns the streamer");
        assert_eq!(RX_STREAM_FREES.load(Ordering::SeqCst), 0);
        drop(held);
        assert_eq!(RX_STREAM_FREES.load(Ordering::SeqCst), 1);
        std::mem::forget(device);
    }

    #[test]
    fn uhd_stream_close_and_open_compete_under_the_control_mutex() {
        let _test = lock(&TEST_LOCK);
        let device = rx_dummy(true);
        pair(&device, rx_open_then_close, rx_open);
        let streams = lock(&device.rx);
        assert!(streams.len() <= 1, "one stream number has at most one map entry");
        drop(streams);
        device.rx_open(0, &[0]).unwrap();
        assert!(lock(&device.rx).contains_key(&0));
        device.rx_close(0);
        assert!(lock(&device.rx).is_empty());
        std::mem::forget(device);
    }

    #[test]
    fn uhd_safe_shared_device_serializes_receive_and_reports() {
        let _test = lock(&TEST_LOCK);
        let device = dummy(1);
        let mut md = std::ptr::null_mut();
        // SAFETY: made by real libuhd for rx_recv's metadata getters; the receive
        // replacement never dereferences the dummy streamer or sample pointers.
        unsafe {
            check(None, "uhd_rx_metadata_make", uhd_rx_metadata_make(&mut md), true).unwrap();
        }
        lock(&device.rx).insert(0, Arc::new(RxStream { h: std::ptr::null_mut(), call: Mutex::new(()), md, channels: 1, spp: 1, lost: device.lost.clone() }));
        pair(&device, receive, receive);
        pair(&device, receive, start);
        pair(&device, send, report);
        pair(&device, report, report);
        // SAFETY: every worker has joined; no further receive call uses this metadata.
        unsafe {
            uhd_rx_metadata_free(&mut md);
        }
        // Dummy handles are marked lost, so their Drop path never frees metadata again.
    }

    /// The subdev spec calls, replaced for this test binary as the streamer calls above:
    /// UHD's real make allocates the handle before it parses the markup and leaves it
    /// allocated when the parse fails (`subdev_spec_c.cpp:31-36`), and a free is no witness
    /// in this process (`uhd_subdev_spec_free` stores NULL, `:38`). `SUBDEV_MADE` and
    /// `SUBDEV_FREED` count every path's allocation and frees, `SUBDEV_SET_FAILS` makes the
    /// set fail as a device error would, and the substitutions end with this binary. The
    /// replacement refuses a token of three or more `:`-parts, as UHD does
    /// (`subdev_spec.cpp:58-59`), which is the refusal the test's markup meets.
    static SUBDEV_MADE: AtomicUsize = AtomicUsize::new(0);
    static SUBDEV_FREED: AtomicUsize = AtomicUsize::new(0);
    static SUBDEV_SET_FAILS: AtomicBool = AtomicBool::new(false);

    #[unsafe(no_mangle)]
    extern "C" fn uhd_subdev_spec_make(h: *mut uhd_subdev_spec_handle, markup: *const c_char) -> uhd_error {
        // SAFETY: `h` is a live output slot and `markup` the caller's C string, as in UHD.
        let malformed = unsafe { CStr::from_ptr(markup) }.to_string_lossy().split(' ').filter(|token| !token.is_empty()).any(|token| token.split(':').count() > 2);
        SUBDEV_MADE.fetch_add(1, Ordering::SeqCst);
        // SAFETY: the caller's slot is written once, with the handle its free takes back.
        unsafe { *h = Box::into_raw(Box::new(0usize)) as uhd_subdev_spec_handle };
        if malformed { UHD_ERROR_RUNTIME } else { UHD_ERROR_NONE }
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_subdev_spec_free(h: *mut uhd_subdev_spec_handle) -> uhd_error {
        // SAFETY: `h` is the caller's live handle variable, and the handle was made above; as
        // in UHD, the free stores NULL, so a second free through the slot deletes nothing.
        unsafe {
            if !(*h).is_null() {
                SUBDEV_FREED.fetch_add(1, Ordering::SeqCst);
                drop(Box::from_raw(*h as *mut usize));
                *h = std::ptr::null_mut();
            }
        }
        UHD_ERROR_NONE
    }

    /// The replaced setters' answer: an error while `SUBDEV_SET_FAILS` says so, else success
    /// (the dummy device holds no usrp a real setter could call).
    fn subdev_set_fails() -> uhd_error {
        if SUBDEV_SET_FAILS.load(Ordering::SeqCst) { UHD_ERROR_RUNTIME } else { UHD_ERROR_NONE }
    }

    /// The transmit spec the replaced reader answers (`rp2_u22`, `rp2_u24` set it and put it back).
    pub(super) static TX_SPEC: Mutex<String> = Mutex::new(String::new());

    /// The receive spec the replaced reader answers (`rx3_a10`).
    pub(super) static RX_SPEC: Mutex<String> = Mutex::new(String::new());

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_get_tx_subdev_spec(_h: uhd_usrp_handle, _mboard: usize, _spec: uhd_subdev_spec_handle) -> uhd_error {
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_get_rx_subdev_spec(_h: uhd_usrp_handle, _mboard: usize, spec: uhd_subdev_spec_handle) -> uhd_error {
        // SAFETY: `spec` is the `Box<usize>` `uhd_subdev_spec_make` above allocated; 1 marks it for the text reader.
        unsafe { *(spec as *mut usize) = 1 };
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_subdev_spec_to_string(h: uhd_subdev_spec_handle, out: *mut c_char, len: usize) -> uhd_error {
        // SAFETY: a handle made above (null never reaches here from the production reads).
        let rx = !h.is_null() && unsafe { *(h as *const usize) } == 1;
        let spec = lock(if rx { &RX_SPEC } else { &TX_SPEC });
        let spec = if spec.is_empty() { "A:0 B:0" } else { spec.as_str() };
        let n = spec.len().min(len.saturating_sub(1));
        // SAFETY: `out` is writable for `len` bytes, as UHD's caller gives it.
        unsafe {
            std::ptr::copy_nonoverlapping(spec.as_ptr().cast::<c_char>(), out, n);
            *out.add(n) = 0;
        }
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_set_rx_subdev_spec(_h: uhd_usrp_handle, _spec: uhd_subdev_spec_handle, _mboard: usize) -> uhd_error {
        subdev_set_fails()
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_set_tx_subdev_spec(_h: uhd_usrp_handle, _spec: uhd_subdev_spec_handle, _mboard: usize) -> uhd_error {
        subdev_set_fails()
    }

    /// The replaced error-text reader: the dummy device's usrp handle is null, where UHD's
    /// own reader dereferences it, and only the replaced setters above can fail here.
    /// U4 sets `LAST_ERROR_PROBE` so that this stub records whether its caller still held
    /// the device's control mutex, and meets U4's second thread; every other test leaves it
    /// clear and this stub unchanged.
    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_last_error(_h: uhd_usrp_handle, buf: *mut c_char, len: usize) -> uhd_error {
        if LAST_ERROR_PROBE.load(Ordering::SeqCst) {
            record_pps_lock("last_error");
            let (meet, probe) = (lock(&PPS_MEET).clone(), lock(&PPS_OTHER).take());
            if let (Some(meet), Some(probe)) = (meet, probe) {
                // The other thread probes the mutex while this thread is parked here, so its
                // answer is taken while the caller holds the lock or has lost it: no race.
                meet.wait();
                *lock(&PPS_OTHER_HELD) = Some(probe.recv().unwrap_or(false));
            }
        }
        let text = b"ffi test: the usrp set failed\0";
        // SAFETY: `buf` is writable for `len` bytes, as `text` passes it.
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr() as *const c_char, buf, text.len().min(len));
        }
        UHD_ERROR_NONE
    }

    #[test]
    fn uhd_a_subdev_spec_is_freed_once_on_every_path() {
        // UR-3: `set_subdev_spec` frees its spec handle on every path exactly once — after the
        // set, the handle `uhd_subdev_spec_make` allocated before it refused the markup, and
        // a failed set's —, which the replaced calls count here (the real ones leave no
        // witness in this process). `tests/uhd_api.rs` runs the real make and free.
        let _test = lock(&TEST_LOCK);
        let device = dummy(1);
        let counts = || (SUBDEV_MADE.load(Ordering::SeqCst), SUBDEV_FREED.load(Ordering::SeqCst));
        let reset = || {
            SUBDEV_MADE.store(0, Ordering::SeqCst);
            SUBDEV_FREED.store(0, Ordering::SeqCst);
        };
        reset();
        device.set_subdev_spec(Dir::Rx, "A:0").unwrap();
        assert_eq!(counts(), (1, 1), "an accepted spec is made and freed once after the set");
        reset();
        let error = device.set_subdev_spec(Dir::Rx, "A:0:1").unwrap_err();
        assert!(error.message.starts_with("uhd_subdev_spec_make: UHD error "), "{}", error.message);
        assert_eq!(counts(), (1, 1), "the handle a refused make allocated is freed once");
        reset();
        SUBDEV_SET_FAILS.store(true, Ordering::SeqCst);
        let error = device.set_subdev_spec(Dir::Tx, "A:0").unwrap_err();
        SUBDEV_SET_FAILS.store(false, Ordering::SeqCst);
        assert!(error.message.starts_with("uhd_usrp_set_tx_subdev_spec: UHD error 44: ffi test: the usrp set failed"), "{}", error.message);
        assert_eq!(counts(), (1, 1), "the spec of a failed set is freed once");
    }

    // ---------------------------------------------------------------- the PPS calls (UR-3)
    //
    // `uhd_usrp_get_time_last_pps` and `uhd_usrp_set_time_next_pps` are replaced for this
    // test binary as the streamer calls above. Each test scripts the answer with the statics
    // below and resets them first; the stubs record the arguments the production code passed
    // and, when `PPS_DEVICE` names a device (U4), whether the caller held its control mutex
    // while the C call ran and while the error text was read.

    /// The `mboard` each replaced getter was called with.
    static PPS_GET_MBOARDS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    /// The `(full, frac, mboard)` each replaced setter was called with.
    static PPS_SET_ARGS: Mutex<Vec<(i64, f64, usize)>> = Mutex::new(Vec::new());
    /// The `(full, frac, mboard)` each replaced `uhd_usrp_set_time_now` was called with.
    static TIME_NOW_SET_ARGS: Mutex<Vec<(i64, f64, usize)>> = Mutex::new(Vec::new());
    /// The `(full, frac)` the replaced getter writes when its scripted call succeeds.
    static PPS_GET_ANSWER: Mutex<(i64, f64)> = Mutex::new((0, 0.0));
    /// The code both replaced calls answer.
    static PPS_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(UHD_ERROR_NONE);
    /// The device whose control mutex the replaced calls check (U4), or null.
    static PPS_DEVICE: std::sync::atomic::AtomicPtr<UhdDevice> = std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
    /// Whether the shared `uhd_usrp_last_error` stub checks the control mutex: U4's probe alone.
    static LAST_ERROR_PROBE: AtomicBool = AtomicBool::new(false);
    /// `(call, held)` per replaced call of U4: true = the caller held the control mutex.
    static PPS_LOCK_RECORDS: Mutex<Vec<(&'static str, bool)>> = Mutex::new(Vec::new());
    /// The rendezvous U4's second thread meets inside the last-error stub, while the caller still holds the lock.
    static PPS_MEET: Mutex<Option<Arc<Barrier>>> = Mutex::new(None);
    /// The other thread's `try_lock` answer at that rendezvous, sent to the last-error stub.
    static PPS_OTHER: Mutex<Option<std::sync::mpsc::Receiver<bool>>> = Mutex::new(None);
    /// What the other thread saw: true = the caller held the control mutex while the error text was read.
    static PPS_OTHER_HELD: Mutex<Option<bool>> = Mutex::new(None);

    fn reset_pps() {
        lock(&PPS_GET_MBOARDS).clear();
        lock(&PPS_SET_ARGS).clear();
        lock(&TIME_NOW_SET_ARGS).clear();
        *lock(&PPS_GET_ANSWER) = (0, 0.0);
        PPS_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
        lock(&PPS_LOCK_RECORDS).clear();
        *lock(&PPS_MEET) = None;
        lock(&PPS_OTHER).take();
        *lock(&PPS_OTHER_HELD) = None;
        LAST_ERROR_PROBE.store(false, Ordering::SeqCst);
    }

    /// Whether the calling thread is inside a section holding `PPS_DEVICE`'s control mutex,
    /// which the test keeps alive; records the answer under `call`.
    fn record_pps_lock(call: &'static str) -> Option<bool> {
        let device = PPS_DEVICE.load(Ordering::SeqCst);
        if device.is_null() {
            return None;
        }
        // SAFETY: the test's `PpsProbe` keeps this device alive until it clears the pointer.
        let held = unsafe { (*device).control.try_lock().is_err() };
        lock(&PPS_LOCK_RECORDS).push((call, held));
        Some(held)
    }

    /// Keeps `PPS_DEVICE`'s referent alive and clears the pointer on every path, a panic included.
    struct PpsProbe {
        _device: Arc<UhdDevice>,
    }

    impl PpsProbe {
        fn new(device: &Arc<UhdDevice>) -> PpsProbe {
            PPS_DEVICE.store(Arc::as_ptr(device) as *mut UhdDevice, Ordering::SeqCst);
            PpsProbe { _device: device.clone() }
        }
    }

    impl Drop for PpsProbe {
        fn drop(&mut self) {
            PPS_DEVICE.store(std::ptr::null_mut(), Ordering::SeqCst);
        }
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_get_time_last_pps(_h: uhd_usrp_handle, mboard: usize, full: *mut i64, frac: *mut f64) -> uhd_error {
        lock(&PPS_GET_MBOARDS).push(mboard);
        record_pps_lock("getter");
        let code = PPS_CODE.load(Ordering::SeqCst);
        if code == UHD_ERROR_NONE {
            let (whole, part) = *lock(&PPS_GET_ANSWER);
            // SAFETY: the caller supplies both output slots.
            unsafe {
                *full = whole;
                *frac = part;
            }
        }
        code
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_set_time_next_pps(_h: uhd_usrp_handle, full_secs: i64, frac_secs: f64, mboard: usize) -> uhd_error {
        lock(&PPS_SET_ARGS).push((full_secs, frac_secs, mboard));
        record_pps_lock("setter");
        PPS_CODE.load(Ordering::SeqCst)
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_set_time_now(_h: uhd_usrp_handle, full_secs: i64, frac_secs: f64, mboard: usize) -> uhd_error {
        lock(&TIME_NOW_SET_ARGS).push((full_secs, frac_secs, mboard));
        record_pps_lock("now");
        PPS_CODE.load(Ordering::SeqCst)
    }

    /// The code and the count the replaced channel-count calls answer: rx and tx answer `COUNT_ANSWER` and `COUNT_ANSWER + 1`.
    static COUNT_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(UHD_ERROR_NONE);
    static COUNT_ANSWER: AtomicUsize = AtomicUsize::new(0);

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_get_rx_num_channels(_h: uhd_usrp_handle, out: *mut usize) -> uhd_error {
        // SAFETY: the caller supplies the output slot.
        unsafe { *out = COUNT_ANSWER.load(Ordering::SeqCst) };
        COUNT_CODE.load(Ordering::SeqCst)
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_get_tx_num_channels(_h: uhd_usrp_handle, out: *mut usize) -> uhd_error {
        // SAFETY: the caller supplies the output slot.
        unsafe { *out = COUNT_ANSWER.load(Ordering::SeqCst) + 1 };
        COUNT_CODE.load(Ordering::SeqCst)
    }

    #[test]
    fn ur_03_uhd_channels_answers_the_count_and_a_failed_read_is_the_error_not_0() {
        // UR-2, UR-3: a read UHD refuses is the call's error with the class's `lost` (IO is a loss, RUNTIME is not), never a count of 0 the Bundle would cache as "no channel".
        let _test = lock(&TEST_LOCK);
        reset_pps();
        let device = dummy(1);
        COUNT_ANSWER.store(3, Ordering::SeqCst);
        COUNT_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
        assert_eq!((device.channels(Dir::Rx).unwrap(), device.channels(Dir::Tx).unwrap()), (3, 4));
        for (code, lost) in [(UHD_ERROR_RUNTIME, false), (UHD_ERROR_IO, true)] {
            COUNT_CODE.store(code, Ordering::SeqCst);
            for (dir, name) in [(Dir::Rx, "uhd_usrp_get_rx_num_channels"), (Dir::Tx, "uhd_usrp_get_tx_num_channels")] {
                assert_pps_error(name, code, lost, &device.channels(dir).unwrap_err());
            }
        }
        COUNT_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
    }

    #[test]
    fn uhd_a_call_that_answers_lost_marks_the_device_lost_and_one_that_does_not_marks_nothing() {
        // UR-29: the one place a device call is classified marks the device, so a `UhdDevice` dropped after any `lost: true` answer (a count read, a PPS call) is kept, not freed on a dead link.
        let _test = lock(&TEST_LOCK);
        reset_pps();
        let device = dummy(1);
        for (code, lost) in [(UHD_ERROR_RUNTIME, false), (UHD_ERROR_IO, true)] {
            // The dummy has no handle: it must be dropped marked lost whatever the mutant did, so the flag is read, then set again, before any assertion.
            let mut seen = Vec::new();
            for call in ["a count read", "a PPS read"] {
                device.lost.store(false, Ordering::SeqCst);
                COUNT_CODE.store(code, Ordering::SeqCst);
                PPS_CODE.store(code, Ordering::SeqCst);
                if call == "a count read" {
                    device.channels(Dir::Rx).unwrap_err()
                } else {
                    device.time_last_pps().unwrap_err()
                };
                seen.push((call, device.lost.swap(true, Ordering::SeqCst)));
            }
            for (call, marked) in seen {
                assert_eq!(marked, lost, "{call} answering {code}");
            }
        }
        COUNT_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
    }

    /// What the replaced open-path calls answer, and how many handles `uhd_usrp_free` was given: `open`'s ffi tests set them, and no other test calls these.
    static OPEN_CLOCK_CODE: AtomicI32Code = AtomicI32Code::new(UHD_ERROR_NONE);
    static OPEN_MAKE_CODE: AtomicI32Code = AtomicI32Code::new(UHD_ERROR_NONE);
    static OPEN_CLOCK_VALUE: Mutex<f64> = Mutex::new(200_000_000.0);
    pub(super) static USRP_FREES: AtomicUsize = AtomicUsize::new(0);
    pub(super) static USRP_MAKES: AtomicUsize = AtomicUsize::new(0);
    static PP_CODE: AtomicI32Code = AtomicI32Code::new(UHD_ERROR_NONE);

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_make(h: *mut uhd_usrp_handle, _args: *const c_char) -> uhd_error {
        // A failed make writes no handle (`OPEN_MAKE_CODE`, UR-5h's make case).
        USRP_MAKES.fetch_add(1, Ordering::SeqCst);
        let code = OPEN_MAKE_CODE.load(Ordering::SeqCst);
        if code == UHD_ERROR_NONE {
            // SAFETY: the caller supplies the output slot; the handle is never dereferenced by the stubs or by the code under test before it is kept or freed.
            unsafe { *h = 0x10 as uhd_usrp_handle };
        }
        code
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_get_master_clock_rate(_h: uhd_usrp_handle, _mboard: usize, out: *mut f64) -> uhd_error {
        // SAFETY: the caller supplies the output slot.
        unsafe { *out = *lock(&OPEN_CLOCK_VALUE) };
        OPEN_CLOCK_CODE.load(Ordering::SeqCst)
    }

    /// The Replay handles the native layer held each time `uhd_usrp_free` ran (`rp2_u07`, `rp2_u08`: the handle is freed before the device), and the code a time read answers (`answers`).
    pub(super) static LIVE_AT_USRP_FREE: Mutex<Vec<i64>> = Mutex::new(Vec::new());
    /// How many `args` were live each time `uhd_usrp_free` ran (`rp2_k05`: a kept device is freed only when none of its `args` lives).
    pub(super) static LIVE_ARGS_AT_USRP_FREE: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    pub(super) static TIME_NOW_CODE: AtomicI32Code = AtomicI32Code::new(UHD_ERROR_NONE);

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_free(_h: *mut uhd_usrp_handle) -> uhd_error {
        USRP_FREES.fetch_add(1, Ordering::SeqCst);
        lock(&LIVE_AT_USRP_FREE).push(replay_live_handles());
        lock(&LIVE_ARGS_AT_USRP_FREE).push(lock(&super::LIVE).len());
        UHD_ERROR_NONE
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_get_time_now(_h: uhd_usrp_handle, _mboard: usize, full: *mut i64, frac: *mut f64) -> uhd_error {
        // SAFETY: the caller supplies both outputs.
        unsafe {
            *full = 0;
            *frac = 0.0;
        }
        TIME_NOW_CODE.load(Ordering::SeqCst)
    }

    #[unsafe(no_mangle)]
    extern "C" fn uhd_usrp_get_pp_string(_h: uhd_usrp_handle, out: *mut c_char, len: usize) -> uhd_error {
        if PP_CODE.load(Ordering::SeqCst) == UHD_ERROR_NONE && len > 3 {
            // SAFETY: the caller's buffer holds `len + 1` bytes.
            unsafe { std::ptr::copy_nonoverlapping(c"pp".as_ptr(), out, 3) };
        }
        PP_CODE.load(Ordering::SeqCst)
    }

    #[test]
    fn uhd_open_keeps_the_handle_when_the_clock_read_answers_lost_and_frees_it_when_it_does_not() {
        // UR-3, UR-29: a lost answer after `uhd_usrp_make` succeeded leaves the handle unfreed (a free on a dead link ends the process) and kept, so a later open of the same `args` can reclaim it;
        // a refusal that is not a loss (a failed non-loss read, a rate that is not whole hertz) frees it once.
        let _test = lock(&TEST_LOCK);
        let cases: [(&str, i32, f64, usize, bool); 4] = [
            ("ffi-test-open-io", UHD_ERROR_IO, 200_000_000.0, 0, true),
            ("ffi-test-open-runtime", UHD_ERROR_RUNTIME, 200_000_000.0, 1, false),
            ("ffi-test-open-fraction", UHD_ERROR_NONE, 0.5, 1, false),
            ("ffi-test-open-zero", UHD_ERROR_NONE, 0.0, 1, false),
        ];
        let mut seen = Vec::new();
        for (args, code, value, _, _) in cases {
            USRP_FREES.store(0, Ordering::SeqCst);
            OPEN_CLOCK_CODE.store(code, Ordering::SeqCst);
            *lock(&OPEN_CLOCK_VALUE) = value;
            let refused = UhdDevice::open(args).err();
            let kept = lock(&KEPT).iter().any(|k| k.args == args && k.lost.load(Ordering::SeqCst));
            seen.push((args, refused, USRP_FREES.load(Ordering::SeqCst), kept));
            lock(&KEPT).retain(|k| k.args != args);
        }
        OPEN_CLOCK_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
        *lock(&OPEN_CLOCK_VALUE) = 200_000_000.0;
        for ((args, refused, frees, kept), (_, _, _, want_frees, want_kept)) in seen.into_iter().zip(cases) {
            assert!(refused.as_ref().is_some_and(|e| e.message.contains("UR-3: the master clock rate")), "{args}: refused");
            assert_eq!(refused.is_some_and(|e| e.lost), want_kept, "{args}: the refusal is a loss exactly when the handle is kept");
            assert_eq!((frees, kept), (want_frees, want_kept), "{args}: handles freed, and kept marked lost");
        }
    }

    #[test]
    fn uhd_open_carries_the_make_s_class_and_frees_nothing() {
        // UR-4, UR-5h: a failed `uhd_usrp_make` leaves no handle to free or keep; its refusal is `lost` exactly when the classifier says so, so the runtime marks the devices it opened before.
        let _test = lock(&TEST_LOCK);
        let mut seen = Vec::new();
        for code in [UHD_ERROR_IO, UHD_ERROR_RUNTIME] {
            USRP_FREES.store(0, Ordering::SeqCst);
            OPEN_MAKE_CODE.store(code, Ordering::SeqCst);
            let refused = UhdDevice::open("ffi-test-make").err();
            seen.push((code, refused, USRP_FREES.load(Ordering::SeqCst), lock(&KEPT).iter().any(|k| k.args == "ffi-test-make")));
        }
        OPEN_MAKE_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
        for (code, refused, frees, kept) in seen {
            let refused = refused.expect("the make failed");
            assert!(refused.message.starts_with("uhd_usrp_make: UHD error "), "{code}: {}", refused.message);
            assert_eq!((refused.lost, frees, kept), (code == UHD_ERROR_IO, 0, false), "{code}: lost, handles freed, kept");
        }
    }

    #[test]
    fn uhd_describe_classifies_the_pp_string_read_and_writes_null_for_a_failed_one() {
        // UR-2, UR-30: `describe` cannot fail, but a pretty-print read that answers `lost` marks the device like any other call, and the field is `null` whatever the class; a good read is the text.
        let _test = lock(&TEST_LOCK);
        reset_pps();
        let device = dummy(1);
        COUNT_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
        COUNT_ANSWER.store(1, Ordering::SeqCst);
        let mut seen = Vec::new();
        for code in [UHD_ERROR_NONE, UHD_ERROR_RUNTIME, UHD_ERROR_IO] {
            device.lost.store(false, Ordering::SeqCst);
            PP_CODE.store(code, Ordering::SeqCst);
            let described = device.describe();
            seen.push((code, described["pp_string"].clone(), device.lost.swap(true, Ordering::SeqCst)));
        }
        PP_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
        assert_eq!(seen[0], (UHD_ERROR_NONE, serde_json::json!("pp"), false), "a good read is the text and marks nothing");
        assert_eq!(seen[1], (UHD_ERROR_RUNTIME, serde_json::Value::Null, false), "a failed read that is not a loss is null and marks nothing");
        assert_eq!(seen[2], (UHD_ERROR_IO, serde_json::Value::Null, true), "a lost read is null and marks the device");
    }

    type AtomicI32Code = std::sync::atomic::AtomicI32;

    /// One case of the streamer test: a name, what the call answered, whether the device was marked by it, and how many streamers were freed.
    type StreamerCase = (&'static str, bool, bool, usize);

    fn reset_streamer_stubs() {
        for code in [&MAKE_CODE, &TX_MAX_CODE, &ASYNC_MAKE_CODE, &RX_RECV_CODE, &SEND_CODE, &CMD_CODE] {
            code.store(0, Ordering::SeqCst);
        }
        OPEN_STREAM_CODE.store(NO_CODE, Ordering::SeqCst);
        MAX_SAMPS_CODE.store(NO_CODE, Ordering::SeqCst);
        ASYNC_ERROR.store(false, Ordering::SeqCst);
        DROP_MAPS.store(false, Ordering::SeqCst);
        RX_STREAM_FREES.store(0, Ordering::SeqCst);
        TX_STREAMER_FREES.store(0, Ordering::SeqCst);
    }

    #[test]
    fn uhd_a_lost_answer_at_any_streamer_call_marks_the_device_before_any_streamer_is_dropped() {
        // UR-29: every call that makes or runs a streamer answers through the one classifier, which marks the device before it returns a loss: at both allocations, the transmit
        // max-samples read, the async metadata setup, the receive call, a send, an async read and a stream command. The runtime cases make the calling thread's `Arc` the streamer's
        // last (the stub empties the maps), so an unmarked device would free the streamer on the way out. The dummies have no handle: each is marked again before any assertion.
        let _test = lock(&TEST_LOCK);
        let probe_device = |device: &Arc<UhdDevice>| PpsProbe::new(device);
        let mut seen: Vec<StreamerCase> = Vec::new();
        let mut record = |name: &'static str, device: &Arc<UhdDevice>, lost: bool, frees: usize| seen.push((name, lost, device.lost.swap(true, Ordering::SeqCst), frees));
        // The creation calls.
        type Open = fn(&UhdDevice) -> Result<(), DeviceError>;
        let creation: [(&str, Open, &AtomicI32Code); 4] = [
            ("uhd_rx_streamer_make", |d| d.rx_open(0, &[0]), &MAKE_CODE),
            ("uhd_tx_streamer_make", |d| d.tx_open(0, &[0]), &MAKE_CODE),
            ("uhd_tx_streamer_max_num_samps", |d| d.tx_open(0, &[0]), &TX_MAX_CODE),
            ("uhd_async_metadata_make", |d| d.tx_open(0, &[0]), &ASYNC_MAKE_CODE),
        ];
        for (name, open, code) in creation {
            reset_streamer_stubs();
            OPEN_STREAM_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
            code.store(UHD_ERROR_IO, Ordering::SeqCst);
            let device = rx_dummy(false);
            let error = open(&device).unwrap_err();
            let frees = RX_STREAM_FREES.load(Ordering::SeqCst) + TX_STREAMER_FREES.load(Ordering::SeqCst);
            record(name, &device, error.lost, frees);
        }
        // The runtime calls, each on a device whose streamer the call holds the last `Arc` of.
        reset_streamer_stubs();
        let device = rx_dummy(false);
        device.rx_open(0, &[0]).unwrap();
        let _probe = probe_device(&device);
        DROP_MAPS.store(true, Ordering::SeqCst);
        RX_RECV_CODE.store(UHD_ERROR_IO, Ordering::SeqCst);
        let lost = matches!(device.rx_recv(0, 1, Duration::from_millis(1), false), RxRecv::Failed(ref error) if error.lost);
        record("uhd_rx_streamer_recv", &device, lost, RX_STREAM_FREES.load(Ordering::SeqCst));
        drop(_probe);
        reset_streamer_stubs();
        let device = rx_dummy(false);
        device.rx_open(0, &[0]).unwrap();
        let _probe = probe_device(&device);
        DROP_MAPS.store(true, Ordering::SeqCst);
        CMD_CODE.store(UHD_ERROR_IO, Ordering::SeqCst);
        let error = device.rx_start(0, 0).unwrap_err();
        record("uhd_rx_streamer_issue_stream_cmd", &device, error.lost, RX_STREAM_FREES.load(Ordering::SeqCst));
        drop(_probe);
        for name in ["uhd_tx_streamer_send", "uhd_tx_streamer_recv_async_msg"] {
            reset_streamer_stubs();
            let device = dummy(1);
            device.lost.store(false, Ordering::SeqCst);
            let _probe = probe_device(&device);
            DROP_MAPS.store(true, Ordering::SeqCst);
            let error = if name == "uhd_tx_streamer_send" {
                SEND_CODE.store(UHD_ERROR_IO, Ordering::SeqCst);
                device.tx_send(0, &[&[[0; 2]]], None, true, true, Duration::from_millis(1)).unwrap_err()
            } else {
                ASYNC_ERROR.store(true, Ordering::SeqCst);
                device.tx_async(0, Duration::ZERO).unwrap_err()
            };
            record(name, &device, error.lost, TX_STREAMER_FREES.load(Ordering::SeqCst));
            drop(_probe);
        }
        reset_streamer_stubs();
        for (name, answered_lost, marked, frees) in seen {
            assert_eq!((answered_lost, marked), (true, true), "{name}: the loss is answered and the device marked by that answer");
            assert_eq!(frees, 0, "{name}: no streamer is freed on the lost device");
        }
    }

    #[test]
    fn uhd_every_uhd_return_code_is_classified_by_check_with() {
        // UR-29: one function classifies UHD's codes and marks the device on a loss; a new call that classifies on its own (a `lost` of its own, a second `matches!` on the codes, a
        // UHD call whose code goes nowhere) fails here. A call passes when it is an argument of a `check*(` on its own line, releases or reads text (the name rules below), or is
        // named in the list below, whose entries return a value that cannot fail or whose code is classified by the caller that reads it. This is a text scan, not a proof: it cannot
        // see a call made through a macro, a code held in a variable and classified later, or a call split over lines; and the list is a review point, not a guarantee.
        const PASSED_ON_OR_RELEASED: &[&str] = &[
            "uhd_string_vector_size",
            "uhd_string_vector_at",
            "uhd_usrp_get_time_now",
            "uhd_get_version_string",
            "uhd_usrp_get_rx_num_channels",
            "uhd_usrp_get_tx_num_channels",
            "uhd_usrp_get_rx_subdev_name",
            "uhd_usrp_get_tx_subdev_name",
            "uhd_subdev_spec_to_string",
            "uhd_usrp_get_rx_antenna",
            "uhd_usrp_get_tx_antenna",
            "uhd_rx_streamer_recv",
            "uhd_tx_streamer_recv_async_msg",
        ];
        let source = include_str!("uhd.rs");
        let production = &source[..source.find("#[cfg(test)]\nmod ffi_tests").expect("the test module")];
        assert_eq!(production.matches("check_with(").count(), 6, "the classifier's definition and the five wrappers (check, check_rx, check_tx, check_usrp, check_replay) are the only users");
        assert_eq!(production.matches("matches!(code, UHD_ERROR_IO").count(), 1, "one place decides `lost` from a code");
        assert_eq!(production.matches("UHD_ERROR_IO").count(), 2, "the constant and the classifier use it, nothing else");
        let mut offenders = Vec::new();
        for line in production.lines() {
            let code = line.trim().replace(" (", "(");
            if code.starts_with("//") || code.starts_with("pub fn") || code.starts_with("pub const") {
                continue;
            }
            let mut rest = code.as_str();
            while let Some(at) = rest.find("uhd_") {
                let (_, tail) = rest.split_at(at);
                let before = &code[..code.len() - tail.len()];
                rest = &tail[4..];
                let name_len = tail.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(tail.len());
                let name = &tail[..name_len];
                if !tail[name_len..].starts_with('(') || before.ends_with('"') || before.ends_with("fn ") {
                    continue;
                }
                let release_or_read =
                    name.ends_with("_free") || name.ends_with("_last_error") || name.starts_with("uhd_rx_metadata_") || name.starts_with("uhd_async_metadata_") && !name.ends_with("_make");
                let argument_of_check = ["check(", "check_rx(", "check_tx(", "check_usrp(", "check_with("].iter().any(|check| before.contains(check));
                if !(argument_of_check || release_or_read || PASSED_ON_OR_RELEASED.contains(&name)) {
                    offenders.push(format!("{name}: {code}"));
                }
            }
        }
        assert!(offenders.is_empty(), "a UHD call whose code is not classified by `check_with`: {offenders:#?}");
    }

    #[test]
    fn ur_03_uhd_time_last_pps_call_shape() {
        // UR-3: the getter's mboard is second (0), and its `(full, frac)` is that many
        // master-clock ticks with the fraction rounded; a wrong rate, a wrong mboard or a
        // dropped fraction shows in the tick count.
        let _test = lock(&TEST_LOCK);
        reset_pps();
        let device = dummy(1);
        for ((full, frac), expected) in [((3i64, 0.5), 3 * 200_000_000 + 100_000_000), ((0, 0.0), 0), ((-1, 0.25), -200_000_000 + 50_000_000)] {
            *lock(&PPS_GET_ANSWER) = (full, frac);
            assert_eq!(device.time_last_pps().unwrap(), expected, "full {full}, frac {frac}");
        }
        assert_eq!(*lock(&PPS_GET_MBOARDS), [0, 0, 0], "the getter's mboard argument");
        assert!(lock(&PPS_SET_ARGS).is_empty(), "the getter made no setter call");
    }

    #[test]
    fn ur_03_uhd_set_time_next_pps_call_shape() {
        // UR-3: the setter's mboard is last (0), and a tick is sent as `full = t / mcr`,
        // `frac = (t mod mcr) / mcr`. A `full` passed in `mboard`'s place would be recorded
        // as 3, and a dropped fraction as 0.0.
        let _test = lock(&TEST_LOCK);
        reset_pps();
        let device = dummy(1);
        device.set_time_next_pps(3 * 200_000_000 + 50_000_000).unwrap();
        device.set_time_next_pps(-200_000_000).unwrap();
        assert_eq!(*lock(&PPS_SET_ARGS), [(3, 0.25, 0), (-1, 0.0, 0)], "the setter's arguments");
        assert!(lock(&PPS_GET_MBOARDS).is_empty(), "the setter made no getter call");
    }

    #[test]
    fn ur_03_uhd_set_time_now_call_shape() {
        // UR-3: the immediate setter's mboard is last (0) and a tick is sent as `full = t / mcr`, `frac = (t mod mcr) / mcr`: a `full` passed in `mboard`'s place would be recorded as 3,
        // a dropped fraction as 0.0, and ticks passed as seconds as a huge `full`.
        let _test = lock(&TEST_LOCK);
        reset_pps();
        let device = dummy(1);
        device.set_time_now(3 * 200_000_000 + 50_000_000).unwrap();
        device.set_time_now(0).unwrap();
        assert_eq!(*lock(&TIME_NOW_SET_ARGS), [(3, 0.25, 0), (0, 0.0, 0)], "the setter's arguments");
        assert!(lock(&PPS_SET_ARGS).is_empty() && lock(&PPS_GET_MBOARDS).is_empty(), "no PPS call was made");
    }

    fn assert_pps_error(call: &str, code: uhd_error, lost: bool, error: &DeviceError) {
        assert!(error.message.contains(call), "{}", error.message);
        assert!(error.message.contains(&format!("UHD error {code}")), "{}", error.message);
        assert!(error.message.contains("ffi test: the usrp set failed"), "the handle's text: {}", error.message);
        assert_eq!(error.lost, lost, "{call} with code {code}: {}", error.message);
        assert_eq!(error.device, None, "{call}: a leaf's error names no device");
    }

    #[test]
    fn ur_03_uhd_pps_calls_report_the_handles_error_text_and_keep_lost() {
        // UR-3: RUNTIME and EXCEPT are not a loss, IO is; the three calls read the text from the
        // handle they were made on, and a leaf names no device in its error.
        let _test = lock(&TEST_LOCK);
        reset_pps();
        let device = dummy(1);
        for (code, lost) in [(UHD_ERROR_RUNTIME, false), (UHD_ERROR_EXCEPT, false), (UHD_ERROR_IO, true)] {
            PPS_CODE.store(code, Ordering::SeqCst);
            assert_pps_error("uhd_usrp_get_time_last_pps", code, lost, &device.time_last_pps().unwrap_err());
            assert_pps_error("uhd_usrp_set_time_next_pps", code, lost, &device.set_time_next_pps(0).unwrap_err());
            assert_pps_error("uhd_usrp_set_time_now", code, lost, &device.set_time_now(0).unwrap_err());
        }
    }

    #[test]
    fn uhd_pps_calls_hold_the_control_mutex_through_the_error_read() {
        // UR-3: the three calls hold the device's control mutex through the C call and the
        // error-text read. Each replaced stub records the mutex's state from the calling
        // thread (`try_lock` fails while it is held); a second thread meets the error-text
        // stub at a barrier and probes the mutex while that stub's thread is parked (so its
        // answer is not a race), then takes it once the call released it.
        let _test = lock(&TEST_LOCK);
        reset_pps();
        let device = dummy(1);
        let _probe = PpsProbe::new(&device);
        LAST_ERROR_PROBE.store(true, Ordering::SeqCst);
        PPS_CODE.store(UHD_ERROR_RUNTIME, Ordering::SeqCst);
        for round in 0..20 {
            for call in ["getter", "setter", "now"] {
                lock(&PPS_LOCK_RECORDS).clear();
                *lock(&PPS_OTHER_HELD) = None;
                let meet = Arc::new(Barrier::new(2));
                *lock(&PPS_MEET) = Some(meet.clone());
                let (probe, probes) = std::sync::mpsc::channel::<bool>();
                *lock(&PPS_OTHER) = Some(probes);
                let other = {
                    let device = device.clone();
                    std::thread::spawn(move || {
                        meet.wait();
                        let probed = match device.control.try_lock() {
                            Ok(guard) => {
                                drop(guard);
                                false
                            }
                            Err(_) => true,
                        };
                        let _ = probe.send(probed);
                        // Blocks while the call holds the mutex; the join below ends only once it was released.
                        let _held = lock(&device.control);
                    })
                };
                let (name, error) = match call {
                    "getter" => ("uhd_usrp_get_time_last_pps", device.time_last_pps().map(|_| ())),
                    "setter" => ("uhd_usrp_set_time_next_pps", device.set_time_next_pps(0)),
                    _ => ("uhd_usrp_set_time_now", device.set_time_now(0)),
                };
                assert!(error.unwrap_err().message.contains(name), "round {round}: {call}");
                other.join().unwrap();
                *lock(&PPS_MEET) = None;
                assert_eq!(*lock(&PPS_LOCK_RECORDS), [(call, true), ("last_error", true)], "round {round}: {call}");
                assert_eq!(*lock(&PPS_OTHER_HELD), Some(true), "round {round}: the other thread found the mutex held while {call}'s text was read");
            }
        }
        LAST_ERROR_PROBE.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod replay_tests {
    //! UR-3b: the native Replay layer and its ownership, without a device (sub-step 2a-5). The C++ gives these tests a recording substitute for UHD
    //! (`ezsdr_replay_selftest_*`): the production functions run their real guards, bounds and marshalling on it, and `UhdDevice::replay_open_from` runs
    //! the real open sequence on a handle the test hands it. Serialised on `ffi_tests::TEST_LOCK`: the native counters are process-global.

    use super::ffi_tests::{LIVE_ARGS_AT_USRP_FREE, LIVE_AT_USRP_FREE, NO_CODE, OPEN_FORMATS, OPEN_STREAM_CODE, RX_SPEC, TEST_LOCK, TIME_NOW_CODE, TX_SPEC, USRP_FREES, USRP_MAKES};
    use super::*;
    use std::sync::mpsc;

    const MCR: u64 = 200_000_000;

    fn text(buffer: &[u8]) -> String {
        let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
        String::from_utf8_lossy(&buffer[..end]).into_owned()
    }

    /// A native call's code and text.
    fn run(call: impl FnOnce(*mut c_char, usize) -> c_int) -> (c_int, String) {
        let mut buffer = [0u8; 512];
        let code = call(buffer.as_mut_ptr().cast(), buffer.len());
        (code, text(&buffer))
    }

    fn substitute() -> *mut ffi::ezsdr_replay {
        let mut raw: *mut ffi::ezsdr_replay = std::ptr::null_mut();
        // SAFETY: one writable output and a buffer.
        let (code, message) = run(|e, n| unsafe { ffi::ezsdr_replay_selftest_handle(&mut raw, e, n) });
        assert_eq!((code, message.as_str()), (0, ""));
        raw
    }

    fn ctl(h: *mut ffi::ezsdr_replay, command: &str) {
        let command = CString::new(command).unwrap();
        // SAFETY: a live substitute handle and a NUL-terminated command.
        let (code, message) = run(|e, n| unsafe { ffi::ezsdr_replay_selftest_ctl(h, command.as_ptr(), e, n) });
        assert_eq!((code, message.as_str()), (0, ""), "{command:?}");
    }

    fn log(h: *mut ffi::ezsdr_replay) -> Vec<String> {
        let mut buffer = vec![0u8; 1 << 16];
        // SAFETY: a live substitute handle and a writable buffer.
        let code = unsafe { ffi::ezsdr_replay_selftest_log(h, buffer.as_mut_ptr().cast(), buffer.len()) };
        assert_eq!(code, 0);
        text(&buffer).lines().map(str::to_owned).collect()
    }

    fn blocked(h: *mut ffi::ezsdr_replay) -> i32 {
        let mut n = 0;
        // SAFETY: a live substitute handle.
        assert_eq!(unsafe { ffi::ezsdr_replay_selftest_blocked(h, &mut n) }, 0);
        n
    }

    /// (calls, live, frees) of the native layer.
    fn stats() -> (i64, i64, i64) {
        let (mut calls, mut live, mut frees) = (0, 0, 0);
        // SAFETY: three writable outputs.
        unsafe { ffi::ezsdr_replay_selftest_stats(&mut calls, &mut live, &mut frees) };
        (calls, live, frees)
    }

    fn free(h: &mut *mut ffi::ezsdr_replay) {
        // SAFETY: `h` is a handle slot of this layer or null.
        let (code, _) = run(|e, n| unsafe { ffi::ezsdr_replay_free(h, e, n) });
        assert_eq!(code, 0);
    }

    /// A substitute whose registers were read, as `open` leaves one.
    fn ready() -> *mut ffi::ezsdr_replay {
        let h = substitute();
        let (mut mem, mut word, mut ports) = (0u64, 0u32, 0usize);
        // SAFETY: a live handle and three outputs.
        let (code, _) = run(|e, n| unsafe { ffi::ezsdr_replay_info(h, &mut mem, &mut word, &mut ports, e, n) });
        assert_eq!((code, mem, word, ports), (0, 1 << 30, 8, 2));
        h
    }

    /// An unmarked device over a stub usrp handle (`uhd_usrp_free` and the time read are the stubs of `ffi_tests`).
    fn fresh(args: &str) -> UhdDevice {
        UhdDevice::new(0x10 as uhd_usrp_handle, args, MCR, Arc::new(AtomicBool::new(false)))
    }

    fn tx(slot: usize, tx_channel: usize) -> ReplayRole {
        ReplayRole::Tx { slot, tx_channel }
    }

    fn rx(slot: usize, frontend: usize, rx_channel: usize) -> ReplayRole {
        ReplayRole::Rx { slot, frontend, rx_channel }
    }

    /// Port 0 transmits on slot 0 and port 1 on slot 1 (under the stub's default `A:0 B:0`), as a play and a send need.
    fn both() -> [ReplayRole; 2] {
        [tx(0, 0), tx(1, 1)]
    }

    /// The device with its Replay block opened on a substitute for `both()`; `script` runs on the substitute before the open (`fail info 47`, ...).
    fn opened(device: &UhdDevice, script: &[&str]) -> Result<ReplayInfo, DeviceError> {
        opened_as(device, &both(), script)
    }

    fn opened_as(device: &UhdDevice, roles: &[ReplayRole], script: &[&str]) -> Result<ReplayInfo, DeviceError> {
        device.replay_open_from(roles, |_| {
            let h = substitute();
            for command in script {
                ctl(h, command);
            }
            Ok(h)
        })
    }

    fn raw_of(device: &UhdDevice) -> *mut ffi::ezsdr_replay {
        device.replay_slot().unwrap().raw
    }

    /// Drops the device (freed, or kept when it is lost) and forgets what it kept, so no later test finds it.
    fn forget<D: std::borrow::Borrow<UhdDevice>>(device: D) {
        let args = device.borrow().args.clone();
        drop(device);
        lock(&KEPT).retain(|k| k.args != args);
    }

    fn play(port: usize, at: Option<i64>, eob: bool) -> ReplayPlay {
        ReplayPlay { port, offset_bytes: 64, buffer_bytes: 128, num_samps: 32, at, eob }
    }

    #[test]
    fn rp2_u01_every_function_answers_a_code_and_a_message_on_an_empty_handle() {
        let _test = lock(&TEST_LOCK);
        let mut h: *mut ffi::ezsdr_replay = std::ptr::null_mut();
        // SAFETY: one writable output.
        assert_eq!(run(|e, n| unsafe { ffi::ezsdr_replay_selftest_empty(&mut h, e, n) }).0, 0);
        let mut out = [ffi::ezsdr_replay_report::default(); 2];
        let (mut a, mut b, mut c, mut d, mut n) = (0u64, 0u32, 0usize, 0u64, 0usize);
        let iq = [0i16; 2];
        let mut text = [0u8; 16];
        // SAFETY: each call is given an empty handle (no backend) and live outputs; the native layer refuses before touching a backend.
        let calls: Vec<(&str, (c_int, String))> = unsafe {
            vec![
                ("info", run(|e, l| ffi::ezsdr_replay_info(h, &mut a, &mut b, &mut c, e, l))),
                ("build", run(|e, l| ffi::ezsdr_replay_build(h, &1, &0, &0, 1, &mut 0, &mut c, e, l))),
                ("rx_start", run(|e, l| ffi::ezsdr_replay_rx_start(h, 0, 2, 0, 0.0, e, l))),
                ("recv", run(|e, l| ffi::ezsdr_replay_recv(h, 0, [0i16; 2].as_mut_ptr(), 1, 0.0, &mut Default::default(), e, l))),
                ("record_poll", run(|e, l| ffi::ezsdr_replay_record_poll(h, &mut 0, 1, &mut c, e, l))),
                ("rx_stop", run(|e, l| ffi::ezsdr_replay_rx_stop(h, 0, 1, e, l))),
                ("routes", run(|e, l| ffi::ezsdr_replay_routes(h, text.as_mut_ptr().cast(), text.len(), e, l))),
                ("record", run(|e, l| ffi::ezsdr_replay_record(h, 0, 0, 8, e, l))),
                ("send", run(|e, l| ffi::ezsdr_replay_send(h, 0, iq.as_ptr(), 1, 0.0, &mut c, e, l))),
                ("fullness", run(|e, l| ffi::ezsdr_replay_fullness(h, 0, &mut d, e, l))),
                ("restart", run(|e, l| ffi::ezsdr_replay_restart(h, 0, e, l))),
                ("play", run(|e, l| ffi::ezsdr_replay_play(h, 0, 0, 8, 2, 0, 0, 0.0, 1, e, l))),
                ("stop", run(|e, l| ffi::ezsdr_replay_stop(h, 0, e, l))),
                ("poll", run(|e, l| ffi::ezsdr_replay_poll(h, out.as_mut_ptr(), 2, &mut n, e, l))),
            ]
        };
        for (name, (code, message)) in calls {
            assert_eq!(code, 43, "{name}: value_error, not a crash");
            assert!(message.contains("not open"), "{name}: {message}");
        }
        let before = stats().2;
        free(&mut h);
        assert!(h.is_null() && stats().2 == before + 1, "an empty handle is freed too");
    }

    #[test]
    fn rp2_u02_every_exception_kind_is_caught_and_coded() {
        let _test = lock(&TEST_LOCK);
        for (kind, code) in [(0, 30), (1, 47), (2, 43), (3, 70), (4, 100), (5, 60)] {
            // SAFETY: a buffer.
            let (got, message) = run(|e, n| unsafe { ffi::ezsdr_replay_selftest_throw(kind, e, n) });
            assert_eq!(got, code, "kind {kind}: {message}");
            assert!(!message.is_empty(), "kind {kind}: a text");
        }
        // SAFETY: a buffer.
        assert_eq!(run(|e, n| unsafe { ffi::ezsdr_replay_selftest_throw(4, e, n) }).1, "Unrecognized exception");
        // An `op_failed` from a function that is not `play` is UHD's 47 (the FIFO-full answer belongs to `play` alone), through a real function's guard.
        let mut h = ready();
        ctl(h, "fail stop 47");
        // SAFETY: a live handle.
        let (code, message) = run(|e, n| unsafe { ffi::ezsdr_replay_stop(h, 0, e, n) });
        assert_eq!(code, 47);
        assert!(message.contains("scripted failure"), "{message}");
        free(&mut h);
    }

    #[test]
    fn rp2_u03_the_guard_is_in_every_function() {
        let source = include_str!("../cpp/replay.cpp");
        let header = include_str!("../cpp/replay.h");
        let rust = include_str!("uhd.rs");
        let rust = &rust[..rust.find("#[cfg(test)]\nmod ffi_tests").expect("the test module")];
        // No production code reaches the test support but the live-handle count.
        assert_eq!(rust.matches("ffi::ezsdr_replay_selftest_").count(), 1, "production code calls one selftest function");
        assert!(rust.contains("ffi::ezsdr_replay_selftest_stats(&mut calls, &mut live, &mut frees)"), "and it is `stats`");
        let definitions: Vec<&str> = source.split("EZSDR_REPLAY_API int ").skip(1).collect();
        for definition in &definitions {
            let body = &definition[definition.find("{\n").expect("a body") + 2..];
            assert!(body.trim_start().starts_with("EZSDR_GUARD("), "the first statement of {}", &definition[..40]);
        }
        let declared = header.lines().filter(|l| l.starts_with("int ezsdr_replay_")).count();
        let rust_declared = rust.matches("pub fn ezsdr_replay_").count();
        assert_eq!((definitions.len(), declared, rust_declared), (25, 25, 25), "one definition, one declaration and one Rust declaration of each function");
    }

    #[test]
    fn rp2_u04_a_message_longer_than_the_buffer_is_truncated_with_a_nul() {
        let _test = lock(&TEST_LOCK);
        // "scripted failure" is 16 bytes; the array is the canary: a write past `errlen` shows in it.
        for (errlen, expected) in [(8usize, b"scripte\0".as_slice()), (1, b"\0"), (0, b"")] {
            let mut canary = [0xAAu8; 16];
            // SAFETY: the array is writable for 16 bytes and `errlen` is at most that.
            let code = unsafe { ffi::ezsdr_replay_selftest_throw(3, canary.as_mut_ptr().cast(), errlen) };
            assert_eq!(code, 70);
            assert_eq!(&canary[..errlen], expected, "errlen {errlen}");
            assert!(canary[errlen..].iter().all(|b| *b == 0xAA), "errlen {errlen}: nothing past the length is written: {canary:?}");
        }
    }

    /// The C type of a header declaration as the Rust declaration spells it.
    fn rust_type(c: &str) -> Result<&'static str, String> {
        Ok(match c.trim() {
            "int" => "c_int",
            "const char*" => "*const c_char",
            "char*" => "*mut c_char",
            "size_t" => "usize",
            "size_t*" => "*mut usize",
            "const size_t*" => "*const usize",
            "const int32_t*" => "*const i32",
            "uint64_t" => "u64",
            "uint64_t*" => "*mut u64",
            "uint32_t*" => "*mut u32",
            "int32_t" => "i32",
            "int32_t*" => "*mut i32",
            "int16_t*" => "*mut i16",
            "ezsdr_replay_packet*" => "*mut ezsdr_replay_packet",
            "int64_t" => "i64",
            "int64_t*" => "*mut i64",
            "double" => "f64",
            "const int16_t*" => "*const i16",
            "ezsdr_replay*" => "*mut ezsdr_replay",
            "ezsdr_replay**" => "*mut *mut ezsdr_replay",
            "ezsdr_replay_report*" => "*mut ezsdr_replay_report",
            other => return Err(format!("no Rust type for the C type `{other}`")),
        })
    }

    /// `name -> (parameter types, return type)` of every function of `cpp/replay.h`, in the Rust spelling.
    fn header_functions(header: &str) -> Result<Vec<(String, Vec<&'static str>)>, String> {
        let mut functions = Vec::new();
        for line in header.lines().filter(|l| l.starts_with("int ezsdr_replay_")) {
            let (name, rest) = line["int ".len()..].split_once('(').ok_or("a declaration without `(`")?;
            let params = rest.strip_suffix(");").ok_or("a declaration without `);`")?;
            let mut types = Vec::new();
            for param in params.split(',') {
                let param = param.trim();
                let split = param.rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).ok_or("a parameter without a type")?;
                types.push(rust_type(&param[..=split])?);
            }
            functions.push((name.to_owned(), types));
        }
        Ok(functions)
    }

    /// The same from the Rust block: every `pub fn ezsdr_replay_*` of `mod ffi`, parameter types in order.
    fn rust_functions(rust: &str) -> Vec<(String, Vec<String>, String)> {
        let mut functions = Vec::new();
        let mut rest = rust;
        while let Some(at) = rest.find("pub fn ezsdr_replay_") {
            rest = &rest[at + "pub fn ".len()..];
            let end = rest.find(';').expect("a declaration ends in `;`");
            let declaration = rest[..end].split_whitespace().collect::<Vec<_>>().join(" ");
            let (name, tail) = declaration.split_once('(').unwrap();
            let (params, ret) = tail.rsplit_once(')').unwrap();
            let types = params.split(',').map(str::trim).filter(|p| !p.is_empty()).map(|p| p.split_once(": ").unwrap().1.to_owned()).collect();
            functions.push((name.to_owned(), types, ret.trim().trim_start_matches("-> ").to_owned()));
        }
        functions
    }

    /// `Ok` when the Rust block declares exactly the header's functions with the types the header gives.
    fn header_matches(header: &str, rust: &str) -> Result<(), String> {
        let from_header = header_functions(header)?;
        let from_rust = rust_functions(rust);
        if from_header.len() != from_rust.len() {
            return Err(format!("{} functions in the header, {} in Rust", from_header.len(), from_rust.len()));
        }
        for ((name, types), (rust_name, rust_types, ret)) in from_header.iter().zip(&from_rust) {
            if name != rust_name || ret != "c_int" || types.len() != rust_types.len() || types.iter().zip(rust_types).any(|(a, b)| a != b) {
                return Err(format!("{name}: header {types:?}, Rust {rust_name} {rust_types:?} -> {ret}"));
            }
        }
        // The two structs: field types in order.
        for name in ["ezsdr_replay_report", "ezsdr_replay_packet"] {
            let fields = header.split(&format!("typedef struct {name} {{")).nth(1).and_then(|s| s.split('}').next()).ok_or("a struct missing in the header")?;
            let header_fields: Vec<String> = fields.lines().map(str::trim).filter(|l| l.ends_with(';')).map(|l| l.trim_end_matches(';').rsplit_once(' ').unwrap().0.to_owned()).collect();
            let fields = rust.split(&format!("pub struct {name} {{")).nth(1).and_then(|s| s.split('}').next()).ok_or("a struct missing in Rust")?;
            let rust_fields: Vec<String> = fields.lines().map(str::trim).filter(|l| l.starts_with("pub ")).map(|l| l.trim_end_matches(',').split_once(": ").unwrap().1.to_owned()).collect();
            let wanted: Vec<&str> = header_fields.iter().map(|t| rust_type(t)).collect::<Result<_, _>>()?;
            if wanted != rust_fields {
                return Err(format!("{name}: header {wanted:?}, Rust {rust_fields:?}"));
            }
        }
        Ok(())
    }

    #[test]
    fn rp2_u05_the_header_and_the_declarations_agree() {
        let header = include_str!("../cpp/replay.h");
        let rust = include_str!("uhd.rs");
        let start = rust.find("pub const EZSDR_REPLAY_QUEUE_FULL").unwrap();
        let stats = start + rust[start..].find("pub fn ezsdr_replay_selftest_stats").unwrap();
        let ffi = &rust[start..stats + rust[stats..].find(';').unwrap() + 1];
        assert_eq!(header_matches(header, ffi), Ok(()));
        // The checker is itself checked: a `usize` the header calls `size_t` spelled `u32` in Rust, and a missing function, are refused.
        assert!(header_matches(header, &ffi.replacen("h: *mut ezsdr_replay, port: usize", "h: *mut ezsdr_replay, port: u32", 1)).is_err(), "a changed parameter type is refused");
        assert!(header_matches(header, &ffi.replacen("pub fn ezsdr_replay_stop", "pub fn ezsdr_replay_halt", 1)).is_err(), "a changed name is refused");
        assert!(header_matches(header, &ffi.replacen("pub frac_secs: f64", "pub frac_secs: f32", 1)).is_err(), "a changed report field is refused");
    }

    #[test]
    fn rp2_u06_free_is_once_and_zeroes_the_handle() {
        let _test = lock(&TEST_LOCK);
        let (_, live, frees) = stats();
        let mut h = substitute();
        assert_eq!(stats().1, live + 1);
        free(&mut h);
        assert!(h.is_null(), "the handle is zeroed");
        assert_eq!((stats().1, stats().2), (live, frees + 1));
        free(&mut h);
        let mut none: *mut ffi::ezsdr_replay = std::ptr::null_mut();
        free(&mut none);
        // SAFETY: a null slot is allowed.
        assert_eq!(run(|e, n| unsafe { ffi::ezsdr_replay_free(std::ptr::null_mut(), e, n) }).0, 0);
        assert_eq!((stats().1, stats().2), (live, frees + 1), "a second free and a null are no-ops");
        let source = include_str!("uhd.rs");
        let production = &source[..source.find("#[cfg(test)]\nmod ffi_tests").unwrap()];
        let before = &production[..production.find("struct ReplayHandle {").unwrap()];
        assert!(!before.ends_with("Clone)]\n") && !production.contains("impl Clone for ReplayHandle"), "the handle has no Clone");
    }

    #[test]
    fn rp2_u07_a_lost_device_leaks_the_handle() {
        let _test = lock(&TEST_LOCK);
        // Marked lost, then dropped: the handle sits in `KEPT` unfreed.
        let live = stats().1;
        let lost = fresh("u07-lost");
        opened(&lost, &[]).unwrap();
        lost.mark_lost();
        drop(lost);
        assert_eq!(stats().1, live + 1, "a lost device's handle is not freed");
        assert!(lock(&KEPT).iter().any(|k| k.args == "u07-lost" && k.replay.is_some()), "it is kept with its device");
        // An unmarked device whose time read fails in `Drop` is kept the same.
        let silent = fresh("u07-silent");
        opened(&silent, &[]).unwrap();
        TIME_NOW_CODE.store(UHD_ERROR_IO, Ordering::SeqCst);
        drop(silent);
        TIME_NOW_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
        assert_eq!(stats().1, live + 2);
        assert!(lock(&KEPT).iter().any(|k| k.args == "u07-silent" && k.replay.is_some()));
        // The device answers again: `reclaim` frees each handle once, and before `uhd_usrp_free` (the stub records the count it saw).
        lock(&LIVE_AT_USRP_FREE).clear();
        reclaim_with("u07-lost", Duration::ZERO).unwrap();
        assert_eq!(stats().1, live + 1, "reclaim frees the handle");
        assert_eq!(*lock(&LIVE_AT_USRP_FREE), [live + 1], "the usrp is freed after its handle");
        reclaim_with("u07-silent", Duration::ZERO).unwrap();
        assert_eq!(stats().1, live);
        assert!(lock(&KEPT).iter().all(|k| k.args != "u07-lost" && k.args != "u07-silent"));
    }

    #[test]
    fn rp2_u07b_an_open_of_the_same_args_never_runs_between_a_drops_live_removal_and_its_kept_entry() {
        // Review of 8c-2b (Sol, minor): `Drop` takes the device out of `LIVE` and publishes it in `KEPT` in one section, so a reclaim of its `args` (an open's first step) that starts in between waits for the
        // `KEPT` entry and frees the handle, rather than finding nothing and leaving it kept.
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        let lost = fresh("u07b");
        opened(&lost, &[]).unwrap();
        lost.mark_lost();
        let reclaimer = Arc::new(Mutex::new(None));
        let slot = reclaimer.clone();
        *lock(&DROP_GAP) = Some(Box::new(move || {
            let thread = std::thread::spawn(|| reclaim_with("u07b", Duration::ZERO));
            // Long enough for a reclaim that is not held back to have finished.
            std::thread::sleep(Duration::from_millis(200));
            *lock(&slot) = Some(thread);
        }));
        drop(lost);
        lock(&reclaimer).take().expect("the hook ran").join().unwrap().unwrap();
        assert_eq!(stats().1, live, "the reclaim that started in the gap freed the handle");
        assert!(lock(&KEPT).iter().all(|k| k.args != "u07b"));
    }

    #[test]
    fn rp2_u25_a_lost_handle_is_not_freed_when_its_last_owner_drops_it() {
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        let device = fresh("u25");
        opened(&device, &[]).unwrap();
        device.mark_lost();
        // The device is dropped (the handle moves to `KEPT`), then the entry is dropped too: the handle's own `Drop` runs with the loss published and must not call the native free.
        forget(device);
        assert_eq!(stats().1, live + 1, "the handle of a lost device is leaked, not freed, by its drop");
    }

    #[test]
    fn rp2_u08_the_handle_is_freed_before_the_device() {
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        let device = fresh("u08");
        opened(&device, &[]).unwrap();
        assert_eq!(stats().1, live + 1);
        lock(&LIVE_AT_USRP_FREE).clear();
        drop(device);
        assert_eq!(*lock(&LIVE_AT_USRP_FREE), [live], "`uhd_usrp_free` ran with the handle already freed");
    }

    #[test]
    fn rp2_u09_a_call_after_a_loss_never_reaches_the_native_layer() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("u09");
        opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        ctl(h, "clear");
        device.mark_lost();
        let calls = stats().0;
        let results = [
            ("rx_stop", device.replay_rx_stop(None).err()),
            ("record", device.replay_record(0, 0, 8).err()),
            ("send", device.replay_send(0, &[[0, 0]], Duration::ZERO).err()),
            ("fullness", device.replay_fullness(0).err()),
            ("restart", device.replay_record_restart(0).err()),
            ("play", device.replay_play(&play(0, None, true)).err()),
            ("stop", device.replay_stop(0).err()),
            ("poll", device.replay_poll().err()),
            ("rx_start", device.replay_rx_start(0, 2, 0).err()),
            ("recv", device.replay_recv(0, &mut [], Duration::ZERO).err()),
        ];
        for (name, error) in results {
            assert!(error.is_some_and(|e| e.lost && !e.reached), "{name}: the lost error, refused before the native layer");
        }
        assert_eq!(stats().0, calls + 1, "no native function was entered (the reading of the counter is itself one guarded call)");
        assert_eq!(log(h), Vec::<String>::new(), "the native layer was not called");
        // A lost device refuses a second open with the loss, whatever the slot holds, and acquires nothing.
        let acquired = std::cell::Cell::new(false);
        let refused = device.replay_open_from(&both(), |_| {
            acquired.set(true);
            Ok(std::ptr::null_mut())
        });
        assert!(refused.is_err_and(|e| e.lost && !e.reached) && !acquired.get(), "a lost device with an open block answers lost and acquires nothing");
        forget(device);
        // The same on a lost device whose block was never opened.
        let bare = fresh("u09-bare");
        bare.mark_lost();
        let refused = bare.replay_open_from(&both(), |_| {
            acquired.set(true);
            Ok(std::ptr::null_mut())
        });
        assert!(refused.is_err_and(|e| e.lost && !e.reached) && !acquired.get());
        forget(bare);
    }

    #[test]
    fn rp2_u21_a_second_open_stops_every_port_again_and_acquires_nothing() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("u21");
        let first = opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        ctl(h, "clear");
        let acquired = std::cell::Cell::new(false);
        let second = device.replay_open_from(&both(), |_| {
            acquired.set(true);
            Ok(std::ptr::null_mut())
        });
        assert_eq!(second.unwrap(), first, "the registers read the first time");
        assert!(!acquired.get(), "no second native handle");
        assert_eq!(
            log(h),
            ["radios", "rx_stop 0/Radio#0 0", "rx_stop 0/Radio#0 1", "rx_stop 0/Radio#1 0", "rx_stop 0/Radio#1 1", "stop 0", "stop 1"],
            "every radio and port STOPped again, in order, and nothing else"
        );
        assert_eq!(raw_of(&device), h, "the same handle");
        // A STOP that fails in the second open is the call's error, as anywhere.
        ctl(h, "fail stop 30");
        assert!(device.replay_open_from(&both(), |_| Ok(std::ptr::null_mut())).is_err_and(|e| e.lost));
        forget(device);
    }

    #[test]
    fn rp2_u10_poll_drain_cap() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("u10");
        opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        for _ in 0..200 {
            ctl(h, "report 2 0 0 0 0.0");
        }
        let first = device.replay_poll().unwrap();
        assert_eq!((first.reports.len(), first.full), (REPLAY_QUEUE, true), "the drain stops at the queue's size and says so");
        let second = device.replay_poll().unwrap();
        assert_eq!((second.reports.len(), second.full), (72, false));
        forget(device);
    }

    #[test]
    fn rp2_u11_error_mapping_through_the_wrappers() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("u11");
        opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        // UHD's `op_failed` is a full queue (its text: `replay_block_control.cpp:458`) or a failed or malformed control response (`ctrlport_endpoint.cpp:653-667`): only the first is `QueueFull`, with no
        // second look at the FIFO; the second is the error 47, not a loss. The script's code 48 is `op_failed` with the full-queue text.
        ctl(h, "clear");
        ctl(h, "fail issue_stream_cmd 48");
        assert_eq!(device.replay_play(&play(0, None, true)).unwrap(), PlayOutcome::QueueFull);
        assert_eq!(log(h), ["config_play 64 128 0", "issue 0 DONE 32 now"], "nothing after the refused command");
        ctl(h, "fail issue_stream_cmd 47");
        let error = device.replay_play(&play(0, None, true)).unwrap_err();
        assert!(!error.lost && error.message.contains("UHD error 47"), "a failed control response is an error, not a full queue: {error}");
        assert!(error.reached, "the command may be queued: {error}");
        ctl(h, "clear");
        let refused = device.replay_play(&ReplayPlay { num_samps: 0, ..play(0, None, true) }).unwrap_err();
        assert!(!refused.lost && !refused.reached, "the wrapper's own check refused it before the call: {refused}");
        assert!(log(h).is_empty(), "nothing reached the native layer");
        assert!(!device.lost.load(Ordering::SeqCst));
        // Every call, by the backend's name for it: IO, USB and OS are a loss anywhere; RUNTIME is one on the streaming calls.
        type Call = fn(&UhdDevice) -> Result<(), DeviceError>;
        let calls: [(&str, Call); 7] = [
            ("rx_stop", |d| d.replay_rx_stop(None)),
            ("stop", |d| d.replay_stop(0)),
            ("poll", |d| d.replay_poll().map(|_| ())),
            ("send", |d| d.replay_send(0, &[[0, 0]], Duration::ZERO).map(|_| ())),
            ("record", |d| d.replay_record(0, 0, 8)),
            ("fullness", |d| d.replay_fullness(0).map(|_| ())),
            ("restart", |d| d.replay_record_restart(0)),
        ];
        for (name, call) in calls {
            for (code, lost) in [(30, true), (21, true), (31, true), (44, true), (43, false), (47, false)] {
                ctl(h, &format!("fail {name} {code}"));
                let error = call(&device).unwrap_err();
                assert_eq!((error.lost, device.lost.swap(false, Ordering::SeqCst)), (lost, lost), "{name} answering {code}: {error}");
                assert!(!error.lost || error.reached, "{name} answering {code}: an answer of the native call itself is reached");
            }
        }
        // The play, by the codes UHD's own numbers give it (48 is the scripted full queue, above; 47 is any other `op_failed`).
        for (code, lost) in [(30, true), (21, true), (31, true), (44, true), (43, false)] {
            ctl(h, &format!("fail issue_stream_cmd {code}"));
            let error = device.replay_play(&play(0, None, true)).unwrap_err();
            assert_eq!((error.lost, device.lost.swap(false, Ordering::SeqCst)), (lost, lost), "play answering {code}: {error}");
            assert!(!error.lost || error.reached, "play answering {code}: an answer of the native call itself is reached");
        }
        forget(device);
        // `open` and `info` the same, through the open sequence: a RUNTIME or EXCEPT is a refusal that keeps no handle, an IO is a loss that leaks it.
        for (script, what, lost) in [("fail info 44", "info", false), ("fail info 47", "info", false), ("fail info 30", "info", true)] {
            let device = fresh("u11-open");
            let error = opened(&device, &[script]).unwrap_err();
            assert_eq!((error.lost, device.lost.load(Ordering::SeqCst)), (lost, lost), "{what}: {script}");
            forget(device);
        }
        let flag = AtomicBool::new(false);
        let blank = [0 as c_char; 512];
        // R2: the native lookup error for a missing block is the text the Fake gives (`no_replay`), whatever the code the native layer gives it.
        let mut text = [0 as c_char; 512];
        for (slot, byte) in text.iter_mut().zip(b"LookupError: this device has no Replay block\0") {
            *slot = *byte as c_char;
        }
        let error = check_replay(&flag, "ezsdr_replay_open", 40, false, &text).unwrap_err();
        assert_eq!((error.lost, error.message.as_str()), (false, crate::device::no_replay().message.as_str()));
        for (code, lost) in [(44, false), (47, false), (43, false), (30, true)] {
            flag.store(false, Ordering::SeqCst);
            let error = check_replay(&flag, "ezsdr_replay_open", code, false, &blank).unwrap_err();
            assert_eq!((error.lost, flag.load(Ordering::SeqCst)), (lost, lost), "open answering {code}");
        }
    }

    #[test]
    fn rp2_u12_arguments_reach_the_native_layer() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("u12");
        let info = opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        assert_eq!(info, ReplayInfo { mem_bytes: 1 << 30, word_bytes: 8, ports: 2, rx_packet: None, rx_recv_max: None });
        assert_eq!(&log(h)[log(h).len() - 3..], ["commit", "stop 0", "stop 1"], "the open ends with the STOP of every port, in order");
        ctl(h, "clear");
        let calls = stats().0;
        let tick = 3 * MCR as i64 + MCR as i64 / 4;
        assert_eq!(device.replay_play(&play(1, Some(tick), false)).unwrap(), PlayOutcome::Queued);
        assert_eq!(device.replay_play(&play(0, None, true)).unwrap(), PlayOutcome::Queued);
        device.replay_record(1, 4096, 8192).unwrap();
        device.replay_send(0, &[[1, 2], [3, 4], [5, 6]], Duration::from_millis(500)).unwrap();
        device.replay_fullness(1).unwrap();
        device.replay_record_restart(0).unwrap();
        device.replay_stop(1).unwrap();
        assert_eq!(stats().0, calls + 8, "each of the seven calls entered a guarded native function once (and the reading of the counter is an eighth)");
        assert_eq!(
            log(h),
            [
                "config_play 64 128 1",
                "issue 1 MORE 32 3+0.250000000",
                "config_play 64 128 0",
                "issue 0 DONE 32 now",
                "record 1 4096 8192",
                "restart 1",
                "send 0 3 0.500000000 sob=0 eob=0 time=0",
                "fullness 1",
                "restart 0",
                "stop 1",
            ]
        );
        forget(device);
    }

    #[test]
    fn rp2_u13_poll_fidelity() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("u13");
        opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        ctl(h, "report 2 0 1 5 0.5");
        ctl(h, "report 8 1 0 0 0.0");
        ctl(h, "report 1 1 1 0 0.000000005");
        let poll = device.replay_poll().unwrap();
        assert!(!poll.full);
        assert_eq!(
            poll.reports,
            [
                TxReport { code: TxCode::Underflow, tick: Some(5 * MCR as i64 + MCR as i64 / 2), channel: 0 },
                TxReport { code: TxCode::TimeError, tick: None, channel: 1 },
                TxReport { code: TxCode::BurstAck, tick: Some(1), channel: 1 },
            ]
        );
        forget(device);
    }

    #[test]
    fn rp2_u14_native_bounds() {
        let _test = lock(&TEST_LOCK);
        let mut h = ready();
        let mem: u64 = 1 << 30;
        for (what, offset, bytes) in [("unaligned offset", 4, 8), ("unaligned size", 0, 12), ("zero size", 0, 0), ("past the end", mem - 8, 16), ("overflow", u64::MAX - 7, 16)] {
            // SAFETY: a live handle.
            let (code, message) = run(|e, n| unsafe { ffi::ezsdr_replay_record(h, 0, offset, bytes, e, n) });
            assert_eq!(code, 43, "record, {what}: {message}");
            // SAFETY: a live handle.
            let (code, message) = run(|e, n| unsafe { ffi::ezsdr_replay_play(h, 0, offset, bytes, 2, 0, 0, 0.0, 1, e, n) });
            assert_eq!(code, 43, "play, {what}: {message}");
        }
        // A sample count that is not a whole number of 8-byte words (one 4-byte sample), zero, and one whose byte count overflows.
        for num in [1u64, 0, 1 << 62] {
            // SAFETY: a live handle.
            let (code, message) = run(|e, n| unsafe { ffi::ezsdr_replay_play(h, 0, 0, 64, num, 0, 0, 0.0, 1, e, n) });
            assert_eq!(code, 43, "play of {num} samples: {message}");
        }
        // SAFETY: a live handle.
        assert_eq!(run(|e, n| unsafe { ffi::ezsdr_replay_play(h, 0, 0, 64, 2, 0, 0, 0.0, 1, e, n) }).0, 0, "the aligned play is accepted");
        // SAFETY: a live handle.
        assert_eq!(run(|e, n| unsafe { ffi::ezsdr_replay_stop(h, 2, e, n) }).0, 43, "a port past the block's");
        free(&mut h);
    }

    /// Waits until the substitute has a call held at its gate; a test never waits for ever.
    fn wait_held(h: *mut ffi::ezsdr_replay) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while blocked(h) < 1 {
            assert!(std::time::Instant::now() < deadline, "no call reached the gate");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A gate that is released however the test ends (`release` is the explicit way and disarms the drop; a handle freed by then is never touched).
    struct Release(*mut ffi::ezsdr_replay, std::cell::Cell<bool>);
    impl Release {
        fn new(h: *mut ffi::ezsdr_replay) -> Release {
            Release(h, std::cell::Cell::new(false))
        }
        fn release(&self) {
            self.1.set(true);
            ctl(self.0, "release");
        }
    }
    impl Drop for Release {
        fn drop(&mut self) {
            if !self.1.get() {
                ctl(self.0, "release");
            }
        }
    }

    #[test]
    fn rp2_u15_a_blocked_send_does_not_block_the_others() {
        let _test = lock(&TEST_LOCK);
        let device = Arc::new(fresh("u15"));
        opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        ctl(h, "gate send");
        let release = Release::new(h);
        let sender = {
            let device = device.clone();
            std::thread::spawn(move || device.replay_send(1, &[[0, 0]; 8], Duration::from_secs(1)))
        };
        wait_held(h);
        let (done, others) = mpsc::channel();
        let other_thread = {
            let device = device.clone();
            std::thread::spawn(move || {
                let results = (device.replay_play(&play(0, None, true)).is_ok(), device.replay_stop(0).is_ok(), device.replay_poll().is_ok(), device.time_now().is_ok());
                let _ = done.send(results);
            })
        };
        assert_eq!(others.recv_timeout(Duration::from_secs(5)).expect("play, stop, poll and a time read answered while the send was held"), (true, true, true, true));
        assert_eq!(blocked(h), 1, "the send is still held");
        release.release();
        assert_eq!(sender.join().unwrap().unwrap(), 8);
        other_thread.join().unwrap();
        forget(device);
    }

    #[test]
    fn rp2_u16_graph_mutation_serialises_with_control() {
        let _test = lock(&TEST_LOCK);
        let device = Arc::new(fresh("u16"));
        let h = substitute();
        // The open takes the device's control mutex: it changes the graph the time calls read.
        let spawn = |device: &Arc<UhdDevice>, h: usize| {
            let device = device.clone();
            std::thread::spawn(move || device.replay_open_from(&both(), move |_| Ok(h as *mut ffi::ezsdr_replay)))
        };
        let waits = |what: &str| {
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(log(h), Vec::<String>::new(), "{what} waits for the device's control mutex");
        };
        ctl(h, "clear");
        let guard = lock(&device.control);
        let opening = spawn(&device, h as usize);
        waits("an open");
        drop(guard);
        opening.join().unwrap().unwrap();
        // A second open, a receive STOP and `routes` take it too (a wait that fails to hold shows as a logged call; a slow thread only passes).
        ctl(h, "clear");
        let guard = lock(&device.control);
        let reopening = spawn(&device, 0);
        waits("a second open");
        drop(guard);
        reopening.join().unwrap().unwrap();
        ctl(h, "clear");
        let guard = lock(&device.control);
        let stopping = {
            let device = device.clone();
            std::thread::spawn(move || device.replay_rx_stop(None))
        };
        waits("a receive STOP");
        drop(guard);
        stopping.join().unwrap().unwrap();
        ctl(h, "clear");
        let guard = lock(&device.control);
        let listing = {
            let device = device.clone();
            std::thread::spawn(move || device.replay_routes())
        };
        waits("routes");
        drop(guard);
        listing.join().unwrap().unwrap();
        forget(device);
    }

    #[test]
    fn rp2_u17_a_send_times_out_and_short_sends() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("u17");
        opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        let samples = [[7, 8]; 8];
        ctl(h, "short 3");
        assert_eq!(device.replay_send(0, &samples, Duration::from_millis(10)).unwrap(), 3, "a short count is a short send, not an error");
        ctl(h, "zero");
        let error = device.replay_send(0, &samples, Duration::from_millis(10)).unwrap_err();
        assert!(!error.lost && error.message.contains("UHD error 47"), "a timeout is a refusal, not a loss: {error}");
        assert_eq!(device.replay_send(0, &samples, Duration::from_millis(10)).unwrap(), 8);
        assert_eq!(device.replay_send(0, &[], Duration::ZERO).unwrap(), 0, "nothing to send is not a native call");
        forget(device);
    }

    #[test]
    fn rp2_u18_open_failures_after_acquisition() {
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        // `info` fails with a refusal, then the STOP after the build does: no handle is retained and each is freed once.
        for script in ["fail info 47", "fail stop 47"] {
            let device = fresh("u18");
            let error = opened(&device, &[script]).unwrap_err();
            assert!(!error.lost && !device.lost.load(Ordering::SeqCst), "{script}: {error}");
            assert!(lock(&device.replay).is_none(), "{script}: no usable handle is retained");
            assert_eq!(stats().1, live, "{script}: the half-open handle is freed once");
            forget(device);
        }
        // A loss during open: the handle is neither freed nor forgotten. The slot keeps it, `Drop` moves it to `KEPT` and `reclaim` frees it before the usrp.
        for (script, leaked) in [("fail info 30", 1), ("fail stop 30", 1)] {
            let args = "u18-lost";
            let device = fresh(args);
            let error = opened(&device, &[script]).unwrap_err();
            assert!(error.lost && device.lost.load(Ordering::SeqCst), "{script}");
            assert!(lock(&device.replay).is_some(), "{script}: the slot keeps the leaked handle");
            assert_eq!(stats().1, live + leaked, "{script}: a lost device's handle is not freed");
            drop(device);
            assert!(lock(&KEPT).iter().any(|k| k.args == args && k.replay.is_some()), "{script}: kept with its device");
            lock(&LIVE_AT_USRP_FREE).clear();
            reclaim(args).unwrap();
            assert_eq!(stats().1, live, "{script}: reclaim frees the handle");
            assert_eq!(*lock(&LIVE_AT_USRP_FREE), [live], "{script}: and before the usrp");
        }
    }

    /// A device with its block open, dropped marked lost so that it is kept; returns its substitute handle (valid while the kept entry holds it).
    fn kept_open(args: &str) -> *mut ffi::ezsdr_replay {
        let device = fresh(args);
        opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        device.mark_lost();
        drop(device);
        h
    }

    #[test]
    fn rp2_k01_reclaim_stops_every_port_and_drains_before_freeing() {
        // UR-29: a kept device's Replay handle is STOPped on every port and drained through the handle itself, then freed before the usrp. Two ports: stop, stop, poll are the native calls between.
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        let h = kept_open("k01");
        ctl(h, "clear");
        // A second owner keeps the handle readable through the reclaim: the substitute's log is what the STOPs and the drain did through the kept handle.
        let held = lock(&KEPT).iter().find(|k| k.args == "k01").and_then(|k| k.replay.clone()).expect("the kept handle");
        lock(&LIVE_AT_USRP_FREE).clear();
        let _ = reclaim_with("k01", Duration::ZERO);
        assert_eq!(
            log(h),
            ["stop 0", "stop 1", "radios", "rx_stop 0/Radio#0 0", "rx_stop 0/Radio#0 1", "rx_stop 0/Radio#1 0", "rx_stop 0/Radio#1 1", "record_poll", "poll"],
            "every port and radio STOPped through the kept handle, in order, then the drain"
        );
        assert_eq!(*lock(&LIVE_AT_USRP_FREE), [live + 1], "the usrp was freed (the handle's last owner is the test's)");
        drop(held);
        assert_eq!(stats().1, live, "the handle is freed with its last owner");
        assert!(lock(&KEPT).iter().all(|k| k.args != "k01"));
    }

    #[test]
    fn rp2_k02_a_failed_stop_keeps_the_device_and_its_handle() {
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        let h = kept_open("k02");
        ctl(h, "clear");
        ctl(h, "fail stop 47");
        lock(&LIVE_AT_USRP_FREE).clear();
        let _ = reclaim_with("k02", Duration::ZERO);
        assert_eq!(stats().1, live + 1, "the handle is not freed");
        assert!(lock(&LIVE_AT_USRP_FREE).is_empty(), "nor the usrp");
        assert!(lock(&KEPT).iter().any(|k| k.args == "k02" && k.replay.is_some()), "still kept, handle and all");
        assert_eq!(log(h), ["stop 0"], "the first STOP failed and nothing follows it: no second STOP, no drain");
        ctl(h, "clear");
        let _ = reclaim_with("k02", Duration::ZERO);
        assert_eq!(stats().1, live, "a later reclaim, the device answering and the STOPs succeeding, frees it");
    }

    #[test]
    fn rx3_d11_a_failed_radio_stop_keeps_the_device_and_its_handle() {
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        let h = kept_open("d11");
        ctl(h, "clear");
        ctl(h, "fail rx_stop 47");
        lock(&LIVE_AT_USRP_FREE).clear();
        let _ = reclaim_with("d11", Duration::ZERO);
        assert_eq!(stats().1, live + 1, "the handle is not freed: its radios may stream");
        assert!(lock(&LIVE_AT_USRP_FREE).is_empty(), "nor the usrp");
        assert!(lock(&KEPT).iter().any(|k| k.args == "d11" && k.replay.is_some()), "still kept, handle and all");
        assert_eq!(log(h), ["stop 0", "stop 1", "radios", "rx_stop 0/Radio#0 0", "rx_stop 0/Radio#0 1", "rx_stop 0/Radio#1 0", "rx_stop 0/Radio#1 1"], "every radio is STOPped, then no drain");
        ctl(h, "clear");
        let _ = reclaim_with("d11", Duration::ZERO);
        assert_eq!(stats().1, live);
    }

    #[test]
    fn rx3_d12_an_open_is_refused_until_the_kept_device_settles() {
        // A STOP that fails in the reclaim leaves the kept graph wired: `open` refuses before `uhd_usrp_make`, and the next open settles, frees and makes once.
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        let h = kept_open("d12");
        ctl(h, "fail rx_stop 47");
        let (makes, frees) = (USRP_MAKES.load(Ordering::SeqCst), USRP_FREES.load(Ordering::SeqCst));
        let refused = UhdDevice::open("d12").err().expect("refused");
        assert!(!refused.lost && refused.message.contains("UHD error 47") && refused.message.ends_with("open the device again"), "{refused}");
        assert_eq!((USRP_MAKES.load(Ordering::SeqCst) - makes, USRP_FREES.load(Ordering::SeqCst) - frees, stats().1), (0, 0, live + 1), "nothing made, nothing freed");
        assert!(lock(&KEPT).iter().any(|k| k.args == "d12" && k.replay.is_some()), "still kept, handle and all");
        let device = UhdDevice::open("d12").expect("the second reclaim settles");
        assert_eq!((USRP_MAKES.load(Ordering::SeqCst) - makes, USRP_FREES.load(Ordering::SeqCst) - frees, stats().1), (1, 1, live), "freed once, then made once");
        drop(device);
    }

    #[test]
    fn rp2_k03_a_failed_drain_keeps_the_device_and_its_handle() {
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        let h = kept_open("k03");
        ctl(h, "clear");
        ctl(h, "fail poll 47");
        lock(&LIVE_AT_USRP_FREE).clear();
        let _ = reclaim_with("k03", Duration::ZERO);
        assert_eq!(stats().1, live + 1, "the handle is not freed");
        assert!(lock(&LIVE_AT_USRP_FREE).is_empty());
        assert!(lock(&KEPT).iter().any(|k| k.args == "k03" && k.replay.is_some()));
        assert_eq!(
            log(h),
            ["stop 0", "stop 1", "radios", "rx_stop 0/Radio#0 0", "rx_stop 0/Radio#0 1", "rx_stop 0/Radio#1 0", "rx_stop 0/Radio#1 1", "record_poll", "poll"],
            "every port and radio STOPped through the kept handle, then the drain, which ends at its failure"
        );
        ctl(h, "clear");
        let _ = reclaim_with("k03", Duration::ZERO);
        assert_eq!(stats().1, live);
    }

    #[test]
    fn rp2_k04_the_wait_sits_between_the_stops_and_the_drain_and_a_live_device_is_left_alone() {
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        // A kept device of `args` while another of the same `args` lives: nothing is called, nothing freed.
        let h = kept_open("k04");
        lock(&LIVE).push("k04".to_owned());
        let calls = stats().0;
        let _ = reclaim_with("k04", Duration::ZERO);
        assert_eq!(stats().0 - calls, 1, "no native call but the reading of the counter");
        assert_eq!(stats().1, live + 1);
        lock(&LIVE).retain(|args| args != "k04");
        // The wait runs after the STOPs and before the drain.
        let handle = lock(&KEPT).iter().find(|k| k.args == "k04").and_then(|k| k.replay.clone()).expect("the kept handle");
        ctl(h, "clear");
        handle.lost.store(false, Ordering::SeqCst);
        let mut at_the_wait = Vec::new();
        handle.settle_with(|| at_the_wait = log(h)).unwrap();
        assert_eq!(
            at_the_wait,
            ["stop 0", "stop 1", "radios", "rx_stop 0/Radio#0 0", "rx_stop 0/Radio#0 1", "rx_stop 0/Radio#1 0", "rx_stop 0/Radio#1 1"],
            "the wait ran after the ports' and the radios' STOPs and before the poll"
        );
        assert_eq!(log(h), ["stop 0", "stop 1", "radios", "rx_stop 0/Radio#0 0", "rx_stop 0/Radio#0 1", "rx_stop 0/Radio#1 0", "rx_stop 0/Radio#1 1", "record_poll", "poll"]);
        drop(handle);
        let _ = reclaim_with("k04", Duration::ZERO);
        assert_eq!(stats().1, live);
        assert!(RECLAIM_WAIT >= Duration::from_millis(100), "the production wait is a Stop window, not zero");
    }

    #[test]
    fn rp2_k05_a_second_open_of_the_args_waits_for_a_reclaim_in_progress() {
        // NB-T4: a kept usrp is freed only when no live handle of its `args` exists. A reclaim waits 500 ms for the STOPs' reports; an `open` of the same `args` in that time finds neither the kept entry
        // (taken out) nor a live handle, so the opens are serialised: the kept usrp is freed while no `args` lives, and the second open comes after.
        let _test = lock(&TEST_LOCK);
        lock(&LIVE).clear();
        lock(&LIVE_ARGS_AT_USRP_FREE).clear();
        kept_open("k05");
        let first = std::thread::spawn(|| UhdDevice::open("k05"));
        std::thread::sleep(Duration::from_millis(100));
        let second = std::thread::spawn(|| UhdDevice::open("k05"));
        let (first, second) = (first.join().unwrap().unwrap(), second.join().unwrap().unwrap());
        assert_eq!(*lock(&LIVE_ARGS_AT_USRP_FREE), [0], "no `args` lived when the kept usrp was freed");
        drop((first, second));
        lock(&KEPT).retain(|k| k.args != "k05");
    }

    #[test]
    fn rp2_k06_a_kept_device_that_does_not_answer_is_not_touched() {
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        kept_open("k06");
        TIME_NOW_CODE.store(UHD_ERROR_IO, Ordering::SeqCst);
        let calls = stats().0;
        let _ = reclaim_with("k06", Duration::ZERO);
        TIME_NOW_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
        assert_eq!(stats().0 - calls, 1, "no native Replay call but the reading of the counter");
        assert_eq!(stats().1, live + 1, "the handle is not freed");
        assert!(lock(&KEPT).iter().any(|k| k.args == "k06" && k.replay.is_some()));
        let _ = reclaim_with("k06", Duration::ZERO);
        assert_eq!(stats().1, live);
    }

    #[test]
    fn rp2_u19_the_admission_race() {
        let _test = lock(&TEST_LOCK);
        for _ in 0..3 {
            let device = Arc::new(fresh("u19"));
            opened(&device, &[]).unwrap();
            let h = raw_of(&device);
            ctl(h, "clear");
            ctl(h, "gate record");
            let release = Release::new(h);
            let holder = {
                let device = device.clone();
                std::thread::spawn(move || device.replay_record(0, 0, 64))
            };
            wait_held(h);
            // B is admitted (the slot read) and queues for the handle's mutex behind the held `record`; then the loss is published and the gate opens. (The pause only lets B
            // reach the mutex: B arriving late sees the loss at its own check and the verdict is the same, so a slow thread cannot fail this.)
            let queued = {
                let device = device.clone();
                std::thread::spawn(move || device.replay_play(&play(0, None, true)))
            };
            std::thread::sleep(Duration::from_millis(100));
            device.mark_lost();
            release.release();
            assert!(holder.join().unwrap().is_ok(), "the record that was already running finishes");
            let error = queued.join().unwrap().unwrap_err();
            assert!(error.lost && !error.reached, "{error}");
            assert_eq!(log(h), ["record 0 0 64", "restart 0"], "the queued play never reached the native layer");
            forget(device);
        }
    }

    #[test]
    fn rp2_u19b_a_send_queued_behind_a_send_sees_the_loss() {
        let _test = lock(&TEST_LOCK);
        let device = Arc::new(fresh("u19b"));
        opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        ctl(h, "clear");
        ctl(h, "gate send");
        let release = Release::new(h);
        let spawn = |device: &Arc<UhdDevice>| {
            let device = device.clone();
            std::thread::spawn(move || device.replay_send(0, &[[1, 2]; 4], Duration::from_secs(1)))
        };
        let running = spawn(&device);
        wait_held(h);
        let queued = spawn(&device);
        std::thread::sleep(Duration::from_millis(100));
        device.mark_lost();
        release.release();
        assert_eq!(running.join().unwrap().unwrap(), 4, "the send that was already running finishes");
        assert!(queued.join().unwrap().unwrap_err().lost, "the send queued on the send mutex sees the loss under it");
        assert_eq!(log(h), ["send 0 4 1.000000000 sob=0 eob=0 time=0"], "the queued send never reached the native layer");
        forget(device);
    }

    #[test]
    fn rp2_v20_the_native_open_of_an_absent_device_answers_a_code_and_a_text() {
        let _test = lock(&TEST_LOCK);
        // Real libuhd, no device: `rfnoc_graph::make` throws, the guard turns it into UHD's number and text, and no handle exists.
        let live = stats().1;
        let args = CString::new("addr=192.0.2.1").unwrap();
        let mut raw: *mut ffi::ezsdr_replay = std::ptr::null_mut();
        // SAFETY: a NUL-terminated string and an output slot.
        let (code, message) = run(|e, n| unsafe { ffi::ezsdr_replay_open(args.as_ptr(), &mut raw, e, n) });
        assert!(code != 0 && !message.trim().is_empty(), "code {code}: {message}");
        // The handle exists from before the setup (it holds what the setup made, nothing here): the caller frees it.
        assert!(!raw.is_null() && stats().1 == live + 1);
        free(&mut raw);
        assert_eq!(stats().1, live);
    }

    #[test]
    fn rp2_u22_the_open_names_the_slots_radio_and_the_routes_show_it() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("u22");
        // The device's transmit spec is `B:0 A:0`: channel 0 is slot 1, channel 1 slot 0. The slot is the radio's number (the native layer is given no channel): slot 1 is `0/Radio#1`, port 0.
        *lock(&TX_SPEC) = "B:0 A:0".to_owned();
        let opened = opened_as(&device, &[tx(1, 0), tx(0, 1)], &[]);
        lock(&TX_SPEC).clear();
        opened.unwrap();
        assert_eq!(device.replay_routes().unwrap(), "0/Replay#0:0 -> 0/Radio#1:0\n0/Replay#0:1 -> 0/Radio#0:0\n");
        forget(device);
    }

    #[test]
    fn rp2_u23_registers_that_cannot_be_a_block_are_refused_at_open() {
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        for script in ["info 1024 0 2", "info 1024 8 0", "info 1020 8 2"] {
            let device = fresh("u23");
            let error = opened(&device, &[script]).unwrap_err();
            assert!(!error.lost && error.message.contains("registers"), "{script}: {error}");
            assert!(lock(&device.replay).is_none(), "{script}: no handle is kept");
            assert_eq!(stats().1, live, "{script}: the half-open handle is freed");
            forget(device);
        }
    }

    #[test]
    fn rx3_a01_roles_are_checked_once_for_both_devices() {
        let _test = lock(&TEST_LOCK);
        let fake = || {
            // A BasicRX in slot A has two receive front ends; the transmit side is the UBX of slot B.
            let fake = crate::FakeDevice::new(crate::FakeConfig {
                clock: crate::ClockMode::Manual,
                front_ends: vec!["BasicRX", "UBX"],
                replay: Some(crate::FakeReplayConfig::default()),
                ..crate::FakeConfig::default()
            });
            fake.set_subdev_spec(Dir::Tx, "B:0").unwrap();
            fake.set_subdev_spec(Dir::Rx, "A:0 A:1 B:0").unwrap();
            fake
        };
        let cases: [(&[ReplayRole], &str); 8] = [
            (&[tx(1, 0), rx(0, 0, 0), rx(0, 1, 1)], "UR-13: the layout needs 3 Replay ports and the device's block has 2"),
            (&[tx(1, 4)], "no transmit channel 4"),
            (&[rx(0, 0, 9)], "no receive channel 9"),
            (&[tx(0, 0)], "transmit channel 0 is slot 1, not slot 0"),
            (&[rx(1, 0, 0)], "receive channel 0 is slot 0 front end 0, not slot 1 front end 0"),
            (&[rx(0, 1, 0)], "receive channel 0 is slot 0 front end 0, not slot 0 front end 1"),
            (&[tx(1, 0), tx(1, 0)], "slot 1 has two transmit ports"),
            (&[rx(0, 0, 0), rx(0, 0, 0)], "slot 0 front end 0 has two receive ports"),
        ];
        *lock(&TX_SPEC) = "B:0".to_owned();
        *lock(&RX_SPEC) = "A:0 A:1 B:0".to_owned();
        let mut seen = Vec::new();
        for (roles, _) in cases {
            let device = fresh("a01");
            let h = substitute();
            let before = stats().0;
            let native = device.replay_open_from(roles, |_| Ok(h));
            // `info`, the `free` of the unpublished handle and the second reading of the counter: no `build`.
            let calls = stats().0 - before;
            seen.push((native, calls, device.half_built.load(Ordering::SeqCst), lock(&device.replay).is_none()));
            forget(device);
        }
        // Receive front ends 0 and 1 of one slot are two radios' ports, not a repeat.
        let device = fresh("a01-ok");
        let two_front_ends = opened_as(&device, &[rx(0, 0, 0), rx(0, 1, 1)], &[]);
        forget(device);
        lock(&TX_SPEC).clear();
        lock(&RX_SPEC).clear();
        for ((roles, text), (native, calls, half, no_handle)) in cases.iter().zip(seen) {
            assert_eq!(calls, 3, "{roles:?}: only the registers' read and the free");
            let error = native.expect_err("refused");
            assert!(!error.lost && error.message.contains(text), "{roles:?}: {error}");
            assert!(!half && no_handle, "{roles:?}: a refusal before the build leaves no mark and no handle");
            let refusing = fake();
            let error = refusing.replay_open(roles).expect_err("the Fake refuses it too");
            assert!(refusing.replay_log().is_empty(), "Fake, {roles:?}: {:?}", refusing.replay_log());
            assert!(!error.lost && error.message.contains(text), "Fake, {roles:?}: {error}");
        }
        two_front_ends.unwrap();
        fake().replay_open(&[rx(0, 0, 0), rx(0, 1, 1)]).unwrap();
    }

    /// The role tables of `rx3_a02`, `a03` and `a04`, with what the build of each logs: the slot of `rx_channel` 0 is A and of 1 is B.
    fn build_cases() -> [(&'static str, Vec<ReplayRole>, Vec<&'static str>); 7] {
        let tx_a = |port: usize, slot: usize| -> [String; 3] { [format!("stream {port}"), format!("connect_stream {port}"), format!("connect {port} 0/Radio#{slot} 0")] };
        let rx_port = |port: usize, slot: usize, fe: usize, back: bool| -> Vec<String> {
            vec![
                format!("chain 0/Radio#{slot} {fe}"),
                format!("connect 0/Radio#{slot}:{fe} 0/DDC#{slot}:{fe} back=0"),
                format!("connect 0/DDC#{slot}:{fe} 0/Replay#0:{port} back={}", u8::from(back)),
                format!("rx_stream {port}"),
                format!("connect_rx_stream {port}"),
            ]
        };
        let read = |port: usize, slot: usize, fe: usize| -> [String; 2] { [format!("spp 0/Radio#{slot} {fe}"), format!("max_samps {port}")] };
        let ticks = |slot: usize| -> [String; 2] { ["tick_rate".to_owned(), format!("radio_tick_rate 0/Radio#{slot}")] };
        let commit = || vec!["commit".to_owned()];
        let read_back = |port: usize, slot: usize, fe: usize| -> Vec<String> {
            let [spp, max] = read(port, slot, fe);
            let [replay, radio] = ticks(slot);
            vec![spp, replay, radio, max]
        };
        let text = |parts: Vec<Vec<String>>| -> Vec<&'static str> { parts.concat().into_iter().map(|l| &*l.leak()).collect() };
        [
            ("A+A", vec![tx(0, 0), rx(0, 0, 0)], text(vec![tx_a(0, 0).to_vec(), rx_port(1, 0, 0, true), commit(), read_back(1, 0, 0)])),
            ("A+A, receive first", vec![rx(0, 0, 0), tx(0, 0)], text(vec![rx_port(0, 0, 0, true), tx_a(1, 0).to_vec(), commit(), read_back(0, 0, 0)])),
            ("B+A", vec![tx(1, 1), rx(0, 0, 0)], text(vec![tx_a(0, 1).to_vec(), rx_port(1, 0, 0, false), commit(), read_back(1, 0, 0)])),
            ("rx2", vec![rx(0, 0, 0), rx(1, 0, 1)], text(vec![rx_port(0, 0, 0, false), rx_port(1, 1, 0, false), commit(), read_back(0, 0, 0), read_back(1, 1, 0)])),
            // Both front ends of slot A (`rx_spec_of`).
            ("fe2", vec![rx(0, 0, 0), rx(0, 1, 1)], text(vec![rx_port(0, 0, 0, false), rx_port(1, 0, 1, false), commit(), read_back(0, 0, 0), read_back(1, 0, 1)])),
            ("tx2", both().to_vec(), text(vec![tx_a(0, 0).to_vec(), tx_a(1, 1).to_vec(), commit()])),
            ("none", vec![], text(vec![commit()])),
        ]
    }

    /// The receive spec a case of `build_cases` needs (empty: the stub's `A:0 B:0`).
    fn rx_spec_of(case: &str) -> &'static str {
        if case == "fe2" { "A:0 A:1" } else { "" }
    }

    /// The build's own part of the substitute's log: after the registers' read, before the STOPs that end the open.
    fn build_log(h: *mut ffi::ezsdr_replay) -> Vec<String> {
        let log = log(h);
        let info = log.iter().rposition(|l| l == "info").expect("the registers are read");
        log[info + 1..log.len() - 2].to_vec()
    }

    #[test]
    fn rx3_a02_build_commits_once_after_every_edge() {
        let _test = lock(&TEST_LOCK);
        for (name, roles, expected) in build_cases() {
            let device = fresh("a02");
            *lock(&RX_SPEC) = rx_spec_of(name).to_owned();
            let info = opened_as(&device, &roles, &[]);
            lock(&RX_SPEC).clear();
            let info = info.unwrap();
            let h = raw_of(&device);
            let got = build_log(h);
            forget(device);
            assert_eq!(got, expected, "{name}");
            let receive = roles.iter().any(|r| matches!(r, ReplayRole::Rx { .. }));
            assert_eq!((info.rx_packet, info.rx_recv_max), if receive { (Some(2032), Some(1996)) } else { (None, None) }, "{name}");
        }
    }

    #[test]
    fn rx3_a03_the_edge_that_closes_a_cycle_is_a_back_edge() {
        let _test = lock(&TEST_LOCK);
        for (name, roles, _) in build_cases() {
            let device = fresh("a03");
            *lock(&RX_SPEC) = rx_spec_of(name).to_owned();
            let opened = opened_as(&device, &roles, &[]);
            lock(&RX_SPEC).clear();
            opened.unwrap();
            let got = build_log(raw_of(&device));
            forget(device);
            let back: Vec<&String> = got.iter().filter(|l| l.ends_with("back=1")).collect();
            let wanted: &[&str] = match name {
                "A+A" => &["connect 0/DDC#0:0 0/Replay#0:1 back=1"],
                "A+A, receive first" => &["connect 0/DDC#0:0 0/Replay#0:0 back=1"],
                _ => &[],
            };
            assert_eq!(back, wanted, "{name}: only the edge into the Replay, only when the slot also transmits");
        }
    }

    #[test]
    fn rx3_a04_ports_and_radios_are_stopped_before_the_first_edge() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("a04");
        device.replay_open_from(&[tx(0, 0), rx(1, 0, 1)], partial("")).unwrap();
        let got = log(raw_of(&device));
        forget(device);
        let at = |line: &str| got.iter().position(|l| l == line).unwrap_or_else(|| panic!("no {line} in {got:?}"));
        let wired = got.iter().position(|l| l.starts_with("stream") || l.starts_with("connect") || l.starts_with("chain")).expect("the build wires");
        for stop in ["stop 0", "stop 1", "rx_stop 0/Radio#0 0", "rx_stop 0/Radio#0 1", "rx_stop 0/Radio#1 0", "rx_stop 0/Radio#1 1"] {
            assert!(at(stop) < wired, "{stop} before anything is wired: {got:?}");
        }
        assert_eq!(&got[at("commit")..].iter().filter(|l| l.starts_with("stop")).collect::<Vec<_>>(), &["stop 0", "stop 1"], "and the ports again after the commit");
    }

    #[test]
    fn rx3_a05_read_back_refuses_a_bad_spp_or_tick_rate() {
        let _test = lock(&TEST_LOCK);
        let live = stats().1;
        for script in ["spp 0", "spp 2031", "ticks 0 200e6", "ticks 100e6 200e6", "rx_packet 0"] {
            let device = fresh("a05");
            let error = opened_as(&device, &[rx(0, 0, 0)], &[script]).expect_err(script);
            assert!(!error.lost && !device.lost.load(Ordering::SeqCst) && error.message.contains("UHD error 44"), "{script}: {error}");
            assert!(lock(&device.replay).is_none() && stats().1 == live, "{script}: the handle is freed");
            forget(device);
        }
        let device = fresh("a05-tx");
        let transmit_only = opened(&device, &["ticks 0 200e6"]);
        forget(device);
        transmit_only.expect("a radio with no receive port has no tick rate to agree");
    }

    #[test]
    fn rx3_a06_every_build_failure_holds_what_it_made() {
        let _test = lock(&TEST_LOCK);
        let roles = [tx(0, 0), rx(0, 0, 0)];
        // The calls of a whole open: the log's lines after the first, "open", are calls 1, 2, ...
        let device = fresh("a06-count");
        device.replay_open_from(&roles, partial("")).unwrap();
        let whole = log(raw_of(&device));
        forget(device);
        let build = whole.iter().rposition(|l| l == "info").unwrap();
        assert!(whole[build + 1..].iter().any(|l| l == "commit") && whole.len() > build + 8, "{whole:?}");
        for n in 1..whole.len() {
            for (code, lost) in [(47, false), (30, true)] {
                let what = format!("call {n} ({}) answering {code}", whole[n]);
                let (_, live, frees) = stats();
                let device = fresh("a06");
                let error = device.replay_open_from(&roles, partial(&format!("fail {n} {code}"))).expect_err(&what);
                assert_eq!(error.lost, lost, "{what}: {error}");
                if lost {
                    assert_eq!((stats().1, stats().2), (live + 1, frees), "{what}: a lost device's handle is not freed");
                    let kept = lock(&device.replay).as_ref().map(|h| h.raw).unwrap_or_else(|| panic!("{what}: it is kept in the slot"));
                    let made = whole[1..n].iter().filter(|l| l.starts_with("stream ") || l.starts_with("rx_stream ")).count();
                    assert_eq!(held_streams(kept), made as i64, "{what}: every streamer made is held by the handle");
                    assert!(device.replay_open_from(&roles, |_| Ok(std::ptr::null_mut())).is_err_and(|e| e.lost && !e.reached), "{what}: then lost");
                    drop(device);
                    lock(&KEPT).retain(|k| k.args != "a06");
                    continue;
                }
                assert_eq!((stats().1, stats().2), (live, frees + 1), "{what}: freed once");
                assert!(lock(&device.replay).is_none(), "{what}");
                if n <= build {
                    // Nothing was wired: the device opens again.
                    device.replay_open_from(&roles, partial("")).unwrap_or_else(|e| panic!("{what}: {e}"));
                } else {
                    let before = stats().0;
                    for again in [&roles[..], &[]] {
                        let refused = device.replay_open_from(again, |_| panic!("{what}: nothing is acquired")).expect_err(&what);
                        assert!(!refused.lost && refused.message == half_built().message, "{what}: {refused}");
                    }
                    assert_eq!(device.set_subdev_spec(Dir::Rx, "A:0").expect_err(&what).message, half_built().message, "{what}");
                    assert_eq!(stats().0, before + 1, "{what}: no native call (the counter's own reading is one)");
                }
                forget(device);
            }
        }
    }

    #[test]
    fn rx3_a07_a_second_open() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("a07");
        let roles = [tx(0, 0), rx(1, 0, 1)];
        let first = opened_as(&device, &roles, &[]).unwrap();
        let h = raw_of(&device);
        ctl(h, "clear");
        let again = device.replay_open_from(&roles, |_| panic!("no second handle")).unwrap();
        let second = log(h);
        ctl(h, "clear");
        let refused = [
            device.replay_open_from(&[tx(0, 0)], |_| panic!("no second handle")),
            device.replay_open_from(&[tx(0, 0), rx(1, 0, 1), ReplayRole::Unused], |_| panic!("no second handle")),
            device.replay_open_from(&[], |_| panic!("no second handle")),
        ];
        let after_refusals = log(h);
        device.mark_lost();
        let lost = device.replay_open_from(&roles, |_| panic!("no second handle"));
        forget(device);
        assert_eq!(again, first);
        assert_eq!(second, ["radios", "rx_stop 0/Radio#0 0", "rx_stop 0/Radio#0 1", "rx_stop 0/Radio#1 0", "rx_stop 0/Radio#1 1", "stop 0", "stop 1"]);
        for refused in refused {
            assert!(refused.is_err_and(|e| !e.lost && e.message.contains("other roles")));
        }
        assert_eq!(after_refusals, Vec::<String>::new(), "a refused second open makes no call");
        assert!(lost.is_err_and(|e| e.lost && !e.reached));
        let fake = crate::FakeDevice::new(crate::FakeConfig { clock: crate::ClockMode::Manual, replay: Some(crate::FakeReplayConfig::default()), ..crate::FakeConfig::default() });
        let first = fake.replay_open(&[tx(0, 0)]).unwrap();
        assert_eq!(fake.replay_open(&[tx(0, 0), ReplayRole::Unused]).unwrap(), first, "Unused past the end is the same table");
        assert!(fake.replay_open(&[tx(1, 1)]).is_err_and(|e| !e.lost && e.message.contains("other roles")), "Fake");
    }

    #[test]
    fn rx3_a08_both_specs_are_fixed_while_a_role_is_held() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("a08");
        opened_as(&device, &[rx(0, 0, 0)], &[]).unwrap();
        let held = [device.set_subdev_spec(Dir::Rx, "A:0"), device.set_subdev_spec(Dir::Tx, "A:0")];
        forget(device);
        let device = fresh("a08-none");
        opened_as(&device, &[], &[]).unwrap();
        let free = [device.set_subdev_spec(Dir::Rx, "A:0"), device.set_subdev_spec(Dir::Tx, "A:0")];
        forget(device);
        for answer in held {
            assert!(answer.is_err_and(|e| !e.lost && e.message.contains("cannot change while a Replay port has a role")));
        }
        assert!(free.iter().all(Result::is_ok), "{free:?}");
        let fake = || crate::FakeDevice::new(crate::FakeConfig { clock: crate::ClockMode::Manual, replay: Some(crate::FakeReplayConfig::default()), ..crate::FakeConfig::default() });
        let held = fake();
        held.replay_open(&[rx(0, 0, 0)]).unwrap();
        for dir in [Dir::Rx, Dir::Tx] {
            assert!(held.set_subdev_spec(dir, "A:0 B:0").is_err_and(|e| !e.lost && e.message.contains("has a role")), "Fake, {dir:?}");
        }
        let free = fake();
        free.replay_open(&[]).unwrap();
        for dir in [Dir::Rx, Dir::Tx] {
            free.set_subdev_spec(dir, "A:0 B:0").unwrap();
        }
    }

    #[test]
    fn rx3_a09_a_send_needs_the_transmit_role() {
        let _test = lock(&TEST_LOCK);
        for (roles, port) in [(&[rx(0, 0, 0), tx(1, 1)][..], 0), (&[tx(0, 0)][..], 1)] {
            let device = fresh("a09");
            opened_as(&device, roles, &[]).unwrap();
            let h = raw_of(&device);
            ctl(h, "clear");
            let answers = [device.replay_send(port, &[], Duration::ZERO), device.replay_send(port, &[[0, 0]], Duration::ZERO)];
            if roles.len() == 1 {
                let unused = device.replay_play(&ReplayPlay { port: 1, offset_bytes: 0, buffer_bytes: 8, num_samps: 2, at: None, eob: true });
                assert!(unused.is_err_and(|e| !e.lost && e.message.contains("not connected")), "a port with no role is not played");
            }
            // The native layer's own answer, past the Rust check.
            let iq = [0i16; 2];
            let mut sent = 0;
            // SAFETY: a live handle, one sample and an output.
            let (code, message) = run(|e, n| unsafe { ffi::ezsdr_replay_send(h, port, iq.as_ptr(), 1, 0.0, &mut sent, e, n) });
            let got = log(h);
            forget(device);
            for answer in answers {
                assert!(answer.is_err_and(|e| !e.lost && e.message.contains("no transmit role")), "{roles:?} port {port}");
            }
            assert_eq!(code, 43, "{message}");
            assert_eq!(got, Vec::<String>::new(), "no send reached UHD");
            let fake = crate::FakeDevice::new(crate::FakeConfig { clock: crate::ClockMode::Manual, replay: Some(crate::FakeReplayConfig::default()), ..crate::FakeConfig::default() });
            fake.replay_open(roles).unwrap();
            for samples in [&[][..], &[[0, 0]][..]] {
                assert!(fake.replay_send(port, samples, Duration::ZERO).is_err_and(|e| !e.lost && e.message.contains("no transmit role")), "Fake, {roles:?} port {port}");
            }
        }
    }

    #[test]
    fn rx3_a10_the_receive_spec_gives_slot_and_front_end() {
        let _test = lock(&TEST_LOCK);
        let cases = [("A:0 A:1", rx(0, 1, 1), true), ("A:0 A:1", rx(0, 0, 1), false), ("B:1", rx(1, 1, 0), true), ("B:1", rx(1, 0, 0), false), ("B:1", rx(0, 1, 0), false)];
        let mut answers = Vec::new();
        for (spec, role, _) in cases {
            *lock(&RX_SPEC) = spec.to_owned();
            let device = fresh("a10");
            answers.push(opened_as(&device, &[role], &[]).is_ok());
            forget(device);
        }
        lock(&RX_SPEC).clear();
        assert_eq!(answers, cases.map(|(_, _, ok)| ok));
    }

    /// Ports, slots, front ends and channels that differ from one another (receive spec `A:0 A:1 B:0`, four ports): port 2 is slot 0, front end 1, channel 1 and port 3 slot 1, front end 0, channel 2.
    fn mixed(device: &UhdDevice) {
        *lock(&RX_SPEC) = "A:0 A:1 B:0".to_owned();
        let open = opened_as(device, &[tx(0, 0), tx(1, 1), rx(0, 1, 1), rx(1, 0, 2)], &["info 1073741824 8 4"]);
        lock(&RX_SPEC).clear();
        open.unwrap();
    }

    #[test]
    fn rx3_a11_a_receive_stop_reaches_its_ports_radio_and_the_graph_is_built_once() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("a11");
        mixed(&device);
        let h = raw_of(&device);
        ctl(h, "clear");
        let stops = [device.replay_rx_stop(Some(2)), device.replay_rx_stop(Some(3))];
        let got = log(h);
        ctl(h, "clear");
        let refused = [device.replay_rx_stop(Some(0)), device.replay_rx_stop(Some(4))];
        let (mut packet, mut max) = (0u32, 0usize);
        // SAFETY: a live handle, no role and two outputs.
        let again = run(|e, n| unsafe { ffi::ezsdr_replay_build(h, std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut packet, &mut max, e, n) });
        let after = log(h);
        forget(device);
        assert_eq!(stops, [Ok(()), Ok(())]);
        assert_eq!(got, ["rx_stop 0/Radio#0 1", "rx_stop 0/Radio#1 0"]);
        for answer in refused {
            assert!(answer.is_err_and(|e| !e.lost && e.message.contains("UHD error 43")));
        }
        assert_eq!(again.0, 43, "{}", again.1);
        assert_eq!(after, Vec::<String>::new(), "a refusal makes no UHD call");
    }

    #[test]
    fn rx3_a13_a_host_streamer_takes_no_channel_with_a_role() {
        let _test = lock(&TEST_LOCK);
        // Transmit channel 0 and receive channel 1 have roles, so a mixed-up direction shows. An empty list is channel 0.
        let roles = [tx(0, 0), rx(1, 0, 1)];
        let device = fresh("a13");
        opened_as(&device, &roles, &[]).unwrap();
        OPEN_STREAM_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
        lock(&OPEN_FORMATS).clear();
        let native = [device.rx_open(0, &[1]), device.tx_open(0, &[0]), device.tx_open(0, &[]), device.tx_open(0, &[1, 0])];
        let called = lock(&OPEN_FORMATS).len();
        // Channels without a role in that direction; the empty list is receive channel 0 again, so the first streamer is closed before it.
        let free = |device: &dyn Device| {
            let first = device.rx_open(0, &[0]);
            device.rx_close(0);
            let empty = device.rx_open(1, &[]);
            device.rx_close(1);
            [first, empty, device.tx_open(0, &[1])]
        };
        let native_free = free(&device);
        OPEN_STREAM_CODE.store(NO_CODE, Ordering::SeqCst);
        forget(device);
        let fake = replay_fake();
        fake.replay_open(&roles).unwrap();
        let faked = [fake.rx_open(0, &[1]), fake.tx_open(0, &[0]), fake.tx_open(0, &[]), fake.tx_open(0, &[1, 0])];
        let faked_free = free(&fake);
        for (device, answers) in [("device", native), ("Fake", faked)] {
            for (call, answer) in ["rx_open [1]", "tx_open [0]", "tx_open []", "tx_open [1, 0]"].into_iter().zip(answers) {
                assert!(answer.is_err_and(|e| !e.lost && e.message.contains("has a Replay role; no host streamer takes it")), "{device}: {call}");
            }
        }
        assert_eq!(called, 0, "no native streamer call for a refused open");
        for (call, answer) in ["rx_open [0]", "rx_open []", "tx_open [1]"].into_iter().cycle().zip(native_free.into_iter().chain(faked_free)) {
            assert_eq!(answer, Ok(()), "{call}: a channel without a role in that direction");
        }
    }

    fn replay_fake() -> crate::FakeDevice {
        crate::FakeDevice::new(crate::FakeConfig { clock: crate::ClockMode::Manual, replay: Some(crate::FakeReplayConfig::default()), ..crate::FakeConfig::default() })
    }

    #[test]
    fn rx3_a16_a_lost_device_with_a_role_held_answers_lost() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("a16");
        opened_as(&device, &[tx(0, 0), rx(1, 0, 1)], &[]).unwrap();
        device.mark_lost();
        let answers = [device.set_subdev_spec(Dir::Rx, "A:0"), device.rx_open(0, &[1]), device.tx_open(0, &[0])];
        forget(device);
        for answer in answers {
            assert!(answer.is_err_and(|e| e.lost && !e.reached));
        }
    }

    #[test]
    fn rx3_a17_a_replay_open_takes_no_channel_that_had_a_host_streamer() {
        let _test = lock(&TEST_LOCK);
        OPEN_STREAM_CODE.store(UHD_ERROR_NONE, Ordering::SeqCst);
        let open_host = |device: &dyn Device, dir, channels: &[usize]| if dir == Dir::Rx { device.rx_open(0, channels) } else { device.tx_open(0, channels) };
        let close = |device: &dyn Device, dir| if dir == Dir::Rx { device.rx_close(0) } else { device.tx_close(0) };
        let refusal =
            |answer: Result<ReplayInfo, DeviceError>| answer.is_err_and(|e| !e.lost && e.message.contains("has had a host streamer on this device") && e.message.ends_with("open the device again"));
        // Each table takes channel 1 of `dir`; `other` takes channel 0 of it and channel 1 of the other direction.
        for (dir, roles, other) in [(Dir::Rx, [tx(0, 0), rx(1, 0, 1)], [tx(1, 1), rx(0, 0, 0)]), (Dir::Tx, [tx(1, 1), rx(0, 0, 0)], [tx(0, 0), rx(1, 0, 1)])] {
            for case in ["open", "closed", "closed, a call still holding it", "reopened on another channel"] {
                let device = fresh("a17");
                open_host(&device, dir, &[1]).unwrap();
                let held = (case == "closed, a call still holding it").then(|| (lock(&device.rx).get(&0).cloned(), lock(&device.tx).get(&0).cloned()));
                match case {
                    "open" => {}
                    "reopened on another channel" => open_host(&device, dir, &[0]).unwrap(),
                    _ => close(&device, dir),
                }
                let refused = device.replay_open_from(&roles, |_| panic!("refused before anything native"));
                let half = device.half_built.load(Ordering::SeqCst);
                drop(held);
                forget(device);
                assert!(refusal(refused) && !half, "device, {dir:?}, {case}");
            }
            // A role on the channel that had no streamer of that direction passes, and so does the same table again with a streamer on a channel it leaves free.
            let device = fresh("a17");
            open_host(&device, dir, &[1]).unwrap();
            let first = opened_as(&device, &other, &[]);
            let (free_dir, free) = if dir == Dir::Rx { (Dir::Rx, 1) } else { (Dir::Tx, 1) };
            let streamer = open_host(&device, free_dir, &[free]);
            let again = opened_as(&device, &other, &[]);
            forget(device);
            assert!(first.is_ok() && streamer.is_ok() && again.is_ok(), "{dir:?}: {first:?} {streamer:?} {again:?}");
            // An empty list is channel 0.
            let device = fresh("a17");
            open_host(&device, dir, &[]).unwrap();
            close(&device, dir);
            let refused = device.replay_open_from(&other, |_| panic!("refused before anything native"));
            forget(device);
            assert!(refusal(refused), "device, {dir:?}, the empty list");
            // The Fake, open and closed; a change of the spec does not clear it.
            for closed in [false, true] {
                let fake = replay_fake();
                open_host(&fake, dir, &[1]).unwrap();
                if closed {
                    close(&fake, dir);
                    fake.set_subdev_spec(dir, "A:0 B:0").unwrap();
                }
                assert!(refusal(fake.replay_open(&roles)), "Fake, {dir:?}, closed {closed}");
                assert!(fake.replay_log().is_empty(), "nothing was stopped or built");
                fake.replay_open(&other).unwrap();
            }
        }
        OPEN_STREAM_CODE.store(NO_CODE, Ordering::SeqCst);
    }

    #[test]
    fn rx3_a14_a_failed_native_build_holds_no_role() {
        let _test = lock(&TEST_LOCK);
        let mut h = substitute();
        let (mut mem, mut word, mut ports) = (0u64, 0u32, 0usize);
        // SAFETY: a live handle and three outputs.
        assert_eq!(run(|e, n| unsafe { ffi::ezsdr_replay_info(h, &mut mem, &mut word, &mut ports, e, n) }).0, 0);
        let build = |h, kind: i32| {
            let (mut packet, mut max) = (0u32, 0usize);
            // SAFETY: a live handle, one role in three arrays and two outputs.
            run(|e, n| unsafe { ffi::ezsdr_replay_build(h, &kind, &0, &0, 1, &mut packet, &mut max, e, n) })
        };
        ctl(h, "fail commit 47");
        assert_eq!(build(h, 1).0, 47);
        ctl(h, "clear");
        let iq = [0i16; 2];
        let mut sent = 0;
        // SAFETY: a live handle, one sample and an output.
        let send = run(|e, n| unsafe { ffi::ezsdr_replay_send(h, 0, iq.as_ptr(), 1, 0.0, &mut sent, e, n) });
        assert_eq!(send.0, 43, "{}", send.1);
        assert_eq!(log(h), Vec::<String>::new(), "nothing reaches UHD");
        free(&mut h);
        let mut h = substitute();
        // The port count is read first, so that the refusal below is the kind's.
        // SAFETY: a live handle and three outputs.
        assert_eq!(run(|e, n| unsafe { ffi::ezsdr_replay_info(h, &mut mem, &mut word, &mut ports, e, n) }).0, 0);
        ctl(h, "clear");
        let unknown = build(h, 3);
        assert_eq!(unknown.0, 43, "{}", unknown.1);
        assert_eq!(log(h), Vec::<String>::new(), "an unknown kind wires nothing");
        free(&mut h);
    }

    #[test]
    fn rx3_a15_a_lost_device_answers_lost_before_half_built() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("a15");
        assert!(opened_as(&device, &[tx(0, 0)], &["fail commit 47"]).is_err());
        assert_eq!(device.set_subdev_spec(Dir::Rx, "A:0").unwrap_err().message, half_built().message);
        device.mark_lost();
        let lost = device.set_subdev_spec(Dir::Rx, "A:0");
        forget(device);
        assert!(lost.is_err_and(|e| e.lost && !e.reached));
    }

    /// Every Replay call of a device, by name (the nine calls and the routes), for the tests of what all of them answer alike.
    fn all_calls(device: &UhdDevice) -> Vec<(&'static str, Option<DeviceError>)> {
        vec![
            ("rx_stop", device.replay_rx_stop(None).err()),
            ("routes", device.replay_routes().err()),
            ("record", device.replay_record(0, 0, 8).err()),
            ("send", device.replay_send(0, &[[0, 0]], Duration::ZERO).err()),
            ("send empty", device.replay_send(0, &[], Duration::ZERO).err()),
            ("fullness", device.replay_fullness(0).err()),
            ("restart", device.replay_record_restart(0).err()),
            ("play", device.replay_play(&play(0, None, true)).err()),
            ("stop", device.replay_stop(0).err()),
            ("poll", device.replay_poll().err()),
            ("rx_start", device.replay_rx_start(0, 2, 0).err()),
            ("recv", device.replay_recv(0, &mut [], Duration::ZERO).err()),
        ]
    }

    #[test]
    fn rp2_s11_a_lost_device_answers_lost_in_every_call_opened_or_not() {
        let _test = lock(&TEST_LOCK);
        let bare = fresh("s11-bare");
        bare.mark_lost();
        for (name, error) in all_calls(&bare) {
            assert!(error.is_some_and(|e| e.lost && !e.reached), "{name}: a lost device that never opened its block answers lost, not `not open`");
        }
        forget(bare);
        let open = fresh("s11-open");
        opened(&open, &[]).unwrap();
        open.mark_lost();
        for (name, error) in all_calls(&open) {
            assert!(error.is_some_and(|e| e.lost), "{name}");
        }
        forget(open);
        // A device that is not lost answers `not open`, a refusal.
        let fine = fresh("s11-fine");
        for (name, error) in all_calls(&fine) {
            assert!(error.is_some_and(|e| !e.lost && e.message.contains("not open")), "{name}");
        }
        forget(fine);
    }

    #[test]
    fn rp2_s13_an_empty_send_on_a_bad_port_is_refused() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("s13");
        opened(&device, &[]).unwrap();
        let error = device.replay_send(2, &[], Duration::ZERO).unwrap_err();
        assert!(!error.lost && error.message.contains("UR-2b"), "{error}");
        assert_eq!(device.replay_send(1, &[], Duration::ZERO).unwrap(), 0);
        forget(device);
    }

    #[test]
    fn rp2_s14_the_send_timeout_is_one_deadline_for_the_whole_call() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("s14");
        opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        // Ten packets of 100 samples, each taking 100 ms on the link, against a deadline of 350 ms: the call sends the packets that fit and answers how many (a short count), not ten times the deadline.
        ctl(h, "packet 100");
        ctl(h, "delay 100");
        ctl(h, "clear");
        // Slow mode: a packet moves whatever its timeout (UHD sends when a buffer is free), so only the call's own deadline check stops the loop.
        ctl(h, "slow 1");
        let samples = vec![[1i16, 2]; 1000];
        let sent = device.replay_send(0, &samples, Duration::from_millis(350)).unwrap_or(usize::MAX);
        ctl(h, "slow 0");
        let timeouts: Vec<f64> = log(h).iter().filter_map(|l| l.strip_prefix("send 0 100 ")).map(|l| l.split(' ').next().unwrap().parse().unwrap()).collect();
        // A packet that cannot go within the time it is given moves nothing (the substitute honours its timeout): `op_timeout`, a refusal and not a loss. A first packet that moves nothing is the same.
        // Both results are taken, and the device forgotten, before any assertion: a failing assertion with the device alive would drop it with a native handle open and end the process, not the test.
        let late = device.replay_send(0, &samples[..100], Duration::from_millis(20));
        ctl(h, "zero");
        let empty = device.replay_send(0, &samples, Duration::from_millis(350));
        forget(device);
        // Load-robust: every packet takes at least 100 ms, so at most four fit in 350 ms (the fifth would start past it) and the first always goes; how many in between depends on the machine.
        assert!(sent % 100 == 0 && (100..=400).contains(&sent), "whole packets, no more than the deadline allows: {sent}");
        assert!((sent / 100..=sent / 100 + 1).contains(&timeouts.len()) && timeouts.windows(2).all(|w| w[1] < w[0]) && timeouts[0] <= 0.35, "each packet gets what is left: {timeouts:?}");
        let error = late.expect_err("a 100 ms packet cannot go in 20 ms");
        assert!(!error.lost && error.message.contains("UHD error 47"), "{error}");
        let error = empty.expect_err("a first packet that moves nothing");
        assert!(!error.lost, "{error}");
    }

    #[test]
    fn rp2_s15_two_drains_never_interleave() {
        let _test = lock(&TEST_LOCK);
        let device = Arc::new(fresh("s15"));
        opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        for _ in 0..REPLAY_QUEUE + 2 {
            ctl(h, "report 2 0 0 0 0.0");
        }
        ctl(h, "gate poll");
        let release = Release::new(h);
        let (first, first_done) = mpsc::channel();
        let first_thread = {
            let device = device.clone();
            std::thread::spawn(move || {
                let _ = first.send(device.replay_poll().map(|p| (p.reports.len(), p.full)));
            })
        };
        wait_held(h);
        let (second, second_done) = mpsc::channel();
        let second_thread = {
            let device = device.clone();
            std::thread::spawn(move || {
                let _ = second.send(device.replay_poll().map(|p| (p.reports.len(), p.full)));
            })
        };
        // The second drain waits for the first (it does not take the rest of the queue meanwhile, which would split the full drain).
        std::thread::sleep(Duration::from_millis(300));
        assert!(second_done.try_recv().is_err(), "the second drain waits for the first");
        release.release();
        assert_eq!(first_done.recv_timeout(Duration::from_secs(5)).unwrap().unwrap(), (REPLAY_QUEUE, true));
        assert_eq!(second_done.recv_timeout(Duration::from_secs(5)).unwrap().unwrap(), (2, false));
        // Joined, so no thread still holds the device when it is freed (the native live count is global).
        first_thread.join().unwrap();
        second_thread.join().unwrap();
        forget(device);
    }

    /// The substitute's real open sequence, after `script`; the handle it leaves (null when none) and the error.
    fn partial(script: &str) -> impl FnOnce(&AtomicBool) -> Result<*mut ffi::ezsdr_replay, PartialOpen> + '_ {
        move |lost| {
            let script = CString::new(script).unwrap();
            let mut raw: *mut ffi::ezsdr_replay = std::ptr::null_mut();
            let (code, buffer) = native_text(|e, n| unsafe { ffi::ezsdr_replay_selftest_open(script.as_ptr(), &mut raw, e, n) });
            check_replay(lost, "ezsdr_replay_open", code, false, &buffer).map_err(|error| PartialOpen { raw, error })?;
            Ok(raw)
        }
    }

    fn held_streams(h: *mut ffi::ezsdr_replay) -> i64 {
        let mut held = -1;
        assert_eq!(unsafe { ffi::ezsdr_replay_selftest_streams(h, &mut held) }, 0);
        held
    }

    #[test]
    fn rp2_s17_a_poll_queued_behind_a_poll_sees_the_loss() {
        let _test = lock(&TEST_LOCK);
        let device = Arc::new(fresh("s17"));
        opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        ctl(h, "clear");
        ctl(h, "gate poll");
        let release = Release::new(h);
        let first = {
            let device = device.clone();
            std::thread::spawn(move || device.replay_poll().is_ok())
        };
        wait_held(h);
        let second = {
            let device = device.clone();
            std::thread::spawn(move || device.replay_poll().err().map(|e| e.lost))
        };
        std::thread::sleep(Duration::from_millis(300));
        device.mark_lost();
        release.release();
        assert!(first.join().unwrap(), "the drain that was running finishes");
        assert_eq!(second.join().unwrap(), Some(true), "the queued poll sees the loss");
        assert_eq!(log(h), ["record_poll", "poll"], "and never reaches the native layer");
        forget(device);
    }

    /// The lines the substitutes freed since the last read.
    fn freed() -> Vec<String> {
        let mut buffer = vec![0u8; 4096];
        // SAFETY: a null handle reads the release lines; the buffer is writable.
        assert_eq!(unsafe { ffi::ezsdr_replay_selftest_log(std::ptr::null_mut(), buffer.as_mut_ptr().cast(), buffer.len()) }, 0);
        text(&buffer).lines().map(str::to_owned).collect()
    }

    fn recvs(h: *mut ffi::ezsdr_replay) -> usize {
        log(h).iter().filter(|l| l.starts_with("recv ")).count()
    }

    #[test]
    fn rx3_b01_commands_reach_the_ports_own_radio() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("b01");
        mixed(&device);
        let h = raw_of(&device);
        ctl(h, "clear");
        let tick = 3 * MCR as i64 + MCR as i64 / 4;
        device.replay_rx_start(2, 32, tick).unwrap();
        device.replay_rx_start(3, (1 << 48) - 1, 0).unwrap();
        let refused = [device.replay_rx_start(3, 0, tick), device.replay_rx_start(3, 1 << 48, tick)];
        // The C++ layer keeps the same rule as the last line.
        // SAFETY: a live substitute handle.
        let native = [0, 1 << 48].map(|count| run(|e, l| unsafe { ffi::ezsdr_replay_rx_start(h, 3, count, 0, 0.0, e, l) }));
        device.replay_rx_stop(Some(2)).unwrap();
        device.replay_rx_stop(Some(3)).unwrap();
        device.replay_rx_stop(None).unwrap();
        let got = log(h);
        forget(device);
        for answer in refused {
            assert!(answer.is_err_and(|e| !e.lost && e.message.starts_with("UR-2c: rx_start:")));
        }
        for (code, message) in native {
            assert_eq!(code, 43, "{message}");
        }
        assert_eq!(
            got,
            [
                "rx_start 0/Radio#0 1 DONE 32 3+0.250000000",
                "rx_start 0/Radio#1 0 DONE 281474976710655 0+0.000000000",
                "rx_stop 0/Radio#0 1",
                "rx_stop 0/Radio#1 0",
                "radios",
                "rx_stop 0/Radio#0 0",
                "rx_stop 0/Radio#0 1",
                "rx_stop 0/Radio#1 0",
                "rx_stop 0/Radio#1 1",
            ]
        );
    }

    #[test]
    fn rx3_b10_a_failed_radio_stop_stops_the_rest_and_a_loss_stops_nothing_more() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("b10");
        mixed(&device);
        let h = raw_of(&device);
        let all = ["radios", "rx_stop 0/Radio#0 0", "rx_stop 0/Radio#0 1", "rx_stop 0/Radio#1 0", "rx_stop 0/Radio#1 1"];
        ctl(h, "clear");
        ctl(h, "fail rx_stop 47");
        ctl(h, "fail rx_stop 43");
        let refused = device.replay_rx_stop(None);
        let tried = log(h);
        ctl(h, "clear");
        ctl(h, "fail rx_stop 70");
        let foreign = device.replay_rx_stop(None);
        let tried_foreign = log(h);
        for code in [30, 21, 31, 44] {
            // At the first radio, and after a failure that is no loss.
            for before in [0, 1] {
                ctl(h, "clear");
                (0..before).for_each(|_| ctl(h, "fail rx_stop 47"));
                ctl(h, &format!("fail rx_stop {code}"));
                let lost = device.replay_rx_stop(None);
                let (cut, marked) = (log(h), device.lost.swap(false, Ordering::SeqCst));
                assert!(marked && lost.is_err_and(|e| e.lost && e.message.contains(&format!("UHD error {code}"))), "{code} after {before}");
                assert_eq!(cut, all[..2 + before], "{code} after {before}: nothing after a loss");
            }
        }
        forget(device);
        assert!(refused.is_err_and(|e| !e.lost && e.message.contains("UHD error 47")));
        assert!(foreign.is_err_and(|e| !e.lost && e.message.contains("UHD error 70")), "an exception that is not UHD's");
        assert_eq!((tried, tried_foreign), (all.map(String::from).to_vec(), all.map(String::from).to_vec()), "every radio is STOPped");
    }

    #[test]
    fn rx3_b02_a_port_without_the_receive_role_is_refused() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("b02");
        opened_as(&device, &[tx(0, 0)], &[]).unwrap();
        let h = raw_of(&device);
        ctl(h, "clear");
        let mut buffer = vec![[0; 2]; 1996];
        let mut answers = Vec::new();
        for port in [0, 1, 5] {
            answers.push(("rx_start", port, device.replay_rx_start(port, 32, 0).err()));
            answers.push(("rx_stop", port, device.replay_rx_stop(Some(port)).err()));
            answers.push(("recv", port, device.replay_recv(port, &mut buffer, Duration::ZERO).err()));
        }
        let got = log(h);
        forget(device);
        for (call, port, error) in answers {
            assert!(error.as_ref().is_some_and(|e| !e.lost && e.message.contains("UHD error 43")), "{call} of port {port}: {error:?}");
        }
        assert_eq!(got, Vec::<String>::new(), "no command reaches UHD");
    }

    #[test]
    fn rx3_b03_recv_translates_each_answer() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("b03");
        opened_as(&device, &[rx(0, 0, 0)], &[]).unwrap();
        let h = raw_of(&device);
        let mut buffer = vec![[0; 2]; 1996];
        let tick = 3 * MCR as i64 + MCR as i64 / 4;
        let packet = |samples, tick, eob| ReplayRecv::Packet { samples, tick, eob };
        // `rx <error> <out of sequence> <samples> <has time> <full> <frac> <eob>`; no script is UHD's timeout.
        let cases = [
            ("rx 0 0 100 1 3 0.25 0", packet(100, Some(tick), false)),
            ("rx 0 0 5 0 0 0.0 1", packet(5, None, true)),
            ("rx 0 0 0 0 0 0.0 1", packet(0, None, true)),
            ("rx 0 0 0 0 0 0.0 0", packet(0, None, false)),
            ("rx 1 0 0 0 0 0.0 0", ReplayRecv::Timeout),
            ("rx 8 1 0 0 0 0.0 0", ReplayRecv::Sequence),
            ("rx 8 0 0 0 0 0.0 0", ReplayRecv::Other(8)),
            ("rx 15 0 7 0 0 0.0 0", ReplayRecv::Other(15)),
            ("clear", ReplayRecv::Timeout),
        ];
        let mut got = Vec::new();
        for (script, _) in cases {
            ctl(h, script);
            got.push(device.replay_recv(0, &mut buffer, Duration::from_millis(1)));
        }
        ctl(h, "rx 0 0 3 0 0 0.0 0");
        buffer.fill([-1; 2]);
        device.replay_recv(0, &mut buffer, Duration::from_millis(1)).unwrap();
        let written = buffer[..4].to_vec();
        let mut failed = Vec::new();
        for (code, lost) in [(30, true), (21, true), (31, true), (44, true), (43, false)] {
            ctl(h, &format!("fail recv {code}"));
            let error = device.replay_recv(0, &mut buffer, Duration::from_millis(1));
            failed.push((code, lost, error, device.lost.swap(false, Ordering::SeqCst)));
        }
        forget(device);
        for ((script, expected), got) in cases.into_iter().zip(got) {
            assert_eq!(got, Ok(expected), "{script}");
        }
        assert_eq!(written, [[0, 0], [1, 0], [2, 0], [-1, -1]], "the packet's samples and no more");
        for (code, lost, error, marked) in failed {
            assert!(error.is_err_and(|e| e.lost == lost) && marked == lost, "recv answering {code}");
        }
    }

    #[test]
    fn rx4_b21_recv_waits_at_least_its_timeout_in_uhd_s_milliseconds() {
        // What UHD waits (`static_cast<int32_t>(timeout * 1000)`, rx_streamer_impl.hpp): never less than asked.
        for micros in (0..100_000u64).chain((1..400_000).map(|ms| ms * 1_000)) {
            let waited = (replay_recv_secs(Duration::from_micros(micros)) * 1000.0) as i32;
            assert_eq!(waited, micros.div_ceil(1_000).max(1) as i32, "{micros} us");
        }
    }

    #[test]
    fn rx3_b04_recv_asks_for_one_packet_and_a_whole_buffer() {
        let _test = lock(&TEST_LOCK);
        let device = fresh("b04");
        opened_as(&device, &[rx(0, 0, 0)], &[]).unwrap();
        let h = raw_of(&device);
        ctl(h, "clear");
        let mut buffer = vec![[0; 2]; 1996];
        device.replay_recv(0, &mut buffer, Duration::from_micros(300)).unwrap();
        device.replay_recv(0, &mut buffer, Duration::from_millis(100)).unwrap();
        // w_r at D = 2040, 23.7264 ms: UHD would wait 23.
        device.replay_recv(0, &mut buffer, Duration::from_nanos(23_726_400)).unwrap();
        let short = device.replay_recv(0, &mut buffer[..1995], Duration::from_millis(1));
        // SAFETY: a live substitute handle and a buffer of the length passed.
        let native = run(|e, l| unsafe { ffi::ezsdr_replay_recv(h, 0, buffer.as_mut_ptr().cast(), 1995, 0.001, &mut Default::default(), e, l) });
        let got = log(h);
        forget(device);
        assert!(short.is_err_and(|e| !e.lost && e.message.starts_with("UR-2c: recv:") && e.message.contains("shorter than a packet of 1996")));
        assert_eq!(native.0, 43, "the C++ layer keeps the rule as the last line: {}", native.1);
        assert_eq!(got, ["recv 0 1996 0.001000000 one=1", "recv 0 1996 0.100000000 one=1", "recv 0 1996 0.024000000 one=1"], "a short buffer reaches no recv");
    }

    /// Two receive ports and a transmit port on a block of three.
    fn three(args: &str) -> Arc<UhdDevice> {
        let device = Arc::new(fresh(args));
        opened_as(&device, &[rx(0, 0, 0), rx(1, 0, 1), tx(0, 0)], &["info 1073741824 8 3"]).unwrap();
        ctl(raw_of(&device), "clear");
        device
    }

    type Recv = std::thread::JoinHandle<Result<ReplayRecv, DeviceError>>;

    fn recv_on(device: &Arc<UhdDevice>, port: usize) -> Recv {
        let device = device.clone();
        std::thread::spawn(move || device.replay_recv(port, &mut vec![[0; 2]; 1996], Duration::from_millis(1)))
    }

    #[test]
    fn rx3_b05_a_waiting_recv_blocks_no_other_call() {
        let _test = lock(&TEST_LOCK);
        let device = three("b05");
        let h = raw_of(&device);
        ctl(h, "gate recv");
        let release = Release::new(h);
        let held = recv_on(&device, 0);
        wait_held(h);
        let (done, answers) = mpsc::channel();
        let others = {
            let device = device.clone();
            std::thread::spawn(move || {
                let _ = done.send(("rx_start", device.replay_rx_start(0, 32, 0).is_ok()));
                let _ = done.send(("stop", device.replay_stop(2).is_ok()));
                let _ = done.send(("play", device.replay_play(&play(2, None, true)).is_ok()));
                let _ = done.send(("fullness", device.replay_fullness(2).is_ok()));
                let _ = done.send(("rx_stop", device.replay_rx_stop(Some(0)).is_ok()));
                let _ = done.send(("send", device.replay_send(2, &[[0, 0]], Duration::from_secs(1)).is_ok()));
                let _ = done.send(("poll", device.replay_poll().is_ok()));
                let _ = done.send(("recv of port 1", device.replay_recv(1, &mut vec![[0; 2]; 1996], Duration::ZERO).is_ok()));
            })
        };
        // The bound only ends a test whose call waits for the held `recv`.
        let got: Vec<_> = (0..8).map_while(|_| answers.recv_timeout(Duration::from_secs(10)).ok()).collect();
        release.release();
        others.join().unwrap();
        held.join().unwrap().unwrap();
        forget(device);
        assert_eq!(got.len(), 8, "a call waited for the held recv: only {got:?} returned");
        assert!(got.iter().all(|(_, ok)| *ok), "{got:?}");
    }

    /// Port 0's `recv` held in UHD and a second one of the port at the port's mutex.
    fn two_recvs(device: &Arc<UhdDevice>, h: *mut ffi::ezsdr_replay) -> (Release, Recv, Recv) {
        ctl(h, "gate recv");
        let release = Release::new(h);
        let first = recv_on(device, 0);
        wait_held(h);
        let (at, arrived) = mpsc::channel();
        *lock(&RECV_GAP) = Some(Box::new(move || at.send(()).unwrap()));
        let second = recv_on(device, 0);
        arrived.recv_timeout(Duration::from_secs(10)).unwrap();
        // Only lets a `recv` that takes no turn go on to UHD: a slow thread passes.
        std::thread::sleep(Duration::from_millis(300));
        (release, first, second)
    }

    #[test]
    fn rx3_b06_two_recvs_of_one_port_take_turns() {
        let _test = lock(&TEST_LOCK);
        let device = three("b06");
        let h = raw_of(&device);
        let (release, first, second) = two_recvs(&device, h);
        let meanwhile = (recvs(h), second.is_finished());
        release.release();
        first.join().unwrap().unwrap();
        second.join().unwrap().unwrap();
        let after = recvs(h);
        forget(device);
        assert_eq!(meanwhile, (1, false), "the second waits for the first");
        assert_eq!(after, 2);
    }

    #[test]
    fn rx3_b07_a_recv_queued_behind_a_recv_sees_the_loss() {
        let _test = lock(&TEST_LOCK);
        let device = three("b07");
        let h = raw_of(&device);
        let (release, first, second) = two_recvs(&device, h);
        device.mark_lost();
        release.release();
        let (first, second) = (first.join().unwrap(), second.join().unwrap());
        let later = device.replay_recv(1, &mut [], Duration::ZERO);
        let reached = recvs(h);
        freed();
        forget(device);
        let released = freed();
        assert_eq!(first, Ok(ReplayRecv::Timeout), "the recv that was running gives its own answer");
        assert!(second.is_err_and(|e| e.lost && !e.reached));
        assert!(later.is_err_and(|e| e.lost && !e.reached));
        assert_eq!(reached, 1, "neither reaches UHD");
        assert_eq!(released, Vec::<String>::new(), "a lost handle is kept");

        // Without a loss: the device's own hold on the handle goes while a `recv` waits, and the handle is freed only once that `recv` returned.
        let device = three("b07-free");
        let h = raw_of(&device);
        ctl(h, "gate recv");
        let release = Release::new(h);
        let held = recv_on(&device, 0);
        wait_held(h);
        freed();
        drop(lock(&device.replay).take());
        let meanwhile = freed();
        // A freed handle is not there to release.
        if meanwhile.is_empty() {
            release.release();
        } else {
            release.1.set(true);
        }
        let answer = held.join().unwrap();
        let after = freed();
        forget(device);
        assert_eq!(meanwhile, Vec::<String>::new(), "the running recv holds the handle");
        assert_eq!(answer, Ok(ReplayRecv::Timeout));
        assert_eq!(after, ["free rx_stream 1", "free rx_stream 0", "free stream 2", "free block", "free graph"]);
    }

    #[test]
    fn rx3_b08_the_drain_reads_both_queues_and_waits_for_neither() {
        let _test = lock(&TEST_LOCK);
        let device = Arc::new(fresh("b08"));
        opened(&device, &[]).unwrap();
        let h = raw_of(&device);
        ctl(h, "clear");
        ctl(h, "report 2 0 0 0 0.0");
        ctl(h, "report 1 1 0 0 0.0");
        for code in [2, 4, 8] {
            ctl(h, &format!("record_report {code}"));
        }
        let poll = device.replay_poll().unwrap();
        let lines = log(h);
        for _ in 0..REPLAY_QUEUE + 2 {
            ctl(h, "record_report 2");
        }
        let many = device.replay_poll().unwrap();
        let rest = device.replay_poll().unwrap();
        // A record poll that fails leaves the play reports queued: the next poll answers the ACK.
        ctl(h, "report 1 0 0 0 0.0");
        ctl(h, "fail record_poll 47");
        let refused = device.replay_poll();
        let healthy = device.replay_poll().unwrap();
        ctl(h, "fail record_poll 30");
        let failed = device.replay_poll();
        device.lost.store(false, Ordering::SeqCst);
        // A loss published while the first native call runs: the second is not made.
        ctl(h, "clear");
        ctl(h, "report 2 0 0 0 0.0");
        ctl(h, "record_report 8");
        ctl(h, "gate record_poll");
        let release = Release::new(h);
        let polling = {
            let device = device.clone();
            std::thread::spawn(move || device.replay_poll())
        };
        wait_held(h);
        device.mark_lost();
        release.release();
        let cut = polling.join().unwrap();
        let after = log(h);
        forget(device);
        assert_eq!((poll.reports.len(), poll.record, poll.full), (2, vec![2, 4, 8], false));
        assert_eq!(lines, ["record_poll", "record_poll", "record_poll", "record_poll", "poll", "poll", "poll"], "every record read without a timeout");
        assert_eq!((many.record.len(), many.full, rest.record.len()), (REPLAY_QUEUE, false, 2), "the record queue does not fill the play side's");
        assert!(refused.is_err_and(|e| !e.lost));
        assert_eq!(healthy.reports.iter().map(|r| r.code).collect::<Vec<_>>(), [TxCode::BurstAck]);
        assert!(failed.is_err_and(|e| e.lost));
        assert!(cut.is_err_and(|e| e.lost && !e.reached), "a loss between the two calls answers as a loss before the second");
        assert_eq!(after, ["record_poll", "record_poll"], "and no second call");
    }

    #[test]
    fn rx3_b09_free_order() {
        let _test = lock(&TEST_LOCK);
        // Two upload and two readout streamers, so both orders show.
        let device = fresh("b09");
        opened_as(&device, &[rx(0, 0, 0), rx(1, 0, 1), tx(0, 0), tx(1, 1)], &["info 1073741824 8 4"]).unwrap();
        freed();
        forget(device);
        let healthy = freed();
        let lost = fresh("b09-lost");
        opened_as(&lost, &[tx(0, 0), rx(1, 0, 1)], &[]).unwrap();
        lost.mark_lost();
        forget(lost);
        let kept = freed();
        assert_eq!(healthy, ["free rx_stream 1", "free rx_stream 0", "free stream 3", "free stream 2", "free block", "free graph"]);
        assert_eq!(kept, Vec::<String>::new(), "a lost handle is not freed");
    }
}
