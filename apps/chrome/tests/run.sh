#!/usr/bin/env bash
# Builds the extension and runs tests/e2e.mjs in Playwright's Docker image (Chromium, Xvfb, Node), with the Playwright
# MCP version Fleetlayer's browser guide pins. Screenshots land in apps/chrome/test-results/, which the Screenshots
# workflow sends to VisualCI as chrome/*. With a built fleetlayer-dashboard (FLEETLAYER_DASHBOARD, default
# target/debug/fleetlayer-dashboard when it's there), its frozen demo runs beside it and the side panel is checked too.
#   apps/chrome/tests/run.sh            on a machine with Docker (a build server, never a laptop or the agents VM)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
image=mcr.microsoft.com/playwright:v1.65.2-noble
mcp_version=0.0.86

cd "$here"
[ -d node_modules ] || npm ci --no-audit --no-fund
npm run build >/dev/null
rm -rf test-results && mkdir -p test-results

dashboard_bin=${FLEETLAYER_DASHBOARD:-$here/../../target/debug/fleetlayer-dashboard}
dashboard_url=""
if [ -x "$dashboard_bin" ]; then
  port=7791
  "$dashboard_bin" demo --frozen --listen "127.0.0.1:$port" >test-results/dashboard.log 2>&1 &
  dashboard_pid=$!
  trap 'kill "$dashboard_pid" 2>/dev/null || true' EXIT
  dashboard_url="http://127.0.0.1:$port"
  for _ in $(seq 50); do curl -fsS "$dashboard_url/healthz" >/dev/null 2>&1 && break; sleep 0.2; done
else
  echo "run.sh: no fleetlayer-dashboard at $dashboard_bin: the side panel isn't checked" >&2
fi

docker run --rm --init --ipc=host --network host \
  -v "$here/dist:/ext:ro" -v "$here/tests:/tests:ro" -v "$here/test-results:/shots" \
  -e EXT_DIR=/ext -e SHOTS_DIR=/shots -e DASHBOARD_URL="$dashboard_url" -e TEST_DEPS=/tmp/deps/node_modules -e DISPLAY=:99 \
  --user "$(id -u):$(id -g)" -e HOME=/tmp -e npm_config_cache=/tmp/npm \
  "$image" bash -c "
    set -e
    Xvfb :99 -screen 0 1280x900x24 >/dev/null 2>&1 &
    mkdir -p /tmp/deps && cd /tmp/deps
    npm init -y >/dev/null
    npm install --no-audit --no-fund --silent playwright@1.65.2 @playwright/mcp@$mcp_version ws@8.18.3
    node /tests/e2e.mjs
  "
