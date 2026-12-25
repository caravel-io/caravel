# Build context is the directory holding both caravel/ and fact-rs/.
# The binary is built on Rocky 9 so that its glibc is old enough for both targets.
FROM rockylinux:9 AS build
# Optional PEM certificate for networks with a TLS-inspecting proxy.
ARG EXTRA_CA=""
RUN if [ -n "$EXTRA_CA" ]; then echo "$EXTRA_CA" > /etc/pki/ca-trust/source/anchors/extra.crt && update-ca-trust; fi
RUN dnf -y -q install gcc gcc-c++ make
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
COPY caravel/Cargo.toml caravel/Cargo.lock /src/caravel/
COPY caravel/src /src/caravel/src
COPY caravel/skills /src/caravel/skills
COPY caravel/types /src/caravel/types
COPY fact-rs/Cargo.toml /src/fact-rs/
COPY fact-rs/src /src/fact-rs/src
COPY fact-rs/data /src/fact-rs/data
WORKDIR /src/caravel
RUN /root/.cargo/bin/cargo build --release --locked

FROM debian:trixie AS debian
ARG EXTRA_CA=""
RUN if [ -n "$EXTRA_CA" ]; then mkdir -p /usr/local/share/ca-certificates && echo "$EXTRA_CA" > /usr/local/share/ca-certificates/extra.crt; fi
RUN apt-get update -q && apt-get install -y -q ca-certificates systemd systemd-sysv procps dpkg-dev && update-ca-certificates
COPY --from=build /src/caravel/target/release/caravel /usr/local/bin/caravel
CMD ["/sbin/init"]

FROM rockylinux:9 AS rocky
ARG EXTRA_CA=""
RUN if [ -n "$EXTRA_CA" ]; then echo "$EXTRA_CA" > /etc/pki/ca-trust/source/anchors/extra.crt && update-ca-trust; fi
RUN dnf -y -q install systemd procps-ng rpm-build createrepo_c
COPY --from=build /src/caravel/target/release/caravel /usr/local/bin/caravel
CMD ["/sbin/init"]
