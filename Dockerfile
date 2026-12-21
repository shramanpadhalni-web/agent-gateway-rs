# One image for every target: cloud, on-prem, sovereign, air-gapped.
# Static config is mounted at /etc/agent-gateway/gateway.toml.
# Build on Debian 12 so the glibc matches the Debian 12 runtime image below.
FROM rust:1-slim-bookworm AS build
WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked --bin agent-gateway --bin mock-llm

# distroless: no shell, no package manager, runs as non-root (uid 65532).
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/agent-gateway /usr/local/bin/agent-gateway
COPY --from=build /src/target/release/mock-llm /usr/local/bin/mock-llm
USER 65532:65532
EXPOSE 8080
ENV GATEWAY_CONFIG=/etc/agent-gateway/gateway.toml
HEALTHCHECK NONE
ENTRYPOINT ["/usr/local/bin/agent-gateway"]
