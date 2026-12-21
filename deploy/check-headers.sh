#!/usr/bin/env bash
# Post-deploy check: the page and an API route carry COOP/COEP.
# Usage: check-headers.sh https://charts.example.com
# Behind Access, set CF_ACCESS_CLIENT_ID / CF_ACCESS_CLIENT_SECRET (service token).
set -euo pipefail
base="${1:?app URL}"
auth=()
if [[ -n "${CF_ACCESS_CLIENT_ID:-}" ]]; then
  auth=(-H "CF-Access-Client-Id: $CF_ACCESS_CLIENT_ID" -H "CF-Access-Client-Secret: $CF_ACCESS_CLIENT_SECRET")
fi
fail=0
for path in / /relay/http; do
  h=$(curl -s -o /dev/null -D - "${auth[@]}" "$base$path" | tr -d '\r' | tr 'A-Z' 'a-z')
  for want in "cross-origin-opener-policy: same-origin" "cross-origin-embedder-policy: require-corp"; do
    if ! grep -q "^$want" <<<"$h"; then echo "MISSING on $path: $want"; fail=1; fi
  done
done
[[ $fail == 0 ]] && echo "OK: isolation headers present"
exit $fail
