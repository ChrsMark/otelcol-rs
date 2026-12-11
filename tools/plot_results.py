#!/usr/bin/env python3
"""Render PNG graphs from the benchmark JSON files.

usage: python tools/plot_results.py <official_run_dir> <custom_run_dir> <out_dir>
(needs matplotlib)
"""
import json, sys
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt

official, custom, out = sys.argv[1:4]
SCEN = [("S0-idle", "S0 idle"), ("S1-120pods", "S1 120 pods"), ("S2-churn-0-50", "S2 churn 0↔50")]
SERIES = [("Go official k8s distro", "#9aa5b1", official, "go"),
          ("Go custom (minimal)", "#2f6db5", custom, "go"),
          ("Rust (otelcol-rs)", "#e07b00", official, "rs")]

def load(d, s):
    return json.load(open(f"{d}/{s}.json"))["rows"]

def val(d, s, wl, key):
    return load(d, s)[wl][key]

def grouped(metric, title, ylabel, fname):
    fig, axes = plt.subplots(1, 2, figsize=(11, 4.2), sharey=False)
    for ax, kind in zip(axes, ["agent", "cluster"]):
        w = 0.26
        for i, (label, color, d, impl) in enumerate(SERIES):
            ys = [val(d, s, f"{impl}-{kind}", metric) for s, _ in SCEN]
            xs = [j + (i - 1) * w for j in range(len(SCEN))]
            bars = ax.bar(xs, ys, w, label=label, color=color)
            for b, y in zip(bars, ys):
                ax.annotate(f"{y:g}", (b.get_x() + b.get_width() / 2, y), ha="center", va="bottom", fontsize=7, xytext=(0, 2), textcoords="offset points")
        ax.set_xticks(range(len(SCEN)), [n for _, n in SCEN])
        ax.set_title("kubeletstats DaemonSet (per pod)" if kind == "agent" else "k8s_cluster Deployment (1 pod)", fontsize=10)
        ax.set_ylabel(ylabel)
        ax.spines[["top", "right"]].set_visible(False)
        ax.grid(axis="y", alpha=0.25)
        ax.set_axisbelow(True)
    axes[0].legend(frameon=False, fontsize=8)
    fig.suptitle(title, fontsize=12)
    fig.tight_layout()
    fig.savefig(f"{out}/{fname}", dpi=160)
    plt.close(fig)

grouped("cpu_avg_mcores", "CPU usage, average over 30 min", "millicores", "cpu_avg.png")
grouped("cpu_p95_mcores", "CPU usage, p95 over 30 min", "millicores", "cpu_p95.png")
grouped("mem_ws_median_mib", "Memory working set, median over 30 min", "MiB", "memory_median.png")
grouped("mem_ws_peak_mib", "Memory working set, peak over 30 min", "MiB", "memory_peak.png")

# sizes
fig, axes = plt.subplots(1, 2, figsize=(9, 3.8))
names = ["Rust", "Go custom", "Go official"]
colors = ["#e07b00", "#2f6db5", "#9aa5b1"]
for ax, (title, vals) in zip(axes, [("Binary size (MB)", [12.3, 75.1, 184.5]), ("Container image size (MB)", [65.8, 101, 231.8])]):
    bars = ax.bar(names, vals, color=colors)
    for b, v in zip(bars, vals):
        ax.annotate(f"{v:g}", (b.get_x() + b.get_width() / 2, v), ha="center", va="bottom", fontsize=8, xytext=(0, 2), textcoords="offset points")
    ax.set_title(title, fontsize=10)
    ax.spines[["top", "right"]].set_visible(False)
fig.tight_layout()
fig.savefig(f"{out}/sizes.png", dpi=160)
