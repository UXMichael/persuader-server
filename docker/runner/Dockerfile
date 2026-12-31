# The runner with the agent it starts. Build it in the root of the repository, with its submodule `core`:
#   docker build -f docker/runner/Dockerfile -t persuader-runner .
FROM rust:1.95-slim-trixie AS build
RUN apt-get update && apt-get install --yes --no-install-recommends build-essential ca-certificates cmake git pkg-config
WORKDIR /source
COPY docker/runner/agent.ref ./
# There is no release of the agent that is new enough. A runner has no use for its default features: search and notes.
RUN git clone --filter=blob:none https://github.com/UXMichael/persuader /agent \
    && git -C /agent checkout --quiet --detach "$(tr -d '[:space:]' < agent.ref)" \
    && cargo build --release --locked --no-default-features --bin persuader --manifest-path /agent/Cargo.toml \
    && install -D /agent/target/release/persuader /out/persuader
COPY . .
RUN cargo build --release --locked -p persuader-runner && install target/release/persuader-runner /out/

FROM debian:trixie-slim AS runner
RUN apt-get update && apt-get install --yes --no-install-recommends ca-certificates git openssh-client && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 10001 runner && install --directory --owner runner /data /data/agent
COPY --from=build /out/persuader /out/persuader-runner /usr/local/bin/
USER runner
WORKDIR /home/runner
ENV PERSUADER_RUNNER_DATA_DIR=/data
VOLUME /data
CMD ["persuader-runner"]
