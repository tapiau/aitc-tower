FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked && cp target/release/aitc-tower /aitc-tower

# Node is only needed for the Copilot CLI that AiTC Tower spawns to send prompts.
FROM node:22-bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends git && rm -rf /var/lib/apt/lists/* \
    && npm install -g @github/copilot && npm cache clean --force
COPY --from=build /aitc-tower /usr/local/bin/aitc-tower
ENV AITC_TOWER_NO_OPEN=1 PORT=3901
USER node
# AiTC Tower listens on 127.0.0.1 only, so run the container with --network host.
CMD ["aitc-tower"]
