# The control plane's image: one binary (glibc, SQLite compiled in) on distroless, running as uid 65532.
# Build from the repository root:
#   docker build -f deploy/Dockerfile --build-arg FLEETLAYER_COMMIT=$(git rev-parse HEAD) -t fleetlayer-control .

FROM rust:1.100.0-bookworm@sha256:75d26c23c24cc6ea1cdabf0714a6bff8fd7bf3248716043fd7ae86dac7f41b94 AS build
# The commit it's built from, reported by `--version`, `/healthz` and `/version`: the build arg when given, else the
# context's own (a `git archive` of a commit carries it in crates/fleetlayer-protocol/COMMIT; a clone, in .git).
ARG FLEETLAYER_COMMIT=
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=fleetlayer-control-target,target=/src/target \
    export FLEETLAYER_COMMIT="${FLEETLAYER_COMMIT:-$(git -C /src rev-parse HEAD 2>/dev/null || true)}" \
    && cargo build --release --locked -p fleetlayer-control \
    && cp target/release/fleetlayer-control /fleetlayer-control \
    && /fleetlayer-control --version

# The image itself: keep it alike with deploy/Dockerfile.prebuilt (scripts/build-images builds the binary first).
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
COPY --from=build /fleetlayer-control /usr/local/bin/fleetlayer-control
USER 65532:65532
ENV FLEETLAYER_CONTROL_DB=/data/control.db \
    FLEETLAYER_CONTROL_LISTEN=0.0.0.0:7600 \
    FLEETLAYER_CONTROL_HOOKS_LISTEN=0.0.0.0:7601
# Two malloc arenas, not one per core: with many short-lived WebSockets on many threads, glibc's per-thread arenas
# kept freed memory and the server's resident size climbed about 1.5 MiB a minute until its container limit killed it
# (3 Dec 2026); with two it stayed nearly flat.
ENV MALLOC_ARENA_MAX=2
VOLUME /data
# The API and node links (private), and webhooks (the only port to expose publicly).
EXPOSE 7600 7601
ENTRYPOINT ["/usr/local/bin/fleetlayer-control"]
CMD ["serve"]
