#!/usr/bin/env bash
# Starts HelixNotes Personal in development mode: Vite on http://localhost:5173 with hot reload,
# and the app built with HELIXNOTES_INSTALL_TYPE=fork, so the upstream updater stays off.
# Extra arguments are passed to `tauri dev`, e.g. `scripts/dev.sh --release`.
set -euo pipefail
cd "$(dirname "$0")/.."

if ! command -v pnpm >/dev/null 2>&1; then
  corepack enable >/dev/null 2>&1 || {
    echo "pnpm not found and 'corepack enable' failed; install pnpm or run 'sudo corepack enable'." >&2
    exit 1
  }
fi

# Install dependencies on first run, and again whenever the lockfile changed (e.g. after a pull).
if [ ! -f node_modules/.modules.yaml ] || [ pnpm-lock.yaml -nt node_modules/.modules.yaml ]; then
  pnpm install
fi

exec pnpm fork:dev "$@"
