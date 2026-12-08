#!/usr/bin/env bash
# Builds the extension and runs tests/e2e.mjs in Playwright's Docker image (Chromium, Xvfb, Node), with the Playwright
# MCP version Fleetlayer's browser guide pins. Screenshots land in apps/chrome/test-results/.
#   apps/chrome/tests/run.sh            on a machine with Docker (a build server, never a laptop or the agents VM)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
image=mcr.microsoft.com/playwright:v1.65.2-noble
mcp_version=0.0.86

cd "$here"
[ -d node_modules ] || npm ci --no-audit --no-fund
npm run build >/dev/null
rm -rf test-results && mkdir -p test-results

docker run --rm --init --ipc=host \
  -v "$here/dist:/ext:ro" -v "$here/tests:/tests:ro" -v "$here/test-results:/shots" \
  -e EXT_DIR=/ext -e SHOTS_DIR=/shots -e TEST_DEPS=/tmp/deps/node_modules -e DISPLAY=:99 \
  --user "$(id -u):$(id -g)" -e HOME=/tmp -e npm_config_cache=/tmp/npm \
  "$image" bash -c "
    set -e
    Xvfb :99 -screen 0 1280x900x24 >/dev/null 2>&1 &
    mkdir -p /tmp/deps && cd /tmp/deps
    npm init -y >/dev/null
    npm install --no-audit --no-fund --silent playwright@1.65.2 @playwright/mcp@$mcp_version
    node /tests/e2e.mjs
  "
