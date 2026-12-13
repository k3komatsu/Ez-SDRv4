# Ez-SDR v4 development environment on UHD 4.10 (Ubuntu 26.04, linux/amd64).
#
# The base is the UHD image v3's docker/v3_prebuild builds on: UHD 4.10.0.0 built from
# source into /usr/local, its FPGA images downloaded, Python 3 with numpy. This adds Rust
# (stable and the MSRV) and cargo-nextest; the source is mounted, not copied, and the build
# output goes to /cargo-target, outside the tree (AGENTS.md §7).
#
#   docker build -t ezsdr-v4-dev:uhd4.10 docker/uhd4.10
#   docker run -it --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 \
#       --user "$(id -u):$(id -g)" -v "$PWD:/work" -v ezsdr-v4-cargo-target:/cargo-target \
#       ezsdr-v4-dev:uhd4.10
#
# --network=host reaches the X310 over its 10 GbE link; SYS_NICE and rtprio let UHD raise its
# streaming threads' priority. The host still sets the NIC's MTU and net.core.{r,w}mem_max
# (bench.md B0.2): those are not the container's. .devcontainer/devcontainer.json uses this file.
ARG UHD_VERSION=v4.10
FROM ghcr.io/k3komatsu/uhd:${UHD_VERSION}

# Cargo.toml's rust-version.
ARG RUST_MSRV=1.85.0

# The base image puts /usr/local/lib on LD_LIBRARY_PATH only in /root/.bashrc, and build.rs
# adds no rpath (UR-35): register libuhd for every process and user.
RUN ldconfig

ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
RUN <<EOF
    set -e
    curl -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal \
        --default-toolchain stable --component clippy,rustfmt
    rustup toolchain install ${RUST_MSRV} --profile minimal --component clippy
    # Any user (the devcontainer's, or docker run --user) fetches crates and builds.
    chmod -R a+w "$RUSTUP_HOME" "$CARGO_HOME"
    mkdir -p /cargo-target && chmod 1777 /cargo-target
EOF

ENV CARGO_TARGET_DIR=/cargo-target \
    EZSDR_SERVER=/cargo-target/debug/ezsdr-server \
    PYTHONDONTWRITEBYTECODE=1

# Pinned cargo-nextest for parallel workspace test execution (gate.py & rdev.py).
ARG NEXTEST_VERSION=0.9.152
ARG NEXTEST_SHA256=d039b43c3e0958441b6ad0a39c8884d018b3d2e8fb9928f209074b1100b5e17a
RUN <<EOF
    set -eu
    curl -sSfL -o /tmp/nextest.tar.gz \
        "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-${NEXTEST_VERSION}/cargo-nextest-${NEXTEST_VERSION}-x86_64-unknown-linux-gnu.tar.gz"
    echo "${NEXTEST_SHA256}  /tmp/nextest.tar.gz" | sha256sum -c -
    tar --no-same-owner -xzf /tmp/nextest.tar.gz -C /usr/local/bin cargo-nextest
    chmod 0755 /usr/local/bin/cargo-nextest
    rm -f /tmp/nextest.tar.gz
    cargo nextest --version
EOF

WORKDIR /work
CMD ["/bin/bash"]
