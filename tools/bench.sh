#!/usr/bin/env bash
# Runs S0 (idle), S1 (scale), S2 (churn on top of S1) against the Go and Rust collectors already deployed.
# usage: [NAMESPACES=20 PODS_PER_NS=12 CHURN_REPLICAS=100] tools/bench.sh <outdir> [warmup_s=120] [measure_s=600]      CTX defaults to kind-otelcol-rs
set -euo pipefail
out=${1:?outdir}; warm=${2:-120}; meas=${3:-600}; ctx=${CTX:-kind-otelcol-rs}
ns_n=${NAMESPACES:-20}; per_ns=${PODS_PER_NS:-12}; churn_n=${CHURN_REPLICAS:-100}
K="kubectl --context $ctx"; here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$out"
$K -n monitoring port-forward svc/prometheus 19091:9090 >/dev/null 2>&1 & pf=$!
cleanup_load() {
  $K get ns -o name | grep -E '^namespace/(bench-[0-9]+|churn)$' | xargs -r $K delete --wait=false >/dev/null 2>&1 || true
}
trap 'kill $pf 2>/dev/null || true; kill ${churn:-0} 2>/dev/null || true; cleanup_load' EXIT
# S0 must be idle: remove load left over from a previous run and wait until it is gone.
cleanup_load
until [ "$($K get ns --no-headers | grep -cE '^(bench-[0-9]+|churn) ')" = 0 ]; do python3 -c "import time;time.sleep(2)"; done
until curl -sf localhost:19091/-/ready >/dev/null; do :; done

measure() { # name
  echo "[$(date +%T)] $1: warm-up ${warm}s"; python3 -c "import time;time.sleep($warm)"
  s=$(date +%s); echo "[$(date +%T)] $1: measuring ${meas}s"; python3 -c "import time;time.sleep($meas)"; e=$(date +%s)
  python3 "$here/bench_report.py" http://localhost:19091 $s $e "$1" "$out/$1.json" | tee "$out/$1.md"
  $K get pods -A -o json | python3 -c "
import sys,json
for p in json.load(sys.stdin)['items']:
  if p['metadata']['namespace'] in ('otel-go','otel-rs'):
    for c in p['status'].get('containerStatuses',[]):
      lt=c.get('lastState',{}).get('terminated')
      if c['restartCount']: print('RESTARTS',p['metadata']['name'],c['restartCount'],lt)" | tee -a "$out/$1.md"
}

measure S0-idle

for i in $(seq 1 $ns_n); do
  $K create namespace bench-$i >/dev/null 2>&1 || true
  $K -n bench-$i create deployment pause --image=registry.k8s.io/pause:3.9 --replicas=$per_ns >/dev/null 2>&1 || $K -n bench-$i scale deploy/pause --replicas=$per_ns >/dev/null
done
for i in $(seq 1 $ns_n); do $K -n bench-$i rollout status deploy/pause --timeout=300s >/dev/null; done
echo "S1 pods: $($K get pods -A --no-headers | wc -l)"
measure S1-$((ns_n*per_ns))pods

$K create namespace churn >/dev/null 2>&1 || true
$K -n churn create deployment pause --image=registry.k8s.io/pause:3.9 --replicas=0 >/dev/null 2>&1 || true
( while true; do $K -n churn scale deploy/pause --replicas=$churn_n >/dev/null; python3 -c "import time;time.sleep(60)"; $K -n churn scale deploy/pause --replicas=0 >/dev/null; python3 -c "import time;time.sleep(60)"; done ) & churn=$!
measure S2-churn-0-$churn_n

kill $churn 2>/dev/null || true
echo "done"
