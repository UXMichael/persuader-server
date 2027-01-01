# The runner; its agents are a part of it. Build it in the root of the repository, with its submodule `core`:
#   docker build -f docker/runner/Dockerfile -t persuader-runner .
FROM rust:1.95-slim-trixie AS build
RUN apt-get update && apt-get install --yes --no-install-recommends build-essential ca-certificates cmake git pkg-config
WORKDIR /source
COPY . .
RUN cargo build --release --locked -p persuader-runner && install -D target/release/persuader-runner /out/persuader-runner

FROM debian:trixie-slim AS runner
RUN apt-get update && apt-get install --yes --no-install-recommends ca-certificates git openssh-client && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 10001 runner && install --directory --owner runner /data /data/agent
COPY --from=build /out/persuader-runner /usr/local/bin/
USER runner
WORKDIR /home/runner
ENV PERSUADER_RUNNER_DATA_DIR=/data
VOLUME /data
CMD ["persuader-runner"]
