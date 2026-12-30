# The two servers a release carries (design/16 A8). dist.py builds both from a clean clone; the context is the repository.
#   static : ezsdr-server without UHD, linked statically with musl, for the Python wheel
#   usrp   : ezsdr-server with UHD ${UHD_VERSION}, the image a USRP user runs through `ezsdr-server-usrp`
ARG UHD_VERSION=4.10
# The Ubuntu release the UHD image of UHD_VERSION is built on: the runtime takes its glibc from here.
ARG RUNTIME=ubuntu:26.04
ARG UHD_IMAGE=ghcr.io/k3komatsu/uhd:v${UHD_VERSION}

FROM rust:1.88-slim-bookworm AS static-build
RUN apt-get update && apt-get install -y --no-install-recommends git musl && rm -rf /var/lib/apt/lists/* \
    && rustup target add x86_64-unknown-linux-musl
COPY . /src
WORKDIR /src
RUN CARGO_TARGET_DIR=/target cargo build --release --locked -p ezsdr-server --bin ezsdr-server --target x86_64-unknown-linux-musl \
    && mkdir /out && strip -o /out/ezsdr-server /target/x86_64-unknown-linux-musl/release/ezsdr-server \
    && cp /usr/share/doc/musl/copyright /out/musl-copyright \
    && cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" /out/RUST_STD_LICENSES.html

FROM scratch AS static
COPY --from=static-build /out/ /

FROM ${UHD_IMAGE} AS usrp-build
COPY --from=static-build /usr/local/rustup /usr/local/rustup
COPY --from=static-build /usr/local/cargo /usr/local/cargo
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
COPY . /src
WORKDIR /src
# The libraries ldd names, glibc's own left out: those are the runtime image's.
RUN ldconfig && CARGO_TARGET_DIR=/target cargo build --release --locked -p ezsdr-server --bin ezsdr-server --features uhd \
    && mkdir -p /out/lib && strip -o /out/ezsdr-server /target/release/ezsdr-server \
    && ldd /out/ezsdr-server | awk '$3 ~ /^\// { print $3 }' | grep -vE '/(libc|libm|libdl|libpthread|librt|libresolv)\.so' | xargs -I{} cp -L {} /out/lib/ \
    && mkdir /out/licenses && for lib in /out/lib/*; do dpkg-query -S "*/$(basename "$lib")" 2>/dev/null | cut -d: -f1; done | sort -u \
       | while read -r package; do cp "/usr/share/doc/$package/copyright" "/out/licenses/$package"; done

FROM ${RUNTIME} AS usrp
ARG UHD_VERSION
ARG REVISION=unknown
LABEL org.opencontainers.image.source=https://github.com/k3komatsu/Ez-SDRv4 \
      org.opencontainers.image.revision=${REVISION} \
      org.opencontainers.image.licenses=GPL-3.0-or-later
COPY --from=usrp-build /out/lib/ /usr/local/lib/
COPY --from=usrp-build /out/ezsdr-server /usr/local/bin/ezsdr-server
# dist.py writes THIRD_PARTY_LICENSES into the clone.
COPY --from=usrp-build /out/licenses/ /usr/local/share/licenses/
COPY --from=static-build /out/RUST_STD_LICENSES.html /usr/local/share/licenses/
COPY LICENSE THIRD_PARTY_LICENSES /usr/local/share/licenses/
RUN ldconfig && cp /usr/share/common-licenses/GPL-3 /usr/local/share/licenses/ && printf '%s\n' \
    "ezsdr-server with UHD ${UHD_VERSION}, distributed as a whole under the GNU General Public License, version 3 or later." \
    "Source of Ez-SDR and of this image: https://github.com/k3komatsu/Ez-SDRv4 at commit ${REVISION} (docker/server/Dockerfile)." \
    "Source of UHD: https://github.com/EttusResearch/uhd, release ${UHD_VERSION}." > /usr/local/share/licenses/SOURCE
ENTRYPOINT ["/usr/local/bin/ezsdr-server"]
