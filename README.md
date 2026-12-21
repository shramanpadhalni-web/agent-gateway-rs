# agent-gateway

**An OpenAI-compatible gateway for AI traffic, in Rust. One 12 MB process: per-key limits and budgets, PII redaction, a tool firewall, provider fallback, streaming, cost accounting, and workload-identity auth to AWS, Azure and GCP.**

Part 2 of **Python authors, Rust runs**. Part 1 moved an agent's hot path into Rust behind a Python call. This part takes the next step: the component that every agent request in the company passes through. That's where milliseconds and megabytes multiply, and it's where Rust has the clearest case.

```mermaid
%%{init: {'theme':'base','themeVariables':{'primaryColor':'#FFF8DC','primaryBorderColor':'#C9A227','primaryTextColor':'#3A3A3A','lineColor':'#8C7A3A','fontFamily':'Inter, Segoe UI, sans-serif','fontSize':'14px'}}}%%
flowchart LR
    A[Agents and apps<br/>any OpenAI SDK] --> G
    subgraph G[agent-gateway]
        direction TB
        K[Key check<br/>SHA-256, no plain keys stored] --> L[Limits<br/>requests, tokens, budget]
        L --> P[Policy<br/>PII redaction, tool firewall]
        P --> R[Route<br/>fallback, circuit breaker]
        R --> C[Account<br/>tokens, cost, metrics]
    end
    R --> B[AWS Bedrock<br/>PrivateLink]
    R --> Z[Azure OpenAI<br/>private endpoint]
    R --> V[Vertex AI<br/>Private Service Connect]
    R --> O[vLLM on-prem<br/>or in a sovereign boundary]
```

## Measured

`bench/run.sh`: the same mock provider, the same load (32 clients, 15 s), direct and then through each gateway. The Python gateway does the same work on the same path (FastAPI + httpx, 2 workers): key hash, rate limit, redaction, tool check, forward with fallback, cost.

| | Requests/s | Mean latency | p99 latency | Added p99 | Memory |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mock provider, direct | 65,617 | 0.49 ms | 1.42 ms | | |
| **Rust gateway (Axum)** | **20,254** | **1.58 ms** | **2.84 ms** | **1.42 ms** | **12.2 MB** |
| Python gateway (FastAPI, 2 workers) | 1,040 | 30.79 ms | 195.25 ms | 193.82 ms | 148.0 MB |

About **19x the throughput, a p99 under 3 ms instead of about 200 ms, at a twelfth of the memory.** Measured on a 2-CPU VM where the load generator, mock and gateway share the cores; Python ranged from 650 to 1,060 requests/s across runs, Rust from 20k to 22k. Full output in [`bench/results.md`](bench/results.md).

The independent check: LiteLLM, the most widely used Python gateway, published the same comparison when it started moving to Rust, with a mock upstream and an Axum forwarder against its Python proxy, and reported about 15x the throughput and 11x less memory ([LiteLLM blog](https://docs.litellm.ai/blog/litellm-rust-launch)). Different harness, same shape.

What measuring taught:

1. **Logging every request cost a third of the throughput.** With an INFO line per request to stdout the Rust gateway did about 14k requests/s; at WARN, about 21k. Ship spans to a collector in batches, not lines to stdout.
2. **The tail is where Python hurts.** Python's median was sometimes close to Rust's; its p99 was 70 times worse. Agents chain calls, so the tail is what users feel.
3. **Memory decides the bill at scale.** 12 MB versus 148 MB per replica is the difference between packing gateways next to agents and running a separate fleet.

## What it does

| Concern | How |
| --- | --- |
| Who is calling | Bearer keys, stored only as SHA-256 hashes in config |
| How much | Requests per minute, tokens per minute (estimated, then settled from real usage), monthly budget in USD |
| What reaches the model | Emails, Luhn-valid card numbers and phone numbers redacted in user and tool messages, using [part 1's](https://github.com/shramanpadhalni-web/python-authors-rust-runs) property-tested Rust core |
| What the model may do | Tool firewall: a key declares only allowed tools, and a model's call to any other tool is blocked, in full and in streamed responses |
| Where it goes | Ordered routes per model; fallback on connection errors, 429 and 5xx; circuit breaker per provider |
| Provider auth | Static key from env, GKE metadata server token, or Azure workload identity token exchange, cached and refreshed |
| Streaming | Server-sent events passed through as they arrive; usage read from the final chunk |
| Observability | Prometheus `/metrics` (requests, tokens, cost, fallbacks, blocks, redactions), JSON logs with OpenTelemetry GenAI attribute names |

Client errors from a provider (4xx other than 429) are passed back, not retried: they're the caller's to fix.

## Run it

```bash
cargo test --release                  # unit tests + end-to-end with real processes
docker compose -f deploy/compose/docker-compose.yml up
curl -s localhost:8080/v1/chat/completions -H 'Authorization: Bearer demo-key' \
  -H 'Content-Type: application/json' \
  -d '{"model":"chat-default","messages":[{"role":"user","content":"mail me at jo@example.com"}]}'
```

The first mock provider fails every third request; watch `x-gateway-provider` switch and `[EMAIL]` appear. Or download a binary from [Releases](../../releases) and run `agent-gateway gateway.example.toml`.

## Deploy anywhere: one image, five targets

| Target | Models reached through | Identity | Files |
| --- | --- | --- | --- |
| **AWS** (EKS) | Bedrock OpenAI-compatible API over PrivateLink | Bedrock API key in Secrets Manager, read via EKS Pod Identity | [`deploy/terraform/aws`](deploy/terraform/aws), [`targets/aws.yaml`](deploy/gitops/targets/aws.yaml) |
| **Azure** (AKS) | Azure OpenAI, public access and key auth off, private endpoint | Workload identity, Entra token | [`deploy/terraform/azure`](deploy/terraform/azure), [`targets/azure.yaml`](deploy/gitops/targets/azure.yaml) |
| **GCP** (GKE Autopilot) | Vertex AI via Private Service Connect, VPC Service Controls perimeter | Workload Identity, metadata server token | [`deploy/terraform/gcp`](deploy/terraform/gcp), [`targets/gcp.yaml`](deploy/gitops/targets/gcp.yaml) |
| **On-prem** | vLLM in the cluster (OpenAI API) | None needed in-cluster | [`targets/onprem.yaml`](deploy/gitops/targets/onprem.yaml) |
| **Sovereign / air-gapped** | Models inside the boundary | Local | [`targets/sovereign.yaml`](deploy/gitops/targets/sovereign.yaml), [`deploy/airgap`](deploy/airgap) |

The Helm chart is the same everywhere: non-root, read-only root filesystem, all capabilities dropped, spread across zones, autoscaled, with a NetworkPolicy that admits only agent namespaces and allows egress only to private endpoints. The Terraform is a reference, not a landing zone: it passes 324 checkov checks, and every skipped check has its reason in [`.checkov.yaml`](.checkov.yaml).

## CI/CD: build once, sign, promote by digest

```mermaid
%%{init: {'theme':'base','themeVariables':{'primaryColor':'#FFF8DC','primaryBorderColor':'#C9A227','primaryTextColor':'#3A3A3A','lineColor':'#8C7A3A','fontFamily':'Inter, Segoe UI, sans-serif','fontSize':'14px'}}}%%
flowchart LR
    PR[Pull request] --> CI[ci.yml<br/>fmt, clippy, tests, bench,<br/>cargo-deny, helm, terraform,<br/>checkov, image smoke test]
    CI --> T[Tag v*]
    T --> R[release.yml<br/>binaries x4, multi-arch image,<br/>SBOM, cosign keyless sign,<br/>build provenance]
    R --> P[promote.yml<br/>verify signature,<br/>PR pins digest per env]
    P --> A[Argo CD<br/>dev, staging, prod<br/>on every cloud]
    R -.-> X[Air-gap bundle<br/>image + signature + chart]
```

- **Nothing deploys by tag.** Environments pin the image digest, so what runs is exactly what CI built and signed.
- **No long-lived signing keys.** Images are signed keylessly with GitHub's OIDC identity; `promote` refuses anything this repository's release workflow didn't sign. Air-gapped sites use a key instead, since keyless verification needs the public transparency log.
- **No pipeline holds cluster credentials.** Argo CD pulls from Git in each cluster.
- **Production needs a person.** The `prod` GitHub environment requires reviewers.

## Shipping a product without its source

[`examples/private-to-public-release.yml`](examples/private-to-public-release.yml) is the same release flow run from a private repository: it builds there and publishes only binaries and an image to a public showcase repository. Compiled Rust doesn't give away its source the way Python (even `.pyc`) does, which is another reason the core of a product belongs in the compiled part.

## Build or buy

Build this only if you need something the products don't do. Often you don't:

| Option | Language | Good fit |
| --- | --- | --- |
| [Bifrost](https://github.com/maximhq/bifrost) | Go | Fast self-hosted gateway with a UI, MCP support and governance, Apache-2.0 core |
| [Agent Router](https://aaif.io/blog/agent-router-joins-aaif) (formerly Envoy AI Gateway) | Go, on Envoy | Teams already on Envoy Gateway and Kubernetes Gateway API |
| [LiteLLM](https://docs.litellm.ai/) | Python, moving to Rust | Widest provider coverage, Python-native teams |
| [Azure API Management AI gateway](https://learn.microsoft.com/azure/api-management/genai-gateway-capabilities), [Apigee](https://docs.cloud.google.com/apigee/docs/api-platform/tutorials/using-ai-token-policies) | Managed | One cloud, existing API management, token-limit policies out of the box |

Build when the gateway must embed your own policy code (a domain-specific redaction or a firewall tied to your agent contracts), run inside a sovereign or air-gapped boundary with a small, auditable footprint, or sit in the hot path next to every agent where 12 MB per replica matters.

## Layout

```
src/            gateway (auth, limits, policy, routing, metrics), mock-llm, loadgen
tests/e2e.rs    real processes: fallback, redaction, firewall, streaming, limits, workload identity
bench/          Rust vs Python benchmark and committed results
deploy/         Helm chart, Terraform (AWS, Azure, GCP), GitOps envs and targets, air-gap bundle
.github/        ci, release (binaries, image, SBOM, signing, provenance), promote
examples/       private-to-public release
```

## Licence

Apache-2.0.

---

Hem Chandra (Shraman) Padhalni · [Portfolio](https://claude.ai/u/shraman-padhalni) · Part 1: [python-authors-rust-runs](https://github.com/shramanpadhalni-web/python-authors-rust-runs)
