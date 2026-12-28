# syntax=docker/dockerfile:1

# Stage 1: build the single multi-role `lyrel` release binary.
# To embed a prebuilt `nsh package --target web` bundle at compile time, place it in the build
# context, COPY it into `/src/web`, and pass `--build-arg LYREL_EMBED_WEB_DIR=/src/web`.
# Otherwise `lyrel-daemon` embeds its built-in self-hosted SPA shell fallback automatically.
# You can also override the web bundle at runtime with `--web-dir <path>`.
FROM rust:1-bookworm AS builder

WORKDIR /src

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

ARG LYREL_EMBED_WEB_DIR=""
ENV LYREL_EMBED_WEB_DIR=${LYREL_EMBED_WEB_DIR}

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
