# Multi-stage hardened build for phantom-v8 (<180MB runtime image, non-root UID 65532)
FROM rust:1.85-bookworm AS builder

WORKDIR /build
RUN apt-get update && apt-get install -y --no-install-recommends \
    python3 python3-dev python3-pip pkg-config libssl-dev clang cmake nasm \
    && rm -rf /var/lib/apt/lists/* \
    && pip3 install --break-system-packages maturin

COPY Cargo.toml Cargo.lock pyproject.toml ./
COPY crates ./crates
COPY python ./python
COPY profiles ./profiles

RUN maturin build --release -i python3

FROM debian:bookworm-slim AS runtime

RUN apt-get update && apt-get install -y --no-install-recommends \
    python3 python3-pip ca-certificates libstdc++6 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -g 65532 phantom && useradd -u 65532 -g 65532 -m phantom

WORKDIR /app
COPY --from=builder /build/target/wheels/*.whl /tmp/
RUN pip3 install --break-system-packages --no-cache-dir /tmp/*.whl && rm -f /tmp/*.whl

COPY profiles /app/profiles
COPY assets /app/assets

USER 65532:65532
ENV PYTHONUNBUFFERED=1
CMD ["python3", "-c", "import phantom_v8; print(phantom_v8.engine_version())"]
