# syntax=docker/dockerfile:1
# Tool versions must match Cargo.lock (wasm-bindgen) and web/Trunk.toml.

FROM rust:1-slim-bookworm AS base
# The image's own toolchain is used as is; without this, rust-toolchain.toml would make rustup
# download a second copy of stable.
RUN rm -f /usr/local/rustup/settings.toml.bak \
  && echo "export RUSTUP_TOOLCHAIN=$(rustup show active-toolchain | cut -d' ' -f1)" > /etc/rust-env \
  && . /etc/rust-env && rustup target add wasm32-unknown-unknown

FROM base AS tools
ADD --checksum=sha256:26fca8a9952e46cd7d8b8b9a2e2c1786c090fc14b8e10b6678ab4d0f9f1a385f \
  https://github.com/trunk-rs/trunk/releases/download/v0.22.2/trunk-x86_64-unknown-linux-gnu.tar.gz /tmp/trunk.tgz
ADD --checksum=sha256:9687f3bb551b9f66f37ed32a40d7913a00f7962db653054e56857bc306c3227f \
  https://github.com/wasm-bindgen/wasm-bindgen/releases/download/0.2.130/wasm-bindgen-0.2.130-x86_64-unknown-linux-musl.tar.gz /tmp/wb.tgz
ADD --checksum=sha256:e47695cee3f0d90623a91f3939b08bdee610eb5ad99340adff9d4145b284d6cc --chmod=755 \
  https://github.com/tailwindlabs/tailwindcss/releases/download/v4.3.5/tailwindcss-linux-x64 /usr/local/bin/tailwindcss
RUN tar -xzf /tmp/trunk.tgz -C /usr/local/bin trunk \
  && tar -xzf /tmp/wb.tgz --strip-components=1 -C /usr/local/bin --wildcards '*/wasm-bindgen' \
  && rm /tmp/*.tgz && trunk --version && wasm-bindgen --version

# Registry downloads live in a cache mount, so they survive Cargo.lock changes.
FROM tools AS deps
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY web web
RUN --mount=type=cache,id=logsutra-registry,target=/usr/local/cargo/registry \
  . /etc/rust-env && cargo fetch --locked

FROM deps AS build
RUN --mount=type=cache,id=logsutra-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=logsutra-target,target=/src/target \
  . /etc/rust-env && cargo build --release --locked -p sutra-gateway \
  && cp target/release/sutra-gateway /usr/local/bin/sutra-gateway \
  && cd web && trunk build --release --locked --dist /out/web

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 sutra
WORKDIR /app
# The slim image ships no CA certificates, and the HTTP client refuses to start without them.
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /usr/local/bin/sutra-gateway /usr/local/bin/sutra-gateway
COPY --from=build /out/web web
COPY fixtures/api fixtures/api
COPY fixtures/llm fixtures/llm
COPY formats formats
ENV SUTRA_WEB_DIR=/app/web SUTRA_FIXTURES_DIR=/app/fixtures
USER sutra
EXPOSE 8081
CMD ["sutra-gateway"]
