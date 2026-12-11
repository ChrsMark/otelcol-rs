# Benchmark and correctness procedure

Compares `otelcol-rs` with the OpenTelemetry Collector k8s distro (`otel/opentelemetry-collector-k8s:0.166.0`,
the release matching the contrib source used as the reference) on a local kind cluster. Results: `results/RESULTS.md`.

Prerequisites: docker (>= 8 GiB for the VM and no other kind clusters running; 7.7 GiB was marginal above ~120 pods), kind, kubectl, helm not needed,
rust toolchain, python3. All kubectl calls use context `kind-$(CLUSTER)` (default cluster name `otelcol-rs`);
the machine may hold other kind clusters and GKE contexts, so never rely on the current context.

## 1. Cluster and monitoring
```
make kind-up                  # 1 control-plane + 3 workers (deploy/kind/cluster.yaml)
make deploy-monitoring        # prometheus (OTLP receiver on), grafana (dashboard "otelcol go vs rs"), monitor collector
make deploy-sink              # shared OTLP sink that discards data (contrib nop exporter), namespace bench-sink
make kind-load                # build the Rust image (Dockerfile) and load it into kind
kubectl --context kind-otelcol-rs create namespace otel-rs; kubectl --context kind-otelcol-rs create namespace otel-go
make deploy-rs deploy-go      # Rust DaemonSet+Deployment in otel-rs, Go distro DaemonSet+Deployment in otel-go
make grafana                  # http://localhost:3000, dashboard CPU/memory per collector
```
Both sides run identical pipelines: kubeletstats (10s, container+pod+node groups) DaemonSet and k8s_cluster (10s)
Deployment (1 replica), each followed by k8sattributes (explicit `k8s.pod.uid` association, same `extract.metadata`),
batch and otlphttp (gzip) to the sink. Requests 100m CPU / 128Mi, memory limit 1Gi, no CPU limit. The Go
cluster Role additionally needs `services` (upstream watches Services). The monitor collector (kubeletstats,
filter to otel-go/otel-rs) is the only measurement source, so neither collector measures itself.

## 2. Correctness (output parity)
Deployed manifests export to the sink, so switch to stdout exporters first:
```
python3 tools/compare_mode.py | kubectl --context kind-otelcol-rs apply -f -
kubectl --context kind-otelcol-rs -n otel-rs rollout restart ds/otelcol-rs-agent deploy/otelcol-rs-cluster
kubectl --context kind-otelcol-rs -n otel-go rollout restart ds/otelcol-go-agent deploy/otelcol-go-cluster
# wait until all four have rolled out AND ~2 minutes passed (cpu.usage needs two samples)
make compare OUT=/tmp/cap SINCE=40s
```
`tools/capture.sh` collects the same time window from all pods; `otelcol-compare` aligns resources by identity and
checks resource attributes, entity refs, schema URL, metric scope/unit/description/type, data point attributes and
values. State metrics must match exactly; kubelet usage/counter metrics may drift (default 5%, warning only).
Exit status is non-zero on any fatal difference. For churn: scale a deployment (e.g. `kubectl create deployment pause
--image=registry.k8s.io/pause:3.9 --replicas=40`) and compare again after ~75s, then after scaling down.
Pitfall: make sure every DaemonSet pod has rolled before capturing, otherwise the two sides cover different nodes.
Restore benchmark mode afterwards: `make deploy-rs deploy-go` and restart the four workloads.

## 3. Benchmark
```
NAMESPACES=10 PODS_PER_NS=12 CHURN_REPLICAS=50 tools/bench.sh results/<run> 120 600
# or: make bench RUN=<run> WARMUP=120 MEASURE=600   (defaults: 20 namespaces x 12 pods, churn 0<->100)
```
Scenarios, run back to back: S0 idle (system pods only); S1 scale (namespaces x pods pause pods); S2 churn
(a deployment scaled 0<->N every 60s, on top of S1). Each has WARMUP seconds of warm-up, then a MEASURE-second
window. For each, `tools/bench_report.py` queries Prometheus (`container_cpu_usage`, `container_memory_working_set_bytes`,
`container_memory_rss_bytes`, 10s samples) for pods `otelcol-{go,rs}-{agent,cluster}-*` and prints per-workload CPU
avg/p95 (millicores) and working-set median/peak, plus container restarts. Output: `results/<run>/<scenario>.{md,json}`.
Image and binary sizes: `docker images`; `docker create` + `docker cp` the binary (`/otelcol-rs`, `/otelcol-k8s`).

Notes: the Docker VM matters: 240+ pods made the control plane crash-loop on 7.7 GiB. Check
`kubectl -n kube-system get pods` after each run and treat S1/S2 as noisy if restarts increased.
Not measured: apiserver request rate (kind metrics do not identify the client), startup time, S3 (many objects).

## 3b. Custom minimal Go build (fairer binary-size baseline)
```
docker build -t otelcol-go-custom:dev deploy/go-custom        # ocb build, needs Go 1.26 (builder image golang:1.26)
kind load docker-image otelcol-go-custom:dev --name otelcol-rs
kubectl --context kind-otelcol-rs apply -f deploy/go-custom/otelcol-go.yaml   # same config as deploy/go, other image
kubectl --context kind-otelcol-rs -n otel-go rollout restart ds/otelcol-go-agent deploy/otelcol-go-cluster
python3 tools/compare_mode.py deploy/go-custom/otelcol-go.yaml | ...   # correctness mode for this manifest
```
`tools/bench.sh` removes its load namespaces (bench-N, churn) at start and exit, so S0 is always idle.

## 4. Teardown
`make kind-down` (deletes only `$(CLUSTER)`, default `otelcol-rs`).
