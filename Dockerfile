FROM rust:1.100.1-bookworm AS build
WORKDIR /app
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/app/target \
    CARGO_PROFILE_RELEASE_LTO=false cargo build --locked --release && cp target/release/opensandbox /opensandbox

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl libssl3 && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=build /opensandbox /usr/local/bin/opensandbox
COPY web/ web/
COPY LICENSE .
USER 10001:10001
ENTRYPOINT ["opensandbox"]
CMD ["serve"]
