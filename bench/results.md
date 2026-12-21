| | Requests/s | Mean latency | p50 | p99 | Added p99 | Memory |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Mock provider, direct | 65,617 | 0.49 ms | 0.40 ms | 1.42 ms | | |
| Rust gateway (Axum) | 20,254 | 1.58 ms | 1.54 ms | 2.84 ms | 1.42 ms | 12.2 MB |
| Python gateway (FastAPI, 2 workers) | 1,040 | 30.79 ms | 10.42 ms | 195.25 ms | 193.82 ms | 148.0 MB |

2 CPUs shared by the load generator, the mock and the gateway; 32 concurrent clients for 15s each; Python 3.13.18. Errors: Rust 0, Python 0.
