#!/bin/sh
# The base image starts this as the session user with a persistent home.
set -eu
cd "$HOME"
if [ ! -e copperline.toml ]; then
    cp /usr/share/copperline/copperline.toml copperline.toml
fi
exec /usr/bin/copperline --config "$HOME/copperline.toml"
