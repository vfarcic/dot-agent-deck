# syntax=docker/dockerfile:1.7
#
# PRD #2662 M2: the image a DOT Deck (`dot-agent-deck`) agent runs in when it
# runs in Substrate. It holds the deck's own binary, whose hidden `agent-host`
# subcommand is the actor's entrypoint, and Claude Code, the one agent CLI M2
# supports there (other agents arrive in M7).
#
# Build it from the repository root (scripts/substrate-kind.sh image does):
#
#   docker build -f images/agent/Dockerfile --build-arg DAD_VERSION=<v> .
#
# The build context is narrowed by images/agent/Dockerfile.dockerignore,
# which BuildKit reads instead of the root .dockerignore (that one is the
# site image's allowlist).

# The binary is built here rather than copied from the host's target/: the
# runtime below is bookworm (glibc 2.36), and a binary linked against a newer
# host glibc does not start in it. Pinned to the workspace's rust-version.
FROM rust:1.99.1-bookworm AS build
WORKDIR /src
COPY . .
ARG DAD_VERSION=""
ENV DAD_VERSION=${DAD_VERSION}
# The cache mounts keep the registry and the target directory across builds
# (on the Docker host's disk), so a rebuild after a source change is
# incremental. The binary is copied out of the cached target directory,
# which the next stage cannot see.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p dot-agent-deck \
    && install -m 0755 target/release/dot-agent-deck /usr/local/bin/dot-agent-deck

FROM node:22-bookworm-slim
# setpriv (util-linux) drops the agent to its own user; procps for the
# process listing; git and curl for the agent's own work.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates git procps util-linux bash curl \
    && rm -rf /var/lib/apt/lists/*
# The agent CLI, pinned so an image built later runs the same one.
ARG CLAUDE_CODE_VERSION=2.1.337
RUN npm install -g "@anthropic-ai/claude-code@${CLAUDE_CODE_VERSION}" && npm cache clean --force
# The agent runs as this user, never as root: Claude Code refuses some flags
# as root, and the host's socket and state stay out of the agent's reach.
# node's image already has uid 1000 as `node`; the agent takes that uid
# under the name the host expects.
RUN usermod -l agent -d /home/agent -m node && groupmod -n agent node
COPY --from=build /usr/local/bin/dot-agent-deck /usr/local/bin/dot-agent-deck
ENTRYPOINT ["/usr/local/bin/dot-agent-deck", "agent-host"]
