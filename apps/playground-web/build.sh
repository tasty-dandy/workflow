#!/usr/bin/env bash
# Construit la page statique dans target/site (ou le dossier donné).
# Nécessite la cible wasm32-unknown-unknown et wasm-bindgen-cli, à la version
# de wasm-bindgen inscrite dans Cargo.lock.
set -euo pipefail
cd "$(dirname "$0")/../.."
site="${1:-target/site}"

# Le téléchargement compte plus que la vitesse : optimisation en taille.
CARGO_PROFILE_RELEASE_OPT_LEVEL=s \
  cargo build --locked --release --target wasm32-unknown-unknown -p urban-workflow-playground-web

mkdir -p "$site"
cp -r apps/playground-web/web/. "$site/"
wasm-bindgen --target no-modules --no-typescript --remove-name-section --remove-producers-section \
  --out-dir "$site/wasm" --out-name engine \
  target/wasm32-unknown-unknown/release/urban_workflow_playground_web.wasm
echo "Page construite dans $site"
