#!/usr/bin/env python3
"""Query Prometheus for a window and summarise CPU/memory per collector workload.

usage: bench_report.py <prom_url> <start_epoch> <end_epoch> <label> [out.json]
Samples are the monitor collector's container.* series (10s) for pods named otelcol-{go,rs}-{agent,cluster}-*.
"""
import json, re, statistics, sys, urllib.parse, urllib.request

prom, t0, t1, label = sys.argv[1], float(sys.argv[2]), float(sys.argv[3]), sys.argv[4]
out = sys.argv[5] if len(sys.argv) > 5 else None

def q(metric):
    query = f'{metric}{{k8s_namespace_name=~"otel-go|otel-rs",k8s_pod_name=~"otelcol-(go|rs)-(agent|cluster).*"}}'
    url = f"{prom}/api/v1/query_range?" + urllib.parse.urlencode({"query": query, "start": t0, "end": t1, "step": 10})
    res = json.load(urllib.request.urlopen(url))["data"]["result"]
    by = {}
    for s in res:
        m = re.match(r"otelcol-(go|rs)-(agent|cluster)", s["metric"]["k8s_pod_name"])
        by.setdefault(f"{m.group(1)}-{m.group(2)}", []).extend(float(v) for _, v in s["values"])
    return by

def pct(v, p):
    v = sorted(v)
    return v[min(len(v) - 1, int(round(p / 100 * (len(v) - 1))))]

cpu, ws, rss = q("container_cpu_usage"), q("container_memory_working_set_bytes"), q("container_memory_rss_bytes")
rows = {}
for w in sorted(set(cpu) | set(ws)):
    c, m, r = cpu.get(w, []), ws.get(w, []), rss.get(w, [])
    rows[w] = {
        "samples": len(c),
        "cpu_avg_mcores": round(statistics.mean(c) * 1000, 2) if c else None,
        "cpu_p95_mcores": round(pct(c, 95) * 1000, 2) if c else None,
        "mem_ws_median_mib": round(statistics.median(m) / 2**20, 1) if m else None,
        "mem_ws_peak_mib": round(max(m) / 2**20, 1) if m else None,
        "mem_rss_median_mib": round(statistics.median(r) / 2**20, 1) if r else None,
    }
print(f"### {label}  ({int(t1 - t0)}s window, per-pod samples)")
print("| workload | CPU avg (mcores) | CPU p95 (mcores) | WS median (MiB) | WS peak (MiB) | RSS median (MiB) | samples |")
print("|---|---|---|---|---|---|---|")
for w, r in rows.items():
    print(f"| {w} | {r['cpu_avg_mcores']} | {r['cpu_p95_mcores']} | {r['mem_ws_median_mib']} | {r['mem_ws_peak_mib']} | {r['mem_rss_median_mib']} | {r['samples']} |")
if out:
    json.dump({"label": label, "start": t0, "end": t1, "rows": rows}, open(out, "w"), indent=2)
