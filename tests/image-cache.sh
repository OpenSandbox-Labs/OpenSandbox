#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export OPENSANDBOX_K8S_NAMESPACE=opensandbox-test
unset OPENSANDBOX_K8S_IMAGE OPENSANDBOX_K8S_PULL_SECRET
export OPENSANDBOX_K8S_BOOTSTRAP_IMAGE=registry.example/base:latest
if bash deploy/ack/image-cache.sh render 2>/dev/null; then exit 1; fi
digest=$(printf '%064d' 1)
export OPENSANDBOX_K8S_BOOTSTRAP_IMAGE="registry.example/base@sha256:$digest"
bash deploy/ack/image-cache.sh render | jq -e '
 .kind=="DaemonSet" and .metadata.namespace==env.OPENSANDBOX_K8S_NAMESPACE and
 (.spec.template | .metadata.labels["opensandbox.io/cache-digest"]=="00000000000000000000000000000000" and
 .spec.automountServiceAccountToken==false and .spec.nodeSelector["opensandbox.io/runtime"]=="gvisor" and
 .spec.containers[0].image==env.OPENSANDBOX_K8S_BOOTSTRAP_IMAGE and .spec.imagePullSecrets==null)'
export OPENSANDBOX_K8S_IMAGE="registry.example/full@sha256:$digest" OPENSANDBOX_K8S_PULL_SECRET=private
bash deploy/ack/image-cache.sh render | jq -e '
 .spec.template.spec | .imagePullSecrets[0].name=="private" and .containers[0].image==env.OPENSANDBOX_K8S_IMAGE'
