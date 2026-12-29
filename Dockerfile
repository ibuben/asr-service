FROM rust:1.94-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY vendor vendor
COPY src src
RUN cargo build --release --locked

FROM debian:bookworm-slim AS models
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl
COPY scripts/fetch-models.sh /
RUN sh /fetch-models.sh /models

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ffmpeg \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 asr
COPY --from=models /models /models
COPY --from=build /src/target/release/asr /usr/local/bin/asr
ENV ASR_HOST=0.0.0.0 ASR_PORT=8000 ASR_MODELS_DIR=/models
USER asr
EXPOSE 8000
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s CMD ["asr", "healthcheck"]
ENTRYPOINT ["asr"]
CMD ["serve"]
