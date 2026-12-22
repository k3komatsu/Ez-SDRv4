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
#include <exception>
#include <memory>
#include <mutex>
#include <set>
#include <sstream>
#include <string>
#include <thread>
#include <vector>

#include <boost/exception/exception.hpp>
#include <uhd/error.h>
#include <uhd/exception.hpp>
#include <uhd/rfnoc/constants.hpp>
#include <uhd/rfnoc/radio_control.hpp>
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

// The block a slot is: slot 0 is board A (Radio#0), slot 1 board B; the radio's port is 0 (VERIFIED: `x300_radio_control.cpp:124,1081-1083`; the route itself is asserted by `hw_8c_replay_roles`).
std::string radio_block(size_t slot) {
    return "0/Radio#" + std::to_string(slot);
}

// One port's role: what `ezsdr_replay_build` wires (`kind` is `ezsdr_replay.h`'s EZSDR_REPLAY_ROLE_*).
struct Role {
    int32_t kind = 0;
    size_t slot = 0;
    size_t frontend = 0;
};

// One block-to-block connection.
struct Edge {
    std::string src;
    size_t src_port = 0;
    std::string dst;
    size_t dst_port = 0;
};

// The seam is UHD's own calls, one virtual per call: `UhdBackend` forwards each to UHD and `Recording` stands in for it, so everything the `extern "C"`
// functions below decide (the stream command, the full-FIFO rule, the report translation, the upload metadata, the slot's block) runs on the tests.
class Backend {
public:
    virtual ~Backend() = default;
    // The fallible setup: one UHD call after another. The object exists first and holds each piece as it is made, so a throw in the middle leaves exactly what was made, to be freed with the object.
    virtual void setup(const char* args) = 0;
    virtual Info info() = 0;
    virtual void stop(size_t port) = 0;
    // Every radio block of the device with its number of receive (output) ports.
    virtual std::vector<std::pair<std::string, size_t>> radios() = 0;
    // An untimed STOP_CONTINUOUS of one radio output port.
    virtual void radio_stop(const std::string& radio, size_t port) = 0;
    // A stream command to one radio output port.
    virtual void radio_start(const std::string& radio, size_t port, const uhd::stream_cmd_t& command) = 0;
    // The static chain from a radio's output port to its stream endpoint, that edge included.
    virtual std::vector<Edge> chain(const std::string& radio, size_t port) = 0;
    virtual void connect(const Edge& edge, bool is_back_edge) = 0;
    virtual std::string replay_id() = 0;
    // The upload streamer of a port, made and held, then connected to the block's input of that number. It is held before it is connected: UHD's connect can throw with the streamer half-attached.
    virtual void tx_stream(size_t port) = 0;
    virtual void tx_connect(size_t port) = 0;
    // The readout streamer of a port, the same way; `rx_max_samps` is UHD's `get_max_num_samps`, read after the commit.
    virtual void rx_stream(size_t port) = 0;
    virtual void rx_connect(size_t port) = 0;
    virtual size_t rx_max_samps(size_t port) = 0;
    // One packet of a port's readout; different ports may be read at once.
    virtual size_t recv(size_t port, int16_t* iq, size_t cap, uhd::rx_metadata_t& metadata, double timeout, bool one_packet) = 0;
    virtual bool get_record_async_metadata(uhd::rx_metadata_t& metadata, double timeout) = 0;
    // The release of what was made, in the one order `release` gives: each is a no-op for what was never made.
    virtual void free_readout(size_t port) = 0;
    virtual void free_upload(size_t port) = 0;
    virtual void free_block() = 0;
    virtual void free_graph() = 0;
    // Reverse order of making: the readout streamers, the upload streamers, the block, the graph.
    void release(size_t ports) {
        for (size_t port = ports; port > 0; --port) {
            free_readout(port - 1);
        }
        for (size_t port = ports; port > 0; --port) {
            free_upload(port - 1);
        }
        free_block();
        free_graph();
    }
    virtual int spp(const std::string& radio, size_t port) = 0;
    virtual double tick_rate() = 0;
    virtual double radio_tick_rate(const std::string& radio) = 0;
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
    void free_readout(size_t port) override { readouts_.at(port).reset(); }
    void free_upload(size_t port) override { uploads_.at(port).reset(); }
    void free_block() override { block_.reset(); }
    void free_graph() override { graph_.reset(); }

    void setup(const char* args) override {
        graph_ = uhd::rfnoc::rfnoc_graph::make(uhd::device_addr_t(args));
        auto ids = graph_->find_blocks<uhd::rfnoc::replay_block_control>("Replay");
        if (ids.empty()) {
            throw uhd::lookup_error("this device has no Replay block");
        }
        block_ = graph_->get_block<uhd::rfnoc::replay_block_control>(ids.front());
        // The streamers are made by `build`, one for each port with a role: graph work, done once, before any C API streamer of the Provider.
        uploads_.resize(block_->get_num_input_ports());
        readouts_.resize(block_->get_num_input_ports());
    }

    std::vector<std::pair<std::string, size_t>> radios() override {
        std::vector<std::pair<std::string, size_t>> found;
        for (const auto& id : graph_->find_blocks<uhd::rfnoc::radio_control>("Radio")) {
            found.emplace_back(id.to_string(), graph_->get_block<uhd::rfnoc::radio_control>(id)->get_num_output_ports());
        }
        return found;
    }
    void radio_stop(const std::string& radio, size_t port) override {
        radio_block_of(radio)->issue_stream_cmd(uhd::stream_cmd_t(uhd::stream_cmd_t::STREAM_MODE_STOP_CONTINUOUS), port);
    }
    void radio_start(const std::string& radio, size_t port, const uhd::stream_cmd_t& command) override { radio_block_of(radio)->issue_stream_cmd(command, port); }
    std::vector<Edge> chain(const std::string& radio, size_t port) override {
        std::vector<Edge> edges;
        for (const auto& edge : uhd::rfnoc::get_block_chain(graph_, uhd::rfnoc::block_id_t(radio), port, true)) {
            edges.push_back(Edge{edge.src_blockid, edge.src_port, edge.dst_blockid, edge.dst_port});
        }
        return edges;
    }
    void connect(const Edge& edge, bool is_back_edge) override {
        graph_->connect(uhd::rfnoc::block_id_t(edge.src), edge.src_port, uhd::rfnoc::block_id_t(edge.dst), edge.dst_port, is_back_edge);
    }
    std::string replay_id() override { return block_->get_block_id().to_string(); }
    void tx_stream(size_t port) override { uploads_.at(port) = graph_->create_tx_streamer(1, uhd::stream_args_t("sc16", "sc16")); }
    void tx_connect(size_t port) override { graph_->connect(uploads_.at(port), 0, block_->get_block_id(), port); }
    void rx_stream(size_t port) override { readouts_.at(port) = graph_->create_rx_streamer(1, uhd::stream_args_t("sc16", "sc16")); }
    void rx_connect(size_t port) override { graph_->connect(block_->get_block_id(), port, readouts_.at(port), 0); }
    size_t rx_max_samps(size_t port) override { return readouts_.at(port)->get_max_num_samps(); }
    size_t recv(size_t port, int16_t* iq, size_t cap, uhd::rx_metadata_t& metadata, double timeout, bool one_packet) override {
        return readouts_.at(port)->recv(iq, cap, metadata, timeout, one_packet);
    }
    bool get_record_async_metadata(uhd::rx_metadata_t& metadata, double timeout) override { return block_->get_record_async_metadata(metadata, timeout); }
    int spp(const std::string& radio, size_t port) override { return radio_block_of(radio)->get_property<int>("spp", port); }
    double tick_rate() override { return block_->get_tick_rate(); }
    double radio_tick_rate(const std::string& radio) override { return radio_block_of(radio)->get_tick_rate(); }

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
    std::shared_ptr<uhd::rfnoc::radio_control> radio_block_of(const std::string& radio) { return graph_->get_block<uhd::rfnoc::radio_control>(uhd::rfnoc::block_id_t(radio)); }

    uhd::rfnoc::rfnoc_graph::sptr graph_;
    std::shared_ptr<uhd::rfnoc::replay_block_control> block_;
    std::vector<uhd::tx_streamer::sptr> uploads_;
    std::vector<uhd::rx_streamer::sptr> readouts_;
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

// A stream command as the substitute logs it: mode, samples, time.
std::string command_text(const uhd::stream_cmd_t& command) {
    const char* mode = command.stream_mode == uhd::stream_cmd_t::STREAM_MODE_NUM_SAMPS_AND_DONE ? "DONE" : command.stream_mode == uhd::stream_cmd_t::STREAM_MODE_NUM_SAMPS_AND_MORE ? "MORE" : "OTHER";
    const std::string at = command.stream_now ? "now" : std::to_string(command.time_spec.get_full_secs()) + "+" + num(command.time_spec.get_frac_secs());
    return std::string(mode) + " " + std::to_string(command.num_samps) + " " + at;
}

// What the substitutes freed since it was last read (they are gone by then, their own logs with them).
std::mutex g_freed_mutex;
std::string g_freed;

void freed(const std::string& line) {
    std::lock_guard<std::mutex> lock(g_freed_mutex);
    g_freed += line + "\n";
}

// The substitute: a Backend that does nothing but write down what it was asked and answer what it was told to.
class Recording : public Backend {
public:
    Recording() { log_.push_back("open"); }

    // What the real setup does: the graph and the block.
    void setup(const char*) override { enter("make", "make"); }
    int64_t streams() {
        std::lock_guard<std::mutex> lock(mutex_);
        return streams_;
    }

    std::vector<std::pair<std::string, size_t>> radios() override {
        enter("radios", "radios");
        return {{"0/Radio#0", 2}, {"0/Radio#1", 2}};
    }
    void radio_stop(const std::string& radio, size_t port) override { enter("rx_stop", "rx_stop " + radio + " " + std::to_string(port)); }
    std::vector<Edge> chain(const std::string& radio, size_t port) override {
        enter("chain", "chain " + radio + " " + std::to_string(port));
        const std::string ddc = "0/DDC#" + radio.substr(radio.find('#') + 1);
        return {Edge{radio, port, ddc, port}, Edge{ddc, port, "0/SEP#0", 0}};
    }
    void connect(const Edge& edge, bool is_back_edge) override {
        const std::string text = edge.src + ":" + std::to_string(edge.src_port) + " " + edge.dst + ":" + std::to_string(edge.dst_port);
        enter("connect", "connect " + text + " back=" + (is_back_edge ? "1" : "0"));
        std::lock_guard<std::mutex> lock(mutex_);
        edges_ += edge.src + ":" + std::to_string(edge.src_port) + " -> " + edge.dst + ":" + std::to_string(edge.dst_port) + "\n";
    }
    std::string replay_id() override { return "0/Replay#0"; }
    void tx_stream(size_t port) override {
        hold("stream", "stream " + std::to_string(port));
        upload_ports_.insert(port);
    }
    void tx_connect(size_t port) override { enter("connect_stream", "connect_stream " + std::to_string(port)); }
    void rx_stream(size_t port) override {
        hold("rx_stream", "rx_stream " + std::to_string(port));
        readout_ports_.insert(port);
    }
    void rx_connect(size_t port) override { enter("connect_rx_stream", "connect_rx_stream " + std::to_string(port)); }
    size_t rx_max_samps(size_t port) override {
        enter("max_samps", "max_samps " + std::to_string(port));
        std::lock_guard<std::mutex> lock(mutex_);
        return rx_packet_;
    }
    int spp(const std::string& radio, size_t port) override {
        enter("spp", "spp " + radio + " " + std::to_string(port));
        std::lock_guard<std::mutex> lock(mutex_);
        return spp_;
    }
    double tick_rate() override {
        enter("tick_rate", "tick_rate");
        std::lock_guard<std::mutex> lock(mutex_);
        return tick_rate_;
    }
    double radio_tick_rate(const std::string& radio) override {
        enter("radio_tick_rate", "radio_tick_rate " + radio);
        std::lock_guard<std::mutex> lock(mutex_);
        return radio_tick_rate_;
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
    void issue_stream_cmd(const uhd::stream_cmd_t& command, size_t port) override { enter("issue_stream_cmd", "issue " + std::to_string(port) + " " + command_text(command)); }
    void radio_start(const std::string& radio, size_t port, const uhd::stream_cmd_t& command) override { enter("rx_start", "rx_start " + radio + " " + std::to_string(port) + " " + command_text(command)); }
    // Without a scripted answer a `recv` times out, as an idle readout does.
    size_t recv(size_t port, int16_t* iq, size_t cap, uhd::rx_metadata_t& metadata, double timeout, bool one_packet) override {
        enter("recv", "recv " + std::to_string(port) + " " + std::to_string(cap) + " " + num(timeout) + " one=" + (one_packet ? "1" : "0"));
        std::lock_guard<std::mutex> lock(mutex_);
        metadata.reset();
        if (packets_.empty()) {
            metadata.error_code = uhd::rx_metadata_t::ERROR_CODE_TIMEOUT;
            return 0;
        }
        const Packet packet = packets_.front();
        packets_.pop_front();
        metadata.error_code = static_cast<uhd::rx_metadata_t::error_code_t>(packet.error);
        metadata.out_of_sequence = packet.out_of_sequence;
        metadata.has_time_spec = packet.has_time;
        metadata.time_spec = uhd::time_spec_t(packet.full, packet.frac);
        metadata.end_of_burst = packet.eob;
        const size_t n = std::min(packet.samples, cap);
        for (size_t i = 0; i < n; ++i) {
            iq[2 * i] = static_cast<int16_t>(i);
            iq[2 * i + 1] = static_cast<int16_t>(port);
        }
        return n;
    }
    bool get_record_async_metadata(uhd::rx_metadata_t& metadata, double timeout) override {
        enter("record_poll", timeout == 0.0 ? "record_poll" : "record_poll " + num(timeout));
        std::lock_guard<std::mutex> lock(mutex_);
        if (record_reports_.empty()) {
            return false;
        }
        metadata.error_code = static_cast<uhd::rx_metadata_t::error_code_t>(record_reports_.front());
        record_reports_.pop_front();
        return true;
    }
    void free_readout(size_t port) override { free_stream(readout_ports_, "rx_stream", port); }
    void free_upload(size_t port) override { free_stream(upload_ports_, "stream", port); }
    void free_block() override { freed("free block"); }
    void free_graph() override { freed("free graph"); }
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

    // `fail <name|n> <code>`, `gate <name>`, `release`, `short <n>`, `zero`, `report <event> <port> <has> <full> <frac>`, `info <mem> <word> <ports>`, `packet <samples>`, `delay <ms>`, `slow <0|1>`, `spp <n>`,
    // `ticks <replay> <radio>`, `rx_packet <samples>`, `rx <error> <oos> <samples> <has> <full> <frac> <eob>`, `record_report <error>`, `clear`.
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
        } else if (verb == "rx") {
            Packet packet;
            int oos = 0, has = 0, eob = 0;
            in >> packet.error >> oos >> packet.samples >> has >> packet.full >> packet.frac >> eob;
            packet.out_of_sequence = oos != 0;
            packet.has_time = has != 0;
            packet.eob = eob != 0;
            packets_.push_back(packet);
        } else if (verb == "record_report") {
            int32_t error = 0;
            in >> error;
            record_reports_.push_back(error);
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
        } else if (verb == "spp") {
            in >> spp_;
        } else if (verb == "ticks") {
            in >> tick_rate_ >> radio_tick_rate_;
        } else if (verb == "rx_packet") {
            in >> rx_packet_;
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
    // A streamer is held as soon as it is made.
    void hold(const std::string& name, const std::string& line) {
        enter(name, line);
        std::lock_guard<std::mutex> lock(mutex_);
        ++streams_;
    }

    struct Packet {
        int32_t error = 0;
        bool out_of_sequence = false;
        size_t samples = 0;
        bool has_time = false;
        int64_t full = 0;
        double frac = 0;
        bool eob = false;
    };

    void free_stream(std::set<size_t>& held, const char* what, size_t port) {
        std::lock_guard<std::mutex> lock(mutex_);
        if (held.erase(port) != 0) {
            freed(std::string("free ") + what + " " + std::to_string(port));
        }
    }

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
    std::deque<Packet> packets_;
    std::deque<int32_t> record_reports_;
    std::set<size_t> upload_ports_;
    std::set<size_t> readout_ports_;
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
    size_t rx_packet_ = 1996;
    int spp_ = 2032;
    double tick_rate_ = 200e6;
    double radio_tick_rate_ = 200e6;
    std::chrono::milliseconds delay_{0};
    int64_t streams_ = 0;
};

}  // namespace ezsdr

// The handle counts itself: `live` is the objects that exist, so a handle that is never deleted shows.
struct ezsdr_replay {
    ezsdr_replay() { ezsdr::g_live.fetch_add(1); }
    ezsdr_replay(const ezsdr_replay&) = delete;
    ezsdr_replay& operator=(const ezsdr_replay&) = delete;
    ~ezsdr_replay() {
        if (backend) {
            backend->release(info.ports);
        }
        ezsdr::g_live.fetch_sub(1);
    }
    std::unique_ptr<ezsdr::Backend> backend;
    ezsdr::Info info;
    // One role per port, set by `build`, which runs once.
    std::vector<ezsdr::Role> roles;
    // The largest packet of each receive port's readout, set by `build` with `roles` (0 for the others).
    std::vector<size_t> rx_max;
    bool built = false;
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

// A port with this role (`build` sets the table).
const Role& role_of(const ezsdr_replay* h, size_t port, int32_t kind, const char* what) {
    if (port >= h->roles.size() || h->roles[port].kind != kind) {
        throw uhd::value_error("replay port " + std::to_string(port) + " has no " + what + " role");
    }
    return h->roles[port];
}

// The codes that Rust's `check_with` can take for a loss: RUNTIME is one on a streaming call only, and ends the STOPs of the others (an open, a settle) too, which fail either way.
bool may_be_loss(const uhd::exception& e) {
    const uhd_error code = ::error_from_uhd_exception(&e);
    return code == UHD_ERROR_IO || code == UHD_ERROR_USB || code == UHD_ERROR_OS || code == UHD_ERROR_RUNTIME;
}

// STOP every receive port of every radio. A STOP that fails does not keep the others from being tried, and the first failure is the answer; what may be a loss ends it at once and is the answer.
void stop_radios(Backend& backend) {
    std::exception_ptr failed;
    for (const auto& radio : backend.radios()) {
        for (size_t port = 0; port < radio.second; ++port) {
            try {
                backend.radio_stop(radio.first, port);
            } catch (const uhd::exception& e) {
                if (may_be_loss(e)) {
                    throw;
                }
                if (!failed) {
                    failed = std::current_exception();
                }
            } catch (...) {
                failed = failed ? failed : std::current_exception();
            }
        }
    }
    if (failed) {
        std::rethrow_exception(failed);
    }
}

// Before anything is wired: every play of the block is STOPped and every receive radio stopped, so that what a dead process left running is never connected.
void halt(Backend& backend) {
    const size_t ports = backend.info().ports;
    for (size_t port = 0; port < ports; ++port) {
        backend.stop(port);
    }
    stop_radios(backend);
}

// The whole graph for the table, one commit, then the read-back (UR-3b). `rx_packet` and `rx_recv_max` are 0 without a receive port.
void build(ezsdr_replay* h, const std::vector<Role>& roles, uint32_t* rx_packet, size_t* rx_recv_max) {
    Backend& b = backend(h);
    for (size_t port = 0; port < roles.size(); ++port) {
        const Role& role = roles[port];
        if (role.kind == EZSDR_REPLAY_ROLE_TX) {
            b.tx_stream(port);
            b.tx_connect(port);
            b.connect_through(port, radio_block(role.slot), 0);
        } else if (role.kind == EZSDR_REPLAY_ROLE_RX) {
            // A transmit port on the same slot makes a cycle Replay -> DUC -> Radio -> DDC -> Replay, which UHD resolves only with a back edge on the edge into the Replay (bench R4).
            bool back = false;
            for (const Role& other : roles) {
                back = back || (other.kind == EZSDR_REPLAY_ROLE_TX && other.slot == role.slot);
            }
            const std::string radio = radio_block(role.slot);
            const std::vector<Edge> edges = b.chain(radio, role.frontend);
            bool wired = false;
            for (const Edge& edge : edges) {
                if (uhd::rfnoc::block_id_t(edge.dst).match(uhd::rfnoc::NODE_ID_SEP)) {
                    b.connect(Edge{edge.src, edge.src_port, b.replay_id(), port}, back);
                    wired = true;
                    break;
                }
                b.connect(edge, false);
            }
            if (!wired) {
                throw uhd::runtime_error("no stream endpoint behind " + radio);
            }
            b.rx_stream(port);
            b.rx_connect(port);
        }
    }
    b.commit();
    *rx_packet = 0;
    *rx_recv_max = 0;
    h->rx_max.assign(roles.size(), 0);
    for (size_t port = 0; port < roles.size(); ++port) {
        const Role& role = roles[port];
        if (role.kind != EZSDR_REPLAY_ROLE_RX) {
            continue;
        }
        const std::string radio = radio_block(role.slot);
        const int spp = b.spp(radio, role.frontend);
        if (spp < 1 || static_cast<uint64_t>(spp) * 4 % h->info.word != 0) {
            throw uhd::runtime_error(radio + " has a packet of " + std::to_string(spp) + " samples, not a whole number of memory words");
        }
        // Without it the readout's times would all be zero.
        const double replay_ticks = b.tick_rate();
        const double radio_ticks = b.radio_tick_rate(radio);
        if (replay_ticks != radio_ticks) {
            throw uhd::runtime_error("the Replay block's tick rate " + num(replay_ticks) + " is not " + radio + "'s " + num(radio_ticks));
        }
        *rx_packet = std::max(*rx_packet, static_cast<uint32_t>(spp));
        h->rx_max[port] = b.rx_max_samps(port);
        if (h->rx_max[port] == 0) {
            throw uhd::runtime_error("the readout streamer of " + radio + " has a packet of 0 samples");
        }
        *rx_recv_max = std::max(*rx_recv_max, h->rx_max[port]);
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
        ezsdr::halt(*made);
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

EZSDR_REPLAY_API int ezsdr_replay_build(ezsdr_replay* h, const int32_t* kinds, const size_t* slots, const size_t* frontends, size_t n, uint32_t* rx_packet, size_t* rx_recv_max, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        ezsdr::backend(h);
        if (h->built || n > h->info.ports) {
            throw uhd::value_error(h->built ? "the graph is built once" : "more roles than the block has ports");
        }
        h->built = true;
        std::vector<ezsdr::Role> roles;
        for (size_t port = 0; port < n; ++port) {
            if (kinds[port] < EZSDR_REPLAY_ROLE_UNUSED || kinds[port] > EZSDR_REPLAY_ROLE_RX) {
                throw uhd::value_error("unknown role kind " + std::to_string(kinds[port]));
            }
            roles.push_back(ezsdr::Role{kinds[port], slots[port], frontends[port]});
        }
        // A role is held only once its port is wired: a failed build leaves no port that passes `role_of`.
        ezsdr::build(h, roles, rx_packet, rx_recv_max);
        h->roles = std::move(roles);
    })
}

EZSDR_REPLAY_API int ezsdr_replay_rx_stop(ezsdr_replay* h, size_t port, int32_t all, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        if (all != 0) {
            ezsdr::stop_radios(backend);
        } else {
            const ezsdr::Role& role = ezsdr::role_of(h, port, EZSDR_REPLAY_ROLE_RX, "receive");
            backend.radio_stop(ezsdr::radio_block(role.slot), role.frontend);
        }
    })
}

EZSDR_REPLAY_API int ezsdr_replay_rx_start(ezsdr_replay* h, size_t port, uint64_t radio_samples, int64_t full_secs, double frac_secs, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        const ezsdr::Role& role = ezsdr::role_of(h, port, EZSDR_REPLAY_ROLE_RX, "receive");
        // UHD only warns at 0 and drops the command; its count is 48 bits wide.
        if (radio_samples == 0 || (radio_samples >> 48) != 0) {
            throw uhd::value_error("rx_start: " + std::to_string(radio_samples) + " samples is not a count of 1 to 2^48 - 1");
        }
        uhd::stream_cmd_t command(uhd::stream_cmd_t::STREAM_MODE_NUM_SAMPS_AND_DONE);
        command.num_samps = radio_samples;
        command.stream_now = false;
        command.time_spec = uhd::time_spec_t(full_secs, frac_secs);
        backend.radio_start(ezsdr::radio_block(role.slot), role.frontend, command);
    })
}

EZSDR_REPLAY_API int ezsdr_replay_recv(ezsdr_replay* h, size_t port, int16_t* iq, size_t cap, double timeout, ezsdr_replay_packet* out, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        ezsdr::role_of(h, port, EZSDR_REPLAY_ROLE_RX, "receive");
        // A shorter buffer would make UHD hand a packet out in fragments.
        if (cap < h->rx_max[port]) {
            throw uhd::value_error("recv: a buffer of " + std::to_string(cap) + " samples is shorter than a packet of " + std::to_string(h->rx_max[port]));
        }
        uhd::rx_metadata_t md;
        const size_t samples = backend.recv(port, iq, cap, md, timeout, true);
        *out = ezsdr_replay_packet{static_cast<int32_t>(md.error_code), md.out_of_sequence ? 1 : 0, samples, md.has_time_spec ? 1 : 0, md.end_of_burst ? 1 : 0,
                                   md.time_spec.get_full_secs(), md.time_spec.get_frac_secs()};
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
        ezsdr::role_of(h, port, EZSDR_REPLAY_ROLE_TX, "transmit");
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

EZSDR_REPLAY_API int ezsdr_replay_record_poll(ezsdr_replay* h, int32_t* out, size_t cap, size_t* n, char* err, size_t errlen) {
    EZSDR_GUARD(err, errlen, {
        auto& backend = ezsdr::backend(h);
        *n = 0;
        uhd::rx_metadata_t metadata;
        while (*n < cap && backend.get_record_async_metadata(metadata, 0.0)) {
            out[*n] = static_cast<int32_t>(metadata.error_code);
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

// A substitute that runs the real open sequence, after `script` (`ctl` commands separated by `;`) was applied: the handle is returned even when the setup throws, as `open` does.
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
        ezsdr::halt(*made);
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
    EZSDR_GUARD(out, outlen, {
        if (h != nullptr) {
            ezsdr::put(out, outlen, ezsdr::recording(h).log().c_str());
        } else {
            std::lock_guard<std::mutex> lock(ezsdr::g_freed_mutex);
            ezsdr::put(out, outlen, ezsdr::g_freed.c_str());
            ezsdr::g_freed.clear();
        }
    })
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
