#!/bin/bash
# Explicit opt-in: offline real-source validation with separate state and artifacts.
set -euo pipefail
: "${FAMILY_ARCHIVE_TEST_ROOT:?Set the source root containing main, secondary, and empty directories}"
: "${FAMILY_ARCHIVE_TEST_OUTPUT:?Set an artifact directory outside the source root}"
export FAMILY_ARCHIVE_TEST_SECONDS="${FAMILY_ARCHIVE_TEST_SECONDS:-3600}"
export GEOAPIFY_API_KEY=''
cd "$(dirname "$0")/.."
"${CARGO:-cargo}" test --release --test integration_metadata real_sources_offline_validation -- --ignored --nocapture
