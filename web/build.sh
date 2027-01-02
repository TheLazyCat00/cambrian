#!/bin/sh
# Builds what shows Cambrian's documents in other browsers into a folder
# (examples/dist/_cambrian unless another is named):
#
#   web/build.sh [folder]
#
# cambrian.wasm is Cambrian's own core (crates/platform-core); cambrian.js
# and cambrian.css make HTML of its tree, and cambrian-tools.js is the
# developer tools, fetched when they are opened. See docs/other-browsers.md.
set -eu
cd "$(dirname "$0")"
out="${1:-../examples/dist/_cambrian}"
cargo build --workspace --release --target wasm32-unknown-unknown
mkdir -p "$out"
cp target/wasm32-unknown-unknown/release/cambrian_web.wasm "$out/cambrian.wasm"
cp target/wasm32-unknown-unknown/release/cambrian_unwrap.wasm "$out/cambrian-apps.wasm"
cp cambrian.js cambrian.css cambrian-tools.js cambrian-tools.css cambrian-app.js cambrian-worker.js "$out/"
# Compressed beside them, for a server to send to whoever can read that.
cargo run --quiet --release --locked --manifest-path ../examples/pack/Cargo.toml -- "$out"
ls -l "$out"
