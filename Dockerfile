# syntax=docker/dockerfile:1.18.0@sha256:dabfc0969b935b2080555ace70ee69a5261af8a8f1b4df97b9e7fbcf6722eddf

FROM rust:1.99.1-bookworm@sha256:e6f2cff35d0f309acf8433b4f05878ed77092602c5065cc81801177da0bb3a9c AS server-builder
WORKDIR /workspace
ENV RUSTUP_TOOLCHAIN=1.99.1

COPY build.rs Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
RUN cargo build --release --locked -p sparrow-server --bin sparrow-server

FROM oven/bun:1.4.5@sha256:7c8e62d7fb0b0b5178cc4396ed24f026591ddbff6ce654ff1022acf195bb581b AS app-builder
WORKDIR /workspace/app

COPY app/package.json app/bun.lockb ./
COPY app/patches ./patches
RUN bun install --frozen-lockfile
COPY app ./
RUN bun run build

FROM gcr.io/distroless/cc-debian13:nonroot-amd64@sha256:1d2e87077bb3b12be8622609c5975fed6a3cba63e68fed53209293be10f7022c AS runtime
ARG VCS_REF=unknown

LABEL org.opencontainers.image.source="https://github.com/ponbac/sparrow-tv" \
      org.opencontainers.image.revision="${VCS_REF}"

WORKDIR /srv/sparrow
COPY --from=server-builder /workspace/target/release/sparrow-server /usr/local/bin/sparrow-server
COPY --from=app-builder /workspace/app/dist ./app/dist

USER 65532:65532
# Publishing is explicit in deployment/rehearsal. Dockerfile frontend 1.18.0
# serializes EXPOSE history with a process-local pointer, breaking byte reproduction.
HEALTHCHECK --interval=30s --timeout=3s --start-period=12m --retries=3 \
  CMD ["/usr/local/bin/sparrow-server", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/sparrow-server"]
