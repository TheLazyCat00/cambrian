#!/bin/sh
# Builds the example apps and documents into examples/dist, ready to be served:
#
#   examples/build.sh
#   examples/serve.py &
#   cargo run -p shell -- localhost:8000/index.page
#
# The Go example is built only if TinyGo and wasm-tools are installed.
# EXAMPLES_URL says where the examples will be served, if not at
# http://localhost:8000: pages rendered from their apps are rendered for it.
set -eu
cd "$(dirname "$0")"
mkdir -p dist

for app in hello-rs counter-rs sketch-rs console-rs spinner-rs; do
    (cd "$app" && cargo build --release --target wasm32-wasip2)
    cp "$app/target/wasm32-wasip2/release/$(echo "$app" | tr - _).wasm" "dist/$app.wasm"
done

# The tracker: one app for each of its parts, its overview page, and the
# data its parts ask the server for.
mkdir -p dist/tracker
(cd tracker && cargo build --release --target wasm32-wasip2)
for part in board issue settings stats activity; do
    cp "tracker/target/wasm32-wasip2/release/tracker_$part.wasm" "dist/tracker/$part.wasm"
done
cp tracker/index.page tracker/data/issues.json dist/tracker/

rm -f dist/*.doc.json
cp docs/*.page dist/

# The pages that wait for apps, again with the apps sent slowly (`?slow` is
# the example server's), to leave time to see the page before they arrive.
for page in counter islands; do
    sed 's/\.wasm/.wasm?slow/' "docs/$page.page" > "dist/$page-slow.page"
done

# A long document, to show one appearing as it arrives.
{
    echo 'document 1'
    echo 'column align-items=center background=#f5f5f2 text-color=#1f2328 {'
    echo 'column gap=14 padding=48,24 width=100% max-width=680 {'
    echo '"← Back" link=index.page text-color=#2f6fb5 hover:text-color=#3b82d0'
    echo '"A long page" role=heading text-size=34 text-weight=700'
    number=1
    while [ "$number" -le 300 ]; do
        echo "\"Paragraph $number. Each paragraph is shown as soon as it has been read, so the top of the page is there while the rest is still on its way.\""
        number=$((number + 1))
    done
    echo '"The end." text-weight=700'
    echo '} }'
} > dist/long.page

# The same documents compiled to streams of changes.
for page in dist/*.page; do
    cargo run --quiet -p shell --bin browser-doc -- compile "$page" "${page}c"
done

# Pages rendered from their apps ahead of time: each shows at once, and its
# app takes it over when it has arrived.
for app in counter-rs sketch-rs; do
    cargo run --quiet -p shell --bin browser-doc -- \
        render "dist/$app.wasm" "${EXAMPLES_URL:-http://localhost:8000}/$app.pagec" "dist/$app.pagec"
done

# What shows these pages in a browser that is not Cambrian.
../web/build.sh "$PWD/dist/_cambrian" >/dev/null

if command -v tinygo >/dev/null && command -v wasm-tools >/dev/null; then
    counter-go/build.sh "$PWD/dist/counter-go.wasm"
else
    echo "skipping counter-go: needs tinygo and wasm-tools" >&2
fi

# Everything compressed, for the servers to send to whoever can read that.
cargo run --quiet --release --locked --manifest-path pack/Cargo.toml -- dist

ls -l dist
