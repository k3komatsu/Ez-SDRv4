#!/bin/sh
# EZSDR_SERVER for the Python client on the bench host: runs `ezsdr-server` (built with --features uhd into the volume
# ezsdr-v4-cargo-target) inside ezsdr-v4-dev:uhd4.10, whose libuhd matches the FPGA image (the host's UHD is 4.9).
# The client talks to it over stdin/stdout (`docker run -i`). EZSDR_BENCH_DIR (absolute) is mounted at the same path and is the
# server's working directory, so the profile (EZSDR_PROFILE), the runs directory and kept capture files have one path on both sides.
set -eu
: "${EZSDR_BENCH_DIR:?set EZSDR_BENCH_DIR to an absolute directory holding the profile and the runs}"
exec docker run -i --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" \
  -v "$EZSDR_BENCH_DIR:$EZSDR_BENCH_DIR" -w "$EZSDR_BENCH_DIR" -v ezsdr-v4-cargo-target:/cargo-target \
  -e EZSDR_PROFILE -e EZSDR_SERVER_FAILSTOP_SECS \
  ezsdr-v4-dev:uhd4.10 /cargo-target/release/ezsdr-server "$@"
