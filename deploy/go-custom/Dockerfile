FROM golang:1.26-bookworm AS build
RUN go install go.opentelemetry.io/collector/cmd/builder@v0.166.0
COPY builder-config.yaml /build/builder-config.yaml
RUN CGO_ENABLED=0 builder --config=/build/builder-config.yaml
FROM gcr.io/distroless/static-debian12:nonroot
COPY --from=build /build/out/otelcol-go-custom /otelcol-go-custom
ENTRYPOINT ["/otelcol-go-custom"]
