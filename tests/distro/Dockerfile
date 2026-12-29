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
COPY devkit /src/caravel/devkit
COPY protocol /src/caravel/protocol
COPY skills /src/caravel/skills
COPY types /src/caravel/types
COPY server /src/caravel/server
WORKDIR /src/caravel
# The mounts keep the compiled dependencies between builds. The code itself is always compiled anew:
# cargo goes by the time of a file, which says little in a copy.
RUN --mount=type=cache,target=/src/caravel/target --mount=type=cache,target=/root/.cargo/registry \
  touch src/lib.rs src/main.rs devkit/src/lib.rs protocol/src/lib.rs server/src/lib.rs server/src/main.rs && \
  /root/.cargo/bin/cargo build --release --locked --workspace && \
  cp target/release/caravel target/release/caravel-server /

# run.sh replaces this stage with a directory when CARAVEL_BIN_DIR is set.
FROM scratch AS binary
COPY --from=build /caravel /caravel-server /

# The packages of the server, made as scripts/package.sh does.
FROM rockylinux:8 AS packages
ARG EXTRA_CA=""
RUN if [ -n "$EXTRA_CA" ]; then echo "$EXTRA_CA" > /etc/pki/ca-trust/source/anchors/extra.crt && update-ca-trust; fi
ARG NFPM_VERSION=2.49.2
RUN curl -sSfL "https://github.com/goreleaser/nfpm/releases/download/v$NFPM_VERSION/nfpm_${NFPM_VERSION}_Linux_$(uname -m | sed s/aarch64/arm64/).tar.gz" | tar xz -C /usr/local/bin nfpm
WORKDIR /src
COPY packaging packaging
COPY Cargo.toml ./
COPY server/LICENSE server/
COPY --from=binary /caravel-server /src/caravel-server
RUN export SERVER_BINARY=/src/caravel-server ARCH="$(uname -m | sed 's/x86_64/amd64/; s/aarch64/arm64/')" && \
  export VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)" && mkdir /packages && \
  nfpm package --config packaging/server/nfpm.yaml --packager deb --target /packages/ && \
  nfpm package --config packaging/server/nfpm.yaml --packager rpm --target /packages/

# Any Debian or Ubuntu.
FROM ${DEBIAN} AS debian
ARG EXTRA_CA=""
RUN if [ -n "$EXTRA_CA" ]; then mkdir -p /usr/local/share/ca-certificates && echo "$EXTRA_CA" > /usr/local/share/ca-certificates/extra.crt; fi
RUN apt-get update -q && \
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends ca-certificates systemd systemd-sysv procps dpkg-dev acl && \
  update-ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=binary /caravel /usr/local/bin/caravel
COPY --from=packages /packages/*.deb /packages/
CMD ["/sbin/init"]

# Any RHEL rebuild.
FROM ${ROCKY} AS rocky
ARG EXTRA_CA=""
RUN if [ -n "$EXTRA_CA" ]; then echo "$EXTRA_CA" > /etc/pki/ca-trust/source/anchors/extra.crt && update-ca-trust; fi
RUN dnf -y -q install systemd procps-ng passwd rpm-build createrepo_c acl && dnf -q clean all
COPY --from=binary /caravel /usr/local/bin/caravel
COPY --from=packages /packages/*.rpm /packages/
CMD ["/sbin/init"]
