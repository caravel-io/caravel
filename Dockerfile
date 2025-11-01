FROM lukemathwalker/cargo-chef:latest-rust-1 AS chef
WORKDIR /app

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json
COPY . .
RUN cargo build
# RUN cargo build --release

FROM ubuntu:latest AS runtime
RUN apt-get update && apt-get install jq iproute2 -y
WORKDIR /app
COPY --from=builder /app/target/debug/caravel* /usr/local/bin
# CMD ["/usr/local/bin/caravel-facts"]
