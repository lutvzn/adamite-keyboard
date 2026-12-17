#!/bin/sh
# Checks, tests and builds everything in a container.
set -e
cd "$(dirname "$0")"
podman build -q -t adamite-keyboard-dev -f Containerfile.dev . >/dev/null
podman run --rm --init --security-opt label=disable -v "$PWD:/w" -w /w -v adamite-keyboard-cargo:/root/.cargo \
    adamite-keyboard-dev sh -ec '
        cargo fmt --check
        cargo clippy --all-targets -- -D warnings
        cargo clippy --all-targets --all-features -- -D warnings
        LAYOUT=/tmp/layout cargo test --all-features
        # Whether compositors would accept it.
        /usr/libexec/xkbcommon/xkbcli-compile-keymap --test --keymap /tmp/layout
        cargo build --release --all-features'
