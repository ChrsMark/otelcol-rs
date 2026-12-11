FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY bin bin
COPY tools tools
RUN cargo build --release -p otelcol-rs

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/otelcol-rs /otelcol-rs
ENTRYPOINT ["/otelcol-rs"]
CMD ["--config", "/etc/otelcol/config.yaml"]
