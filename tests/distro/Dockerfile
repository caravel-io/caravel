# Build context is the root of this repo.
# The binary is built on Rocky 8, so it needs glibc 2.28 like the released one, and
# starts on every distribution we support.
ARG DEBIAN=debian:13
ARG ROCKY=rockylinux:9

FROM rockylinux:8 AS build
# Optional PEM certificate for networks with a TLS-inspecting proxy.
ARG EXTRA_CA=""
RUN if [ -n "$EXTRA_CA" ]; then echo "$EXTRA_CA" > /etc/pki/ca-trust/source/anchors/extra.crt && update-ca-trust; fi
RUN dnf -y -q install gcc gcc-c++ make
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
COPY Cargo.toml Cargo.lock /src/caravel/
COPY src /src/caravel/src
COPY skills /src/caravel/skills
COPY types /src/caravel/types
WORKDIR /src/caravel
# The mounts keep the compiled dependencies between builds. The code itself is always compiled anew:
# cargo goes by the time of a file, which says little in a copy.
RUN --mount=type=cache,target=/src/caravel/target --mount=type=cache,target=/root/.cargo/registry \
  touch src/lib.rs src/main.rs && /root/.cargo/bin/cargo build --release --locked && \
  cp target/release/caravel /caravel

# run.sh replaces this stage with a directory when CARAVEL_BIN_DIR is set.
FROM scratch AS binary
COPY --from=build /caravel /caravel

# Any Debian or Ubuntu.
FROM ${DEBIAN} AS debian
ARG EXTRA_CA=""
RUN if [ -n "$EXTRA_CA" ]; then mkdir -p /usr/local/share/ca-certificates && echo "$EXTRA_CA" > /usr/local/share/ca-certificates/extra.crt; fi
RUN apt-get update -q && \
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends ca-certificates systemd systemd-sysv procps dpkg-dev && \
  update-ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=binary /caravel /usr/local/bin/caravel
CMD ["/sbin/init"]

# Any RHEL rebuild.
FROM ${ROCKY} AS rocky
ARG EXTRA_CA=""
RUN if [ -n "$EXTRA_CA" ]; then echo "$EXTRA_CA" > /etc/pki/ca-trust/source/anchors/extra.crt && update-ca-trust; fi
RUN dnf -y -q install systemd procps-ng passwd rpm-build createrepo_c && dnf -q clean all
COPY --from=binary /caravel /usr/local/bin/caravel
CMD ["/sbin/init"]
