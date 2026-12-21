# syntax=docker/dockerfile:1
FROM rust:1-slim-trixie AS build
WORKDIR /ourea
COPY Cargo.toml Cargo.lock ./
COPY src src
# Without the 3D viewer, which needs a screen.
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=target \
    cargo build --release --locked --no-default-features --bin ourea && cp target/release/ourea /usr/local/bin/

FROM debian:trixie-slim
# tini passes on the signals that stop the container.
RUN apt-get update && apt-get install -y --no-install-recommends tini && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 1000 --no-create-home ourea && install -d -o ourea -g ourea /map
COPY --from=build /usr/local/bin/ourea /usr/local/bin/ourea
USER ourea
VOLUME /map
EXPOSE 8080
ENTRYPOINT ["tini", "--", "ourea"]
CMD ["--help"]
