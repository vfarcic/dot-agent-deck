# syntax=docker/dockerfile:1.7@sha256:a57df69d0ea827fb7266491f2813635de6f17269be881f696fbfdf2d83dda33e
#
# PRD #2662: DOT Deck's (`dot-agent-deck`) two images, from one build of the
# deck's binary:
#
# - target `agent` (M2): the image a deck's agent runs in when it runs in
#   Substrate. It holds the deck's own binary, whose hidden `agent-host`
#   subcommand is the actor's entrypoint, and Claude Code, the one agent CLI
#   M2 supports there (other agents arrive in M7).
# - target `deck` (M9b): the deck's daemon, as its pod in the cluster runs it
#   (charts/dot-agent-deck): the binary alone on a minimal glibc base, as a
#   non-root user, with no shell.
#
# Build them from the repository root (scripts/substrate-kind.sh image does,
# and so does `cargo xtask images`):
#
#   docker build -f images/Dockerfile --target agent --build-arg DAD_VERSION=<v> .
#   docker build -f images/Dockerfile --target deck --build-arg DAD_VERSION=<v> .
#
# The build context is narrowed by images/Dockerfile.dockerignore, which
# BuildKit reads instead of the root .dockerignore (that one is the site
# image's allowlist). Every base image is pinned by digest, so an image built
# later starts from the same one.

# The binary is built here rather than copied from the host's target/: a binary
# linked against a newer glibc than the runtimes below have does not start in
# them. Pinned to the workspace's rust-version. A release replaces this stage
# with its own binaries (scripts/release-images.sh), which are linked on GitHub's
# `ubuntu-latest`: both runtimes are Debian trixie (glibc 2.41) because
# bookworm's 2.36 is older than that, and each runs the binary once so that a
# base too old for it fails the build.
FROM rust:1.100.1-trixie@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f AS build
WORKDIR /src
COPY . .
ARG DAD_VERSION=""
ENV DAD_VERSION=${DAD_VERSION}
# Cargo features for the binary; empty for every image a user runs. The
# KinD tests' images are built with `e2e` (scripts/substrate-kind.sh image
# --e2e), which lets a test point the deck and the agent host at its stub git
# server;
# such a build keeps debug assertions on (below).
ARG DAD_FEATURES=""
# The cache mounts keep the registry and the target directory across builds
# (on the Docker host's disk), so a rebuild after a source change is
# incremental. The binary is copied out of the cached target directory,
# which the next stage cannot see.
# A build with features (the KinD tests' e2e images) keeps debug assertions
# on, as the crate requires of an e2e build, in a target directory of its
# own so it does not rebuild the release one.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    if [ -n "$DAD_FEATURES" ]; then \
      CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true cargo build --release --locked -p dot-agent-deck \
        --features "$DAD_FEATURES" --target-dir target/features \
      && install -m 0755 target/features/release/dot-agent-deck /usr/local/bin/dot-agent-deck; \
    else \
      cargo build --release --locked -p dot-agent-deck \
      && install -m 0755 target/release/dot-agent-deck /usr/local/bin/dot-agent-deck; \
    fi

FROM node:22-trixie-slim@sha256:45721e27b64d8e502e2f73c1662ecc4ec1e21da6c750402cbff7b508b4e42298 AS agent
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
RUN ["/usr/local/bin/dot-agent-deck", "--version"]
ENTRYPOINT ["/usr/local/bin/dot-agent-deck", "agent-host"]

# The deck's daemon. distroless's `nonroot` user is uid and gid 65532, which
# the chart's pod runs as; its CA certificates are there for the deck's own
# HTTPS. No agent and no shell runs in this image: the deck starts its agents
# in Substrate.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd AS deck
COPY --from=build /usr/local/bin/dot-agent-deck /usr/local/bin/dot-agent-deck
RUN ["/usr/local/bin/dot-agent-deck", "--version"]
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/dot-agent-deck"]
CMD ["daemon", "serve", "--cluster"]
