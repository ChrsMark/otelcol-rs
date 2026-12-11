#!/usr/bin/env bash
# usage: tools/capture.sh <outdir> [since=60s]   (CTX defaults to kind-otelcol-rs)
set -euo pipefail
out=${1:?outdir}; since=${2:-60s}; ctx=${CTX:-kind-otelcol-rs}
mkdir -p "$out"
for impl in go rs; do
  ns=otel-$impl
  kubectl --context "$ctx" -n $ns logs -l app=otelcol-$impl-agent --since="$since" --tail=-1 --max-log-requests=20 > "$out/$impl-agent.jsonl" &
  kubectl --context "$ctx" -n $ns logs -l app=otelcol-$impl-cluster --since="$since" --tail=-1 > "$out/$impl-cluster.jsonl" &
done
wait
