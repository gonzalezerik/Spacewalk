#!/usr/bin/env bash
# dexter-server exposes WS /ws and no documented HTTP health route, so
# health = TCP connect on the port (confirm against logs on first run).
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=dexter; PORT=8032; GPU=0
python3 -c "import socket,sys; s=socket.create_connection(('127.0.0.1', ${PORT}), timeout=5); s.close()" \
  && echo "healthy: tcp 127.0.0.1:${PORT}"
