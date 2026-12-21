"""The same gateway path in Python, for comparison: FastAPI + httpx.

Does what the Rust gateway does on a non-streaming request: hash the bearer
token and look up the key, check requests per minute, redact PII in user
messages, check declared tools, forward with fallback, read usage, add cost.
Written the way a competent team would write it, not slowed down on purpose.

    GATEWAY_CONFIG=bench/gateway.bench.toml uvicorn bench.py_gateway:app --port 8090
"""

from __future__ import annotations

import hashlib
import os
import re
import time
import tomllib

import httpx
from fastapi import FastAPI, Request
from fastapi.responses import JSONResponse

CFG = tomllib.load(open(os.environ.get("GATEWAY_CONFIG", "bench/gateway.bench.toml"), "rb"))
PROVIDERS = {p["name"]: p for p in CFG["providers"]}
MODELS = {m["name"]: m for m in CFG["models"]}
KEYS = {k["key_sha256"]: k for k in CFG["keys"]}
WINDOWS: dict[str, list[int]] = {}
SPEND: dict[str, float] = {}

EMAIL = re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}")
PHONE = re.compile(r"\+?[0-9]{1,3}[ -]?\(?[0-9]{3}\)?[ -]?[0-9]{3}[ -]?[0-9]{4}")

app = FastAPI()
client = httpx.AsyncClient(limits=httpx.Limits(max_connections=512, max_keepalive_connections=512))


def err(status: int, kind: str, msg: str) -> JSONResponse:
    return JSONResponse({"error": {"message": msg, "type": kind, "code": status}}, status_code=status)


@app.get("/healthz")
async def healthz() -> str:
    return "ok"


@app.post("/v1/chat/completions")
async def chat(request: Request):
    auth = request.headers.get("authorization", "")
    if not auth.startswith("Bearer "):
        return err(401, "invalid_api_key", "missing key")
    key = KEYS.get(hashlib.sha256(auth[7:].encode()).hexdigest())
    if key is None:
        return err(401, "invalid_api_key", "unknown key")
    body = await request.json()
    model = MODELS.get(body.get("model", ""))
    if model is None:
        return err(404, "model_not_found", "unknown model")

    allowed = key.get("allowed_tools", [])
    for t in body.get("tools", []):
        name = t.get("function", {}).get("name")
        if allowed and name not in allowed:
            return err(403, "tool_not_allowed", f"tool {name!r} not allowed")

    if key.get("redact_pii"):
        for m in body.get("messages", []):
            if m.get("role") in ("user", "tool") and isinstance(m.get("content"), str):
                m["content"] = PHONE.sub("[PHONE]", EMAIL.sub("[EMAIL]", m["content"]))

    minute = int(time.time() // 60)
    w = WINDOWS.setdefault(key["id"], [minute, 0])
    if w[0] != minute:
        w[0], w[1] = minute, 0
    if w[1] >= key["rpm"]:
        return err(429, "rate_limit_requests", "requests per minute exceeded")
    w[1] += 1

    for route in model["routes"]:
        p = PROVIDERS[route["provider"]]
        body["model"] = route["model"]
        try:
            r = await client.post(f"{p['base_url'].rstrip('/')}/chat/completions", json=body, timeout=60)
        except httpx.HTTPError:
            continue
        if r.status_code == 429 or r.status_code >= 500:
            continue
        v = r.json()
        u = v.get("usage") or {}
        usd = u.get("prompt_tokens", 0) * model["input_per_mtok"] / 1e6 + u.get(
            "completion_tokens", 0
        ) * model["output_per_mtok"] / 1e6
        SPEND[key["id"]] = SPEND.get(key["id"], 0.0) + usd
        return JSONResponse(v, status_code=r.status_code, headers={"x-gateway-provider": p["name"]})
    return err(502, "all_providers_failed", "no provider could serve this request")
