# otelcol-rs vs OpenTelemetry Collector k8s distro: resource comparison

Go: `otel/opentelemetry-collector-k8s:0.166.0`. Rust: `otelcol-rs:dev` (this repo). Procedure: `docs/BENCHMARK.md`.
Same pipelines on both sides: kubeletstats DaemonSet (3 workers, 10s, container+pod+node groups) and k8s_cluster
Deployment (1 replica, 10s), each -> k8sattributes (uid association) -> batch -> otlphttp/gzip to a shared sink that
discards data. Requests 100m CPU / 128Mi, memory limit 1Gi, no CPU limit. Measured externally by a contrib 0.166.0
kubeletstats collector (10s samples) into Prometheus; neither collector measures itself.

## Headline vs the official distro (run 3)
Fresh kind cluster (1 control-plane + 3 workers) on a 12-CPU / 7.7 GiB Docker VM. Each scenario: 5 min warm-up, then a
**30 min** window. S0 idle (system pods only); S1 = 120 pause pods in 10 namespaces; S2 = S1 plus a deployment scaled
0<->50 every 60s. Per-pod samples. The control plane had 0 restarts, the sink 0, and no collector restarted during the run.

| Scenario | Workload | CPU avg (mcores) | CPU p95 | WS median (MiB) | WS peak (MiB) | RSS median (MiB) |
|---|---|---|---|---|---|---|
| S0 idle | go-agent | 1.19 | 2.13 | 40.3 | 128.6 | 33.5 |
| | **rs-agent** | **0.37** | 0.46 | **2.7** | 12.4 | 1.7 |
| | go-cluster | 1.40 | 2.34 | 50.6 | 131.3 | 38.9 |
| | **rs-cluster** | **0.37** | 0.58 | **6.0** | 14.5 | 4.4 |
| S1 120 pods | go-agent | 4.31 | 7.49 | 50.8 | 185.1 | 48.8 |
| | **rs-agent** | **0.50** | 0.75 | **4.0** | 13.9 | 3.2 |
| | go-cluster | 6.02 | 9.63 | 59.2 | 192.0 | 55.3 |
| | **rs-cluster** | **0.54** | 0.98 | **5.8** | 15.9 | 4.5 |
| S2 churn 0<->50 | go-agent | 12.02 | 24.33 | 51.8 | 181.0 | 49.5 |
| | **rs-agent** | **0.87** | 1.89 | **4.7** | 14.3 | 3.6 |
| | go-cluster | 14.76 | 35.54 | 58.1 | 159.4 | 55.2 |
| | **rs-cluster** | **1.66** | 5.13 | **6.2** | 13.7 | 4.8 |

Go / Rust ratio (average CPU, median working set):

| Scenario | agent CPU | cluster CPU | agent memory | cluster memory |
|---|---|---|---|---|
| S0 idle | 3.2x | 3.8x | 14.9x | 8.4x |
| S1 120 pods | 8.6x | 11.1x | 12.7x | 10.2x |
| S2 churn | 13.8x | 8.9x | 11.0x | 9.4x |

Peak working set: Go 129-192 MiB vs Rust 12-16 MiB (about 9-13x).

## Fairer baseline: custom minimal Go build (run 4)
The official `otelcol-k8s` distro bundles many components the benchmark never uses. Run 4 repeats run 3 with a Go collector
built by `ocb` containing only kubeletstats, k8s_cluster, k8sattributes, batch, otlphttp and file (same module versions as
the official 0.166.0 manifest, stripped, distroless base; `deploy/go-custom/`). Everything else is identical to run 3
(5 min warm-up, 30 min windows, 120 pods, churn 0<->50). 0 control-plane/sink/collector restarts, 0 collector warnings.
Output parity with Rust re-verified on this build (470 k8s_cluster resources, 193 agent resources; `results/correctness-custom/`).

| Scenario | Workload | CPU avg (mcores) | CPU p95 | WS median (MiB) | WS peak (MiB) | RSS median (MiB) |
|---|---|---|---|---|---|---|
| S0 idle | go-custom agent | 1.14 | 1.91 | 23.1 | 73.3 | 19.4 |
| | **rs-agent** | **0.39** | 0.55 | **2.5** | 13.1 | 1.7 |
| | go-custom cluster | 1.37 | 2.33 | 32.1 | 77.7 | 24.1 |
| | **rs-cluster** | **0.42** | 0.61 | **5.6** | 14.0 | 4.2 |
| S1 120 pods | go-custom agent | 3.42 | 6.21 | 22.1 | 79.6 | 20.3 |
| | **rs-agent** | **0.53** | 0.99 | **3.9** | 14.5 | 3.1 |
| | go-custom cluster | 3.46 | 5.40 | 31.5 | 79.1 | 27.3 |
| | **rs-cluster** | **0.59** | 1.09 | **5.6** | 15.9 | 4.4 |
| S2 churn 0<->50 | go-custom agent | 5.83 | 11.71 | 22.1 | 78.1 | 20.1 |
| | **rs-agent** | **0.85** | 1.74 | **4.8** | 15.0 | 3.6 |
| | go-custom cluster | 7.24 | 14.98 | 28.5 | 80.2 | 25.2 |
| | **rs-cluster** | **1.53** | 4.94 | **6.1** | 13.8 | 4.7 |

Go (custom) / Rust ratio (average CPU, median working set):

| Scenario | agent CPU | cluster CPU | agent memory | cluster memory |
|---|---|---|---|---|
| S0 idle | 2.9x | 3.3x | 9.2x | 5.7x |
| S1 120 pods | 6.5x | 5.9x | 5.7x | 5.6x |
| S2 churn | 6.9x | 4.7x | 4.6x | 4.7x |

Peak working set: Go custom 73-80 MiB vs Rust 13-16 MiB (about 5-6x).

Official distro -> custom build (Go only): median working set drops 30-55% (e.g. S1 agent 50.8 -> 22.1 MiB), average CPU drops
15-50% (S1 agent 4.31 -> 3.42, S2 agent 12.02 -> 5.83 mcores). The S2 CPU change is large enough that part of it is probably run-to-run
variance (Go's churn CPU varied widely across earlier runs), so treat that delta as indicative. The Rust advantage shrinks from roughly
9-15x to 5-9x on memory and from 9-14x to 5-7x on CPU under load (idle CPU 3-4x either way), but remains substantial.

## Static
| | Rust | Go custom (minimal) | Go official k8s distro |
|---|---|---|---|
| image | 65.8 MB | 101 MB | 231.8 MB |
| binary | 12.3 MB | 75.1 MB | 184.5 MB |

## Correctness (tools/compare, Go output vs Rust output)
On the run-3 cluster, idle: k8s_cluster 92 resources / 197 data points PASS; kubeletstats+k8sattributes 23 resources /
541 data points PASS (64 sampled-value drift warnings, e.g. Grafana memory while it warmed up; not fatal). Earlier
sessions on the same code also passed for steady state, scale-up (40 pods), scale-down, and k8s_cluster under a 240-pod
load (640 resources, 1026 data points). Compared: resource attributes, entity refs, schema URL, metric
scope/unit/description/type, data point attributes and values (state metrics exact; kubelet usage/counter gauges within 5%
or warning only). Raw captures: `results/correctness/`.

## Caveats
- One local kind cluster, one run per scenario. Indicative, not precise; ratios between runs vary (see appendix: Go's S1 CPU
  was 34 mcores at 240 pods in run 1 and 6 mcores at 120 pods in run 2), while Rust stays stable.
- Two other kind clusters (`kind`, `k137`, about 3.4 GiB combined) were running on the same Docker VM, leaving roughly 4 GiB.
  They were idle but compete for memory; the 7.7 GiB VM could not host 240+ pods reliably.
- The kind control plane uses relaxed leader-election timeouts (`deploy/kind/cluster.yaml`); with defaults, the
  controller-manager/scheduler crash-looped under load in the earlier runs.
- The Rust agent logged 5 failed kubelet scrapes (worker2) and the Rust cluster collector one retried export, all while the
  120 pods were being created at the start of S1, before the measurement window. Go logged none.
- 120 pods is small; per-node pod count is ~40. Larger clusters may widen or narrow the gap. S3 (many objects),
  apiserver request rate and startup time were not measured.
- Rust differs from upstream by design: no Service watcher in k8s_cluster, no entity events, no metadata exporters, no
  leader election; only default-enabled metrics/attributes are implemented (config options outside that set are rejected).
- Go's k8sattributes in 0.166 emits `container.image.tags` (array) not `container.image.tag`; Rust follows that.

## Appendix: earlier runs (superseded; noisy)
Run 1 and run 2 used 10 min windows, 2 min warm-up, default leader election. The control plane crash-looped during
S1/S2 of run 1 and S2 of run 2, and the sink was OOM-killed twice in run 1.

### Run 2 (120 pods; churn 0<->50 every 60s on top of S1), per-pod samples
| Scenario | Workload | CPU avg (mcores) | CPU p95 | WS median (MiB) | WS peak (MiB) |
|---|---|---|---|---|---|
| S0 idle | go-agent | 2.54 | 4.03 | 35.4 | 157.4 |
| | rs-agent | 0.43 | 0.58 | 2.8 | 12.1 |
| | go-cluster | 2.84 | 5.39 | 46.6 | 153.5 |
| | rs-cluster | 0.47 | 0.70 | 5.5 | 16.4 |
| S1 120 pods | go-agent | 5.95 | 11.41 | 48.7 | 126.1 |
| | rs-agent | 0.52 | 0.87 | 4.0 | 14.8 |
| | go-cluster | 8.26 | 13.32 | 57.2 | 110.8 |
| | rs-cluster | 0.54 | 0.88 | 5.7 | 13.7 |
| S2 churn | go-agent | 26.5 | 142.5 | 50.9 | 179.0 |
| | rs-agent | 0.93 | 2.09 | 5.0 | 14.6 |
| | go-cluster | 35.0 | 94.9 | 61.7 | 103.3 |
| | rs-cluster | 1.47 | 4.73 | 8.7 | 13.7 |

### Run 1 (240 pods; churn 0<->100)
| Scenario | Workload | CPU avg (mcores) | CPU p95 | WS median (MiB) | WS peak (MiB) |
|---|---|---|---|---|---|
| S0 idle | go-agent | 1.33 | 2.67 | 40.2 | 116.6 |
| | rs-agent | 0.38 | 0.56 | 2.5 | 12.4 |
| | go-cluster | 1.70 | 2.72 | 47.2 | 113.4 |
| | rs-cluster | 0.39 | 0.61 | 5.4 | 10.1 |
| S1 240 pods | go-agent | 34.3 | 117.4 | 55.2 | 99.7 |
| | rs-agent | 0.86 | 1.5 | 6.3 | 14.7 |
| | go-cluster | 40.2 | 125.8 | 72.0 | 117.3 |
| | rs-cluster | 0.86 | 1.58 | 16.9 | 22.4 |
| S2 churn | go-agent | 27.6 | 167.5 | 53.6 | 156.8 |
| | rs-agent | 0.95 | 1.68 | 6.6 | 16.2 |
| | go-cluster | 40.3 | 204.1 | 64.9 | 133.7 |
| | rs-cluster | 1.07 | 2.05 | 18.8 | 21.3 |

- Run 3 supersedes these; they are kept because they show the scaling trend (240 pods: Go 34-40 mcores vs Rust 0.9).
