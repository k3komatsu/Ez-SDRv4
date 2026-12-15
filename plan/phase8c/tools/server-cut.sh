#!/bin/sh
# ezsdr-server in its own network namespace on the macvlan ezsdr-cut-net (192.168.40.50 on enp1s0f1np1), so a sidecar can cut its link.
set -eu
exec docker run -i --rm --name ezsdr-cut --network ezsdr-cut-net --ip 192.168.40.50 --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" \
  -v "$EZSDR_BENCH_DIR:$EZSDR_BENCH_DIR" -w "$EZSDR_BENCH_DIR" -v ezsdr-v4-cargo-target:/cargo-target \
  -e EZSDR_PROFILE ezsdr-v4-dev:uhd4.10 /cargo-target/release/ezsdr-server "$@"
