#!/usr/bin/env bash
# Build a transfer bundle for a disconnected site: the image by digest, its
# signature and SBOM attestation, the Helm chart, and checksums. Carry it across
# the boundary, verify it on the inside with the public key, push to the local
# registry. Nothing inside the boundary ever calls out.
#
#   deploy/airgap/bundle.sh ghcr.io/shramanpadhalni-web/agent-gateway@sha256:...
#
# Needs: skopeo, cosign, helm. Images for air-gapped sites are signed with a key
# (cosign.pub ships in the bundle), because keyless verification needs the
# public transparency log, which a disconnected site cannot reach.
set -euo pipefail
IMAGE=${1:?image@sha256:digest}
OUT=${2:-airgap-bundle}
mkdir -p "$OUT"
skopeo copy --all "docker://$IMAGE" "oci-archive:$OUT/agent-gateway.oci.tar"
cosign save "$IMAGE" --dir "$OUT/signatures"
helm package deploy/helm/agent-gateway -d "$OUT"
cp deploy/airgap/cosign.pub "$OUT/" 2>/dev/null || echo "warning: add deploy/airgap/cosign.pub"
cat > "$OUT/INSTALL.txt" <<TXT
Inside the boundary:
  sha256sum -c SHA256SUMS
  cosign load --dir signatures \$LOCAL_REGISTRY/ai/agent-gateway
  skopeo copy oci-archive:agent-gateway.oci.tar docker://\$LOCAL_REGISTRY/ai/agent-gateway@${IMAGE#*@}
  cosign verify --key cosign.pub --offline=true --insecure-ignore-tlog=true \$LOCAL_REGISTRY/ai/agent-gateway@${IMAGE#*@}
  helm upgrade --install agent-gateway agent-gateway-*.tgz -f sovereign.yaml --set image.digest=${IMAGE#*@}
TXT
(cd "$OUT" && sha256sum agent-gateway.oci.tar ./*.tgz > SHA256SUMS)
echo "bundle ready in $OUT"
