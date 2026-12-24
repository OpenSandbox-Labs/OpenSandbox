#!/usr/bin/env bash
set -euo pipefail
[[ $OPENSANDBOX_NAMESPACE =~ ^opensandbox_test_[a-f0-9]{12}$ ]]
p=$OPENSANDBOX_WORKER_MTLS
url="https://127.0.0.1:$OPENSANDBOX_WORKER_PORT/readyz"
probe(){ curl --noproxy '*' --max-time 5 --silent --fail --cacert "$p/ca.pem" "$@" "$url" >/dev/null; }
if probe; then echo "client certificate required" >&2; exit 1; fi
export E2B_API_KEY="$(cat "$OPENSANDBOX_STATE/demo.key")"
node tests/quickstart.mjs
ln -s next "$p.new"
mv -Tf "$p.new" "$p"
if probe --cert "$(dirname "$p")/first/client.pem"; then exit 1; fi
probe --cert "$p/client.pem"
node tests/quickstart.mjs
echo 'PASS worker mTLS, rejected missing and retired identities, rotated live'
