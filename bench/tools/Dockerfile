# syntax=docker/dockerfile:1
# Measurement tools for tests and the benchmark (ffmpeg: decode checks, SSIM). Never part of a session.
#   docker build -t easi-run/tools:dev bench/tools
FROM docker.io/library/debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ffmpeg \
    && rm -rf /var/lib/apt/lists/*
USER 65534:65534
