// UR-3b: the native layer of the Replay block (RFNoC, UHD 4.10). The functions of `replay.h` call a `Backend`: `UhdBackend` is UHD's, `Recording` is
// the substitute the tests drive (it logs every call, fails a chosen one, holds one at a gate and hands back canned reports). Each function's first
// statement is `EZSDR_GUARD`, so no exception leaves the object. No thread is made here and nothing calls back; the caller serialises calls (UR-3b).
#include "replay.h"

#include <atomic>
#include <algorithm>
#include <chrono>
#include <condition_variable>
#include <cstdio>
#include <cstring>
#include <deque>
#include <memory>
#include <mutex>
#include <sstream>
#include <string>
#include <thread>
#include <vector>

#include <boost/exception/exception.hpp>
#include <uhd/error.h>
#include <uhd/exception.hpp>
#include <uhd/rfnoc/replay_block_control.hpp>
#include <uhd/rfnoc_graph.hpp>
#include <uhd/stream.hpp>
#include <uhd/types/metadata.hpp>
#include <uhd/types/stream_cmd.hpp>
#include <uhd/utils/graph_utils.hpp>

#define EZSDR_REPLAY_API extern "C"

namespace ezsdr {

std::atomic<int64_t> g_calls{0};
std::atomic<int64_t> g_live{0};
std::atomic<int64_t> g_frees{0};

struct Info {
    uint64_t mem = 0;
    uint32_t word = 0;
    size_t ports = 0;
};

struct Report {
    int32_t event = 0;
    size_t port = 0;
    bool has_time = false;
    int64_t full = 0;
    double frac = 0;
};

// The block a slot is: slot 0 is board A (Radio#0), slot 1 board B; the radio's port is 0 (VERIFIED: `x300_radio_control.cpp:124,1081-1083`; the route itself is asserted by `hw_8c_replay_connect`, 8c-3).
std::string radio_block(size_t slot) {
    return "0/Radio#" + std::to_string(slot);
}

// The seam is UHD's own calls, one virtual per call: `UhdBackend` forwards each to UHD and `Recording` stands in for it, so everything the `extern "C"`
// functions below decide (the stream command, the full-FIFO rule, the report translation, the upload metadata, the slot's block) runs on the tests.
class Backend {
public:
    virtual ~Backend() = default;
    // The fallible setup: one UHD call after another. The object exists first and holds each piece as it is made, so a throw in the middle leaves exactly what was made, to be freed with the object.
    virtual void setup(const char* args) = 0;
    virtual Info info() = 0;
    virtual void stop(size_t port) = 0;
    virtual void connect_through(size_t port, const std::string& radio, size_t radio_port) = 0;
    virtual void commit() = 0;
    virtual std::string routes() = 0;
    virtual void config_play(uint64_t offset, uint64_t buffer, size_t port) = 0;
    // Throws `uhd::op_failed` for a full command FIFO and for a failed control response alike.
    virtual void issue_stream_cmd(const uhd::stream_cmd_t& command, size_t port) = 0;
    virtual bool get_play_async_metadata(uhd::async_metadata_t& metadata) = 0;
    // UHD's `record` restarts the recording itself (`replay_block_control.cpp:223-231`, VERIFIED).
    virtual void record(uint64_t offset, uint64_t bytes, size_t port) = 0;
    virtual void record_restart(size_t port) = 0;
    // The samples one packet of the upload streamer carries: the unit a send's deadline is checked in.
    virtual size_t send_size(size_t port) = 0;
    virtual size_t send(size_t port, const int16_t* iq, size_t samples, const uhd::tx_metadata_t& metadata, double timeout) = 0;
    virtual uint64_t fullness(size_t port) = 0;
};

class UhdBackend : public Backend {
public:
    UhdBackend() = default;
    UhdBackend(const UhdBackend&) = delete;
    UhdBackend& operator=(const UhdBackend&) = delete;
    // Reverse order of making: the streamers, the block, the graph (a vector would free its elements in no promised order).
    ~UhdBackend() override {
        while (!uploads_.empty()) {
            uploads_.pop_back();
        }
        block_.reset();
        graph_.reset();
    }

    void setup(const char* args) override {
        graph_ = uhd::rfnoc::rfnoc_graph::make(uhd::device_addr_t(args));
        auto ids = graph_->find_blocks<uhd::rfnoc::replay_block_control>("Replay");
        if (ids.empty()) {
            throw uhd::lookup_error("this device has no Replay block");
        }
        block_ = graph_->get_block<uhd::rfnoc::replay_block_control>(ids.front());
        // One upload streamer per port into the block's input port of that number: graph work, done once here, before any C API streamer of the Provider.
        // Each streamer is stored before it is connected: UHD's connect can throw with the streamer half-attached, and a streamer that only a local holds would be unwound there (`rfnoc_graph.cpp:316-332, 461-471`).
        const size_t ports = block_->get_num_input_ports();
        uploads_.reserve(ports);
        for (size_t port = 0; port < ports; ++port) {
            uploads_.push_back(graph_->create_tx_streamer(1, uhd::stream_args_t("sc16", "sc16")));
            graph_->connect(uploads_.back(), 0, block_->get_block_id(), port);
        }
        graph_->commit();
    }

    Info info() override {
        Info info;
        info.mem = block_->get_mem_size();
        info.word = static_cast<uint32_t>(block_->get_word_size());
        info.ports = block_->get_num_input_ports();
        return info;
    }
    void stop(size_t port) override { block_->stop(port); }
    void connect_through(size_t port, const std::string& radio, size_t radio_port) override {
        uhd::rfnoc::connect_through_blocks(graph_, block_->get_block_id(), port, uhd::rfnoc::block_id_t(radio), radio_port);
    }
    void commit() override { graph_->commit(); }
    std::string routes() override {
        std::string text;
        for (const auto& edge : graph_->enumerate_active_connections()) {
            text += edge.src_blockid + ":" + std::to_string(edge.src_port) + " -> " + edge.dst_blockid + ":" + std::to_string(edge.dst_port) + "\n";
        }
        return text;
    }
    void config_play(uint64_t offset, uint64_t buffer, size_t port) override { block_->config_play(offset, buffer, port); }
    void issue_stream_cmd(const uhd::stream_cmd_t& command, size_t port) override { block_->issue_stream_cmd(command, port); }
    bool get_play_async_metadata(uhd::async_metadata_t& metadata) override { return block_->get_play_async_metadata(metadata, 0.0); }
    void record(uint64_t offset, uint64_t bytes, size_t port) override { block_->record(offset, bytes, port); }
    void record_restart(size_t port) override { block_->record_restart(port); }
    size_t send_size(size_t port) override { return uploads_.at(port)->get_max_num_samps(); }
    size_t send(size_t port, const int16_t* iq, size_t samples, const uhd::tx_metadata_t& metadata, double timeout) override {
        return uploads_.at(port)->send(iq, samples, metadata, timeout);
    }
    uint64_t fullness(size_t port) override { return block_->get_record_fullness(port); }

private:
    uhd::rfnoc::rfnoc_graph::sptr graph_;
    std::shared_ptr<uhd::rfnoc::replay_block_control> block_;
    std::vector<uhd::tx_streamer::sptr> uploads_;
};

[[noreturn]] void throw_code(int code) {
    switch (code) {
    case 21: throw uhd::usb_error(21, "scripted failure");
    case 30: throw uhd::io_error("scripted failure");
    case 31: throw uhd::os_error("scripted failure");
    case 43: throw uhd::value_error("scripted failure");
    case 44: throw uhd::runtime_error("scripted failure");
    case 47: throw uhd::op_failed("scripted failure");
    case 48: throw uhd::op_failed("[Replay] Play command queue is full");  // the full-queue text, scripted
    case 70: throw std::runtime_error("scripted failure");
    case 100: throw 1;
    default: throw uhd::runtime_error("scripted failure");
    }
}

std::string num(double value) {
    char text[64];
    std::snprintf(text, sizeof text, "%.9f", value);
    return text;
}

// The substitute: a Backend that does nothing but write down what it was asked and answer what it was told to.
class Recording : public Backend {
public:
    Recording() { log_.push_back("open"); }

    // What the real setup does in order: the graph, then per port a streamer (held as soon as it is made) and its connect, then the commit.
    void setup(const char*) override {
        enter("make", "make");
        size_t ports;
        {
            std::lock_guard<std::mutex> lock(mutex_);
            ports = info_.ports;
        }
        for (size_t port = 0; port < ports; ++port) {
            enter("stream", "stream " + std::to_string(port));
            std::unique_lock<std::mutex> lock(mutex_);
            ++streams_;
            lock.unlock();
            enter("connect_stream", "connect_stream " + std::to_string(port));
        }
        enter("commit", "commit");
    }
    int64_t streams() {
        std::lock_guard<std::mutex> lock(mutex_);
        return streams_;
    }

    Info info() override {
        enter("info", "info");
        std::lock_guard<std::mutex> lock(mutex_);
        return info_;
    }
    void stop(size_t port) override { enter("stop", "stop " + std::to_string(port)); }
    void connect_through(size_t port, const std::string& radio, size_t radio_port) override {
        enter("connect", "connect " + std::to_string(port) + " " + radio + " " + std::to_string(radio_port));
        std::lock_guard<std::mutex> lock(mutex_);
        edges_ += "0/Replay#0:" + std::to_string(port) + " -> " + radio + ":" + std::to_string(radio_port) + "\n";
    }
    void commit() override { enter("commit", "commit"); }
    std::string routes() override {
        enter("routes", "routes");
        std::lock_guard<std::mutex> lock(mutex_);
        return edges_;
    }
    void config_play(uint64_t offset, uint64_t buffer, size_t port) override {
        enter("config_play", "config_play " + std::to_string(offset) + " " + std::to_string(buffer) + " " + std::to_string(port));
    }
    void issue_stream_cmd(const uhd::stream_cmd_t& command, size_t port) override {
        const char* mode = command.stream_mode == uhd::stream_cmd_t::STREAM_MODE_NUM_SAMPS_AND_DONE ? "DONE" : command.stream_mode == uhd::stream_cmd_t::STREAM_MODE_NUM_SAMPS_AND_MORE ? "MORE" : "OTHER";
        std::string at = command.stream_now ? "now" : std::to_string(command.time_spec.get_full_secs()) + "+" + num(command.time_spec.get_frac_secs());
        enter("issue_stream_cmd", "issue " + std::to_string(port) + " " + mode + " " + std::to_string(command.num_samps) + " " + at);
    }
    bool get_play_async_metadata(uhd::async_metadata_t& metadata) override {
        enter("poll", "poll");
        std::lock_guard<std::mutex> lock(mutex_);
        if (reports_.empty()) {
            return false;
        }
        const Report& report = reports_.front();
        metadata.event_code = static_cast<uhd::async_metadata_t::event_code_t>(report.event);
        metadata.channel = report.port;
        metadata.has_time_spec = report.has_time;
        metadata.time_spec = uhd::time_spec_t(report.full, report.frac);
        reports_.pop_front();
        return true;
    }
    void record(uint64_t offset, uint64_t bytes, size_t port) override {
        enter("record", "record " + std::to_string(port) + " " + std::to_string(offset) + " " + std::to_string(bytes));
        // UHD's `record` restarts the recording itself, so the log shows the restart a second `record_restart` would repeat.
        std::lock_guard<std::mutex> lock(mutex_);
        log_.push_back("restart " + std::to_string(port));
    }
    void record_restart(size_t port) override { enter("restart", "restart " + std::to_string(port)); }
    size_t send_size(size_t) override {
        std::lock_guard<std::mutex> lock(mutex_);
        return packet_;
    }
    size_t send(size_t port, const int16_t*, size_t samples, const uhd::tx_metadata_t& metadata, double timeout) override {
        enter("send", "send " + std::to_string(port) + " " + std::to_string(samples) + " " + num(timeout) + " sob=" + (metadata.start_of_burst ? "1" : "0") + " eob=" + (metadata.end_of_burst ? "1" : "0") +
                          " time=" + (metadata.has_time_spec ? "1" : "0"));
        std::chrono::milliseconds pause;
        {
            std::lock_guard<std::mutex> lock(mutex_);
            pause = delay_;
        }
        // A piece takes `delay` (a real wait, as the link's packet time is), unless its timeout is shorter: it then waits that long and moves nothing, as UHD's `send` does.
        // In `slow` mode it moves whatever its timeout, as UHD does when a buffer is free and only the copy is slow.
        const std::chrono::duration<double> allowed(timeout);
        bool slow;
        {
            std::lock_guard<std::mutex> lock(mutex_);
            slow = slow_;
        }
        if (!slow && allowed < pause) {
            std::this_thread::sleep_for(allowed);
            return 0;
        }
        std::this_thread::sleep_for(pause);
        std::lock_guard<std::mutex> lock(mutex_);
        if (zero_send_) {
            zero_send_ = false;
            return 0;
        }
        if (short_send_ >= 0) {
            size_t sent = std::min(samples, static_cast<size_t>(short_send_));
            short_send_ = -1;
            return sent;
        }
        return samples;
    }
    uint64_t fullness(size_t port) override {
        enter("fullness", "fullness " + std::to_string(port));
        return 0;
    }

    // `fail <name|n> <code>`, `gate <name>`, `release`, `short <n>`, `zero`, `report <event> <port> <has> <full> <frac>`, `info <mem> <word> <ports>`, `packet <samples>`, `delay <ms>`, `slow <0|1>`, `clear`.
    void ctl(const std::string& command) {
        std::istringstream in(command);
        std::string verb;
        in >> verb;
        std::lock_guard<std::mutex> lock(mutex_);
        if (verb == "fail") {
            Fail fail;
            std::string which;
            in >> which >> fail.code;
            if (!which.empty() && which.find_first_not_of("0123456789") == std::string::npos) {
                fail.nth = std::stoll(which);
            } else {
                fail.name = which;
            }
            fails_.push_back(fail);
        } else if (verb == "gate") {
            in >> gate_;
            released_ = false;
        } else if (verb == "release") {
            released_ = true;
            gate_changed_.notify_all();
        } else if (verb == "short") {
            in >> short_send_;
        } else if (verb == "zero") {
            zero_send_ = true;
        } else if (verb == "report") {
            Report report;
            int has = 0;
            in >> report.event >> report.port >> has >> report.full >> report.frac;
            report.has_time = has != 0;
            reports_.push_back(report);
        } else if (verb == "info") {
            in >> info_.mem >> info_.word >> info_.ports;
        } else if (verb == "packet") {
            in >> packet_;
        } else if (verb == "delay") {
            int64_t ms = 0;
            in >> ms;
            delay_ = std::chrono::milliseconds(ms);
        } else if (verb == "slow") {
            int on = 0;
            in >> on;
            slow_ = on != 0;
        } else if (verb == "clear") {
            log_.clear();
        } else {
            throw uhd::value_error("unknown substitute command: " + verb);
        }
    }

    std::string log() {
        std::lock_guard<std::mutex> lock(mutex_);
        std::string text;
        for (const auto& line : log_) {
            text += line + "\n";
        }
        return text;
    }
    int blocked() {
        std::lock_guard<std::mutex> lock(mutex_);
        return blocked_;
    }

private:
    struct Fail {
        std::string name;
        int64_t nth = -1;
        int code = 0;
    };

    // One UHD call: written down, then failed or held if the script says so.
    void enter(const std::string& name, const std::string& line) {
        std::unique_lock<std::mutex> lock(mutex_);
        ++calls_;
        log_.push_back(line);
        int code = 0;
        for (auto it = fails_.begin(); it != fails_.end(); ++it) {
            if (it->name == name || it->nth == calls_) {
                code = it->code;
                fails_.erase(it);
                break;
            }
        }
        if (gate_ == name) {
            gate_.clear();
            ++blocked_;
            gate_changed_.wait(lock, [this] { return released_; });
            --blocked_;
        }
        lock.unlock();
        if (code != 0) {
            throw_code(code);
        }
    }

    std::mutex mutex_;
    std::condition_variable gate_changed_;
    std::vector<std::string> log_;
    std::vector<Fail> fails_;
    std::deque<Report> reports_;
    std::string edges_;
    Info info_{1ull << 30, 8, 2};
    std::string gate_;
    bool released_ = true;
    int blocked_ = 0;
    int64_t calls_ = 0;
    int64_t short_send_ = -1;
    bool zero_send_ = false;
    bool slow_ = false;
    size_t packet_ = 1u << 20;
    std::chrono::milliseconds delay_{0};
    int64_t streams_ = 0;
};

}  // namespace ezsdr

// The handle counts itself: `live` is the objects that exist, so a handle that is never deleted shows.
struct ezsdr_replay {
    ezsdr_replay() { ezsdr::g_live.fetch_add(1); }
    ezsdr_replay(const ezsdr_replay&) = delete;
    ezsdr_replay& operator=(const ezsdr_replay&) = delete;
    ~ezsdr_replay() { ezsdr::g_live.fetch_sub(1); }
    std::unique_ptr<ezsdr::Backend> backend;
    ezsdr::Info info;
};

namespace ezsdr {

// A C string, so that a catch arm allocates nothing (a `what()` that is null reads as empty).
void put(char* err, size_t errlen, const char* message) {
    if (err == nullptr || errlen == 0) {
        return;
    }
    const size_t length = message == nullptr ? 0 : std::strlen(message);
    size_t n = length < errlen - 1 ? length : errlen - 1;
    if (n > 0) {
        std::memcpy(err, message, n);
    }
    err[n] = '\0';
}

int fail(char* err, size_t errlen, int code, const char* message) {
    put(err, errlen, message);
    return code;
}

Backend& backend(ezsdr_replay* h) {
    if (h == nullptr || !h->backend) {
        throw uhd::value_error("replay handle is not open");
    }
    return *h->backend;
}

Recording& recording(ezsdr_replay* h) {
    auto* substitute = dynamic_cast<Recording*>(&backend(h));
    if (substitute == nullptr) {
        throw uhd::value_error("replay handle is not a substitute");
    }
    return *substitute;
}

void check_port(const ezsdr_replay* h, size_t port) {
    if (port >= h->info.ports) {
        throw uhd::value_error("replay port " + std::to_string(port) + " is out of range");
    }
}

// The alignment and bounds rule of a region (the Rust side checks it first, `replay.rs`; a second check here keeps the native layer safe on its own, U14).
void check_region(const ezsdr_replay* h, const char* what, uint64_t offset, uint64_t bytes) {
    const uint64_t word = h->info.word;
    if (word == 0 || offset % word != 0 || bytes == 0 || bytes % word != 0 || offset > h->info.mem || bytes > h->info.mem - offset) {
        throw uhd::value_error(std::string(what) + ": " + std::to_string(offset) + "+" + std::to_string(bytes) + " is not a word-aligned region inside the memory");
    }
}

}  // namespace ezsdr

// Every function's first statement: the exception arms, the call count and the code to return. UHD's own exceptions answer UHD's number.
#define EZSDR_GUARD(err, errlen, ...)                                                                                      \
    int status = 0;                                                                                                        \
    try {                                                                                                              \
        ezsdr::g_calls.fetch_add(1);                                                                                   \
        __VA_ARGS__                                                                                                    \
        return status;                                                                                                 \
    } catch (const uhd::exception& e) {                                                                                \
        return ezsdr::fail(err, errlen, static_cast<int>(::error_from_uhd_exception(&e)), e.what());               \
    } catch (const boost::exception&) {                                                                                \
        return ezsdr::fail(err, errlen, 60, "boost exception");                                                       \
    } catch (const std::exception& e) {                                                                                \
        return ezsdr::fail(err, errlen, 70, e.what());                                                                 \
    } catch (...) {                                                                                                    \
        return ezsdr::fail(err, errlen, 100, "Unrecognized exception");                                                \
    }

EZSDR_REPLAY_API int ezsdr_replay_open(const char* args, ezsdr_replay** out, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        *out = nullptr;
        auto handle = std::make_unique<ezsdr_replay>();
        auto backend = std::make_unique<ezsdr::UhdBackend>();
        ezsdr::UhdBackend* made = backend.get();
        handle->backend = std::move(backend);
        // The handle is the caller's from here on, whether or not the setup succeeds: it holds every piece as it is made, and the caller (which alone knows whether the device is lost) either frees it, in reverse
        // order of making, or keeps it (UR-3b, UR-29).
        *out = handle.release();
        made->setup(args);
    })
}

EZSDR_REPLAY_API int ezsdr_replay_info(ezsdr_replay* h, uint64_t* mem_bytes, uint32_t* word_bytes, size_t* ports, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        const ezsdr::Info info = ezsdr::backend(h).info();
        h->info = info;
        *mem_bytes = h->info.mem;
        *word_bytes = h->info.word;
        *ports = h->info.ports;
    })
}

EZSDR_REPLAY_API int ezsdr_replay_connect(ezsdr_replay* h, size_t port, size_t slot, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        ezsdr::check_port(h, port);
        backend.connect_through(port, ezsdr::radio_block(slot), 0);
        backend.commit();
    })
}

EZSDR_REPLAY_API int ezsdr_replay_routes(ezsdr_replay* h, char* out, size_t outlen, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        ezsdr::put(out, outlen, backend.routes().c_str());
    })
}

EZSDR_REPLAY_API int ezsdr_replay_record(ezsdr_replay* h, size_t port, uint64_t offset, uint64_t bytes, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        ezsdr::check_port(h, port);
        ezsdr::check_region(h, "record", offset, bytes);
        backend.record(offset, bytes, port);
    })
}

EZSDR_REPLAY_API int ezsdr_replay_send(ezsdr_replay* h, size_t port, const int16_t* iq, size_t samples, double timeout, size_t* sent, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        ezsdr::check_port(h, port);
        uhd::tx_metadata_t metadata;
        metadata.start_of_burst = false;
        metadata.end_of_burst = false;
        metadata.has_time_spec = false;
        // `timeout` is the whole call's deadline: the samples go packet by packet, each with what is left of it (UHD's own timeout is per packet), and the call answers what it sent when the time runs out.
        const auto start = std::chrono::steady_clock::now();
        const size_t piece = std::max<size_t>(backend.send_size(port), 1);
        *sent = 0;
        while (*sent < samples) {
            const double left = *sent == 0 ? timeout : std::max(0.0, timeout - std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count());
            if (*sent > 0 && left <= 0.0) {
                break;
            }
            const size_t want = std::min(piece, samples - *sent);
            const size_t n = backend.send(port, iq + 2 * *sent, want, metadata, left);
            *sent += n;
            if (n < want) {
                break;
            }
        }
        if (*sent == 0 && samples > 0) {
            throw uhd::op_timeout("[Replay] the upload send timed out");
        }
    })
}

EZSDR_REPLAY_API int ezsdr_replay_fullness(ezsdr_replay* h, size_t port, uint64_t* bytes, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        ezsdr::check_port(h, port);
        *bytes = backend.fullness(port);
    })
}

EZSDR_REPLAY_API int ezsdr_replay_restart(ezsdr_replay* h, size_t port, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        ezsdr::check_port(h, port);
        backend.record_restart(port);
    })
}

EZSDR_REPLAY_API int ezsdr_replay_play(ezsdr_replay* h, size_t port, uint64_t offset, uint64_t buffer_bytes, uint64_t num_samps, int32_t has_time, int64_t full_secs, double frac_secs, int32_t eob,
                                       char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        ezsdr::check_port(h, port);
        ezsdr::check_region(h, "play", offset, buffer_bytes);
        const uint64_t bytes = num_samps * 4;
        if (num_samps == 0 || num_samps > UINT64_MAX / 4 || bytes % h->info.word != 0) {
            throw uhd::value_error("play: " + std::to_string(num_samps) + " samples is not a non-zero whole number of words");
        }
        backend.config_play(offset, buffer_bytes, port);
        uhd::stream_cmd_t command(eob != 0 ? uhd::stream_cmd_t::STREAM_MODE_NUM_SAMPS_AND_DONE : uhd::stream_cmd_t::STREAM_MODE_NUM_SAMPS_AND_MORE);
        command.num_samps = num_samps;
        command.stream_now = has_time == 0;
        command.time_spec = uhd::time_spec_t(full_secs, frac_secs);
        try {
            backend.issue_stream_cmd(command, port);
        } catch (const uhd::op_failed& e) {
            // UHD's `op_failed` is a full queue (its own text, `replay_block_control.cpp:458`) or a failed or malformed control response (`ctrlport_endpoint.cpp:653-667`, VERIFIED): only the first is an answer.
            if (std::strstr(e.what(), "command queue is full") == nullptr) {
                throw;
            }
            status = EZSDR_REPLAY_QUEUE_FULL;
            ezsdr::put(err, errlen, "the Replay command FIFO is full");
        }
    })
}

EZSDR_REPLAY_API int ezsdr_replay_stop(ezsdr_replay* h, size_t port, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        ezsdr::check_port(h, port);
        backend.stop(port);
    })
}

EZSDR_REPLAY_API int ezsdr_replay_poll(ezsdr_replay* h, ezsdr_replay_report* out, size_t cap, size_t* n, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        *n = 0;
        uhd::async_metadata_t metadata;
        while (*n < cap && backend.get_play_async_metadata(metadata)) {
            out[*n] = ezsdr_replay_report{static_cast<int32_t>(metadata.event_code), metadata.channel, metadata.has_time_spec ? 1 : 0, metadata.time_spec.get_full_secs(),
                                          metadata.time_spec.get_frac_secs()};
            ++*n;
        }
    })
}

EZSDR_REPLAY_API int ezsdr_replay_free(ezsdr_replay** h, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        if (h != nullptr && *h != nullptr) {
            delete *h;
            *h = nullptr;
            ezsdr::g_frees.fetch_add(1);
        }
    })
}

EZSDR_REPLAY_API int ezsdr_replay_selftest_handle(ezsdr_replay** out, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto handle = std::make_unique<ezsdr_replay>();
        handle->backend = std::make_unique<ezsdr::Recording>();
        *out = handle.release();
    })
}

// A substitute that runs the real setup sequence, after `script` (`ctl` commands separated by `;`) was applied: the handle is returned even when the setup throws, as `open` does.
EZSDR_REPLAY_API int ezsdr_replay_selftest_open(const char* script, ezsdr_replay** out, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        *out = nullptr;
        auto handle = std::make_unique<ezsdr_replay>();
        auto backend = std::make_unique<ezsdr::Recording>();
        ezsdr::Recording* made = backend.get();
        handle->backend = std::move(backend);
        std::istringstream commands(script == nullptr ? "" : script);
        for (std::string command; std::getline(commands, command, ';');) {
            if (!command.empty()) {
                made->ctl(command);
            }
        }
        *out = handle.release();
        made->setup("");
    })
}

EZSDR_REPLAY_API int ezsdr_replay_selftest_streams(ezsdr_replay* h, int64_t* held) {
    EZSDR_GUARD(static_cast<char*>(nullptr), 0, { *held = ezsdr::recording(h).streams(); })
}

EZSDR_REPLAY_API int ezsdr_replay_selftest_empty(ezsdr_replay** out, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        *out = new ezsdr_replay();
    })
}

EZSDR_REPLAY_API int ezsdr_replay_selftest_throw(int32_t kind, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        struct Boost : boost::exception {};
        switch (kind) {
        case 0: ezsdr::throw_code(30);
        case 1: ezsdr::throw_code(47);
        case 2: ezsdr::throw_code(43);
        case 3: ezsdr::throw_code(70);
        case 4: ezsdr::throw_code(100);
        default: throw Boost();
        }
    })
}

EZSDR_REPLAY_API int ezsdr_replay_selftest_ctl(ezsdr_replay* h, const char* command, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, { ezsdr::recording(h).ctl(command); })
}

EZSDR_REPLAY_API int ezsdr_replay_selftest_log(ezsdr_replay* h, char* out, size_t outlen) {
    EZSDR_GUARD(out, outlen, { ezsdr::put(out, outlen, ezsdr::recording(h).log().c_str()); })
}

EZSDR_REPLAY_API int ezsdr_replay_selftest_blocked(ezsdr_replay* h, int32_t* n) {
    EZSDR_GUARD(static_cast<char*>(nullptr), 0, { *n = ezsdr::recording(h).blocked(); })
}

EZSDR_REPLAY_API int ezsdr_replay_selftest_stats(int64_t* calls, int64_t* live, int64_t* frees) {
    EZSDR_GUARD(static_cast<char*>(nullptr), 0, {
        *calls = ezsdr::g_calls.load();
        *live = ezsdr::g_live.load();
        *frees = ezsdr::g_frees.load();
    })
}
