"""Turn bench/raw/*.json into bench/results.json and bench/results.md."""

import json
import os
import platform
import sys
from pathlib import Path

raw = Path(__file__).parent / "raw"
conc, secs = sys.argv[1], sys.argv[2]
d = json.loads((raw / "direct.json").read_text())
rows = []
for name in ("rust", "python"):
    r = json.loads((raw / f"{name}.json").read_text())
    m = json.loads((raw / f"{name}_mem.json").read_text())
    rows.append({
        "gateway": name,
        "rps": r["rps"],
        "errors": r["errors"],
        "mean_us": r["mean_us"],
        "p50_us": r["p50_us"],
        "p99_us": r["p99_us"],
        "overhead_p50_us": max(r["p50_us"] - d["p50_us"], 0),
        "overhead_p99_us": max(r["p99_us"] - d["p99_us"], 0),
        "rss_mb": round(m["rss_kb"] / 1024, 1),
    })
env = {"cpus": os.cpu_count(), "python": platform.python_version(), "machine": platform.machine(),
       "concurrency": int(conc), "seconds": int(secs)}
out = {"env": env, "direct": d, "gateways": rows}
(raw.parent / "results.json").write_text(json.dumps(out, indent=2) + "\n")

rs, py = rows
md = [
    "| | Requests/s | Mean latency | p50 | p99 | Added p99 | Memory |",
    "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    f"| Mock provider, direct | {d['rps']:,.0f} | {d['mean_us']/1000:.2f} ms | {d['p50_us']/1000:.2f} ms | {d['p99_us']/1000:.2f} ms | | |",
]
for r in rows:
    label = "Rust gateway (Axum)" if r["gateway"] == "rust" else "Python gateway (FastAPI, 2 workers)"
    md.append(f"| {label} | {r['rps']:,.0f} | {r['mean_us']/1000:.2f} ms | {r['p50_us']/1000:.2f} ms | "
              f"{r['p99_us']/1000:.2f} ms | {r['overhead_p99_us']/1000:.2f} ms | {r['rss_mb']} MB |")
md += ["", f"{env['cpus']} CPUs shared by the load generator, the mock and the gateway; "
       f"{conc} concurrent clients for {secs}s each; Python {env['python']}. Errors: Rust {rs['errors']}, Python {py['errors']}."]
(raw.parent / "results.md").write_text("\n".join(md) + "\n")
print("\n".join(md))
