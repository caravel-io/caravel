# The image ghcr.io/caravel-io/caravel-server, which .github/workflows/image.yml makes from the packages of a release.
# docs/src/server/docker.md says how to use it.
FROM debian:13-slim
ARG VERSION
ARG TARGETARCH
COPY caravel-server_${VERSION}-1_${TARGETARCH}.deb /tmp/caravel-server.deb
# Nothing over https works without ca-certificates, such as `releases sync`. git is for `modules add` and `modules sync`.
RUN apt-get update \
  && apt-get install -y --no-install-recommends ca-certificates git /tmp/caravel-server.deb \
  && rm -r /tmp/caravel-server.deb /var/lib/apt/lists/* \
  && install -d -o caravel-server -g caravel-server -m 700 /var/lib/caravel-server
ENTRYPOINT ["caravel-server"]
CMD ["run"]
