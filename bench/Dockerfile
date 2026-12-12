FROM rust:1-bookworm
RUN apt-get update \
    && apt-get install -y --no-install-recommends wrk \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /monet/bench
