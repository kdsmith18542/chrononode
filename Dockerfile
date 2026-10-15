FROM rust:1.95-slim-bookworm AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    libssl-dev \
    protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Build dependencies first for better caching (every workspace member's
# manifest must be present or the workspace will not resolve).
COPY Cargo.toml Cargo.lock ./
COPY crates/chrononode-core/Cargo.toml crates/chrononode-core/
COPY crates/chrononode-adapter-sdk/Cargo.toml crates/chrononode-adapter-sdk/
COPY crates/chrononode-adapter-mock/Cargo.toml crates/chrononode-adapter-mock/
COPY crates/chrononode-adapter-baals/Cargo.toml crates/chrononode-adapter-baals/
COPY crates/chrononode-adapter-localfile/Cargo.toml crates/chrononode-adapter-localfile/
COPY crates/chrononode-adapter-bitcoin/Cargo.toml crates/chrononode-adapter-bitcoin/
COPY crates/chrononode-adapter-bitcoin-light/Cargo.toml crates/chrononode-adapter-bitcoin-light/
COPY crates/chrononode-adapter-doge/Cargo.toml crates/chrononode-adapter-doge/
COPY crates/chrononode-adapter-ethereum/Cargo.toml crates/chrononode-adapter-ethereum/
COPY crates/chrononode-adapter-luckylode/Cargo.toml crates/chrononode-adapter-luckylode/
COPY crates/chrononode-cli/Cargo.toml crates/chrononode-cli/
COPY crates/chrononode-sdk/Cargo.toml crates/chrononode-sdk/

RUN for c in chrononode-core chrononode-adapter-sdk chrononode-adapter-mock \
      chrononode-adapter-baals chrononode-adapter-localfile chrononode-adapter-bitcoin \
      chrononode-adapter-bitcoin-light chrononode-adapter-doge chrononode-adapter-ethereum \
      chrononode-adapter-luckylode chrononode-sdk; do \
      mkdir -p crates/$c/src && echo "" > crates/$c/src/lib.rs; done \
    && mkdir -p crates/chrononode-cli/src \
    && echo "fn main() {}" > crates/chrononode-cli/src/main.rs \
    && echo "" > crates/chrononode-cli/src/lib.rs \
    && cargo build --release --workspace \
    && rm -rf crates

# Copy actual source
COPY . .

RUN cargo build --release --workspace

FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -r -s /bin/false chrononode

COPY --from=builder /app/target/release/chrononode-cli /usr/local/bin/chrononode
RUN chmod +x /usr/local/bin/chrononode

# Optional SP1 guest ELF (pre-production zkVM track): drop the artifact from
# `cargo prove build` (crates/chrononode-zkvm-program) into sp1-elf/ before
# building the image. Real proof generation reads it via CHRONONODE_SP1_ELF.
COPY sp1-elf/ /usr/local/share/chrononode/elf/
ENV CHRONONODE_SP1_ELF=/usr/local/share/chrononode/elf/chrononode-zkvm-program

USER chrononode

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD ["chrononode", "config", "show"] || exit 1

ENTRYPOINT ["chrononode"]
CMD ["serve", "--port", "8080"]
