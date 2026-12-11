# otelcol-rs

A lightweight OpenTelemetry collector for Kubernetes written in Rust, with equivalents of the `kubeletstats`
receiver, the `k8s_cluster` receiver and the `k8sattributes` processor, plus `otlphttp`/`file` exporters
(upstream-shaped YAML config).

- Build/test: `make build`, `make test`
- Compare with the Go k8s distro (correctness and resource usage): see [docs/BENCHMARK.md](docs/BENCHMARK.md)
- Results: [results/RESULTS.md](results/RESULTS.md)
- Tools: `tools/compare` (output diff), `tools/capture.sh`, `tools/bench.sh`, `tools/bench_report.py`, `tools/gen-metric-defs.rb`
