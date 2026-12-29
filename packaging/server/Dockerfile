# The image ghcr.io/caravel-io/caravel-server, which .github/workflows/image.yml makes from the packages of a release.
# docs/src/server/docker.md says how to use it.
FROM debian:13-slim
ARG VERSION
ARG TARGETARCH
COPY caravel-server_${VERSION}-1_${TARGETARCH}.deb /tmp/caravel-server.deb
RUN dpkg -i /tmp/caravel-server.deb \
  && rm /tmp/caravel-server.deb \
  && install -d -o caravel-server -g caravel-server -m 700 /var/lib/caravel-server
ENTRYPOINT ["caravel-server"]
CMD ["run"]
