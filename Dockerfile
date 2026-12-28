# syntax=docker/dockerfile:1

# Stage 1: build the single multi-role `lyrel` release binary with the packaged NSH Web bundle
# embedded by default. Run `nsh package --target web` before `docker build .` (outputs `.nsh/out/Lyrel`),
# or override with `--build-arg LYREL_WEB_BUNDLE_DIR=<path>`.
# You can also override the web bundle at runtime with `--web-dir <path>`.
FROM rust:1-bookworm AS builder

WORKDIR /src

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

ARG LYREL_WEB_BUNDLE_DIR=.nsh/out/Lyrel
COPY ${LYREL_WEB_BUNDLE_DIR} /src/web
ENV LYREL_EMBED_WEB_DIR=/src/web

RUN cargo build --release --locked --bin lyrel

# Stage 2: minimal Debian slim runtime (zero Node.js, non-root `lyrel` user).
FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends git ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 lyrel \
    && useradd --system --uid 10001 --gid lyrel --home-dir /home/lyrel --create-home --shell /usr/sbin/nologin lyrel \
    && install -d -o lyrel -g lyrel -m 0700 /home/lyrel/.lyrel

COPY --from=builder /src/target/release/lyrel /usr/local/bin/lyrel

ENV LYREL_HOME=/home/lyrel/.lyrel

USER lyrel
WORKDIR /home/lyrel

VOLUME ["/home/lyrel"]
EXPOSE 6789

HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
    CMD ["lyrel", "status", "--host", "http://127.0.0.1:6789"]

ENTRYPOINT ["lyrel"]
CMD ["daemon", "run", "--home", "/home/lyrel/.lyrel", "--listen", "0.0.0.0:6789"]
