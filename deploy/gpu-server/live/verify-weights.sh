#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh
verify_weights Qwen/Qwen3.5-35B-A3B-GPTQ-Int4 qwen35-35b-a3b-gptq
