FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked && cp target/release/atc-tower /atc-tower

# Node is only needed for the Copilot CLI that ATC Tower spawns to send prompts.
FROM node:22-bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends git && rm -rf /var/lib/apt/lists/* \
    && npm install -g @github/copilot && npm cache clean --force
COPY --from=build /atc-tower /usr/local/bin/atc-tower
ENV ATC_TOWER_NO_OPEN=1 PORT=3901
USER node
# ATC Tower listens on 127.0.0.1 only, so run the container with --network host.
CMD ["atc-tower"]
