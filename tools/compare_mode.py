#!/usr/bin/env python3
"""Print the Go and Rust collector manifests with the otlphttp exporter replaced by a stdout `file` exporter,
so tools/capture.sh + otelcol-compare can read their output. Deployed manifests use otlphttp (benchmark mode).

usage: python3 tools/compare_mode.py [go-manifest, default deploy/go/otelcol-go.yaml] | kubectl --context kind-otelcol-rs apply -f -
       then restart the four workloads (see docs/BENCHMARK.md)
"""
import pathlib
import sys

root = pathlib.Path(__file__).resolve().parent.parent
docs = []
for path, name, out in [
    ("deploy/rust/kubeletstats-daemonset.yaml", "file/debug", "stdout"),
    ("deploy/rust/k8scluster-deployment.yaml", "file/debug", "stdout"),
    (sys.argv[1] if len(sys.argv) > 1 else "deploy/go/otelcol-go.yaml", "file/stdout", "/dev/stdout"),
]:
    s = (root / path).read_text()
    s = s.replace("      otlphttp:\n        endpoint: http://sink.bench-sink:4318\n", f"      {name}:\n        path: {out}\n")
    s = s.replace("exporters: [otlphttp]", f"exporters: [{name}]")
    docs.append(s)
print("\n---\n".join(docs))
