#!/bin/sh
set -eu

usage() {
    printf '%s\n' 'Usage: scripts/install.sh [--binary PATH]' \
        'Install Cubicle, its config template, and its systemd user unit.' \
        'Pass --binary to install a trusted prebuilt Cubicle executable.'
}

fail() {
    printf 'cubicle installer: %s\n' "$*" >&2
    exit 1
}

binary=
case $# in
    0) ;;
    1)
        case "$1" in
            -h|--help) usage; exit 0 ;;
            *) usage >&2; exit 2 ;;
        esac ;;
    2)
        [ "$1" = --binary ] || { usage >&2; exit 2; }
        [ -f "$2" ] && [ -x "$2" ] || fail "not an executable file: $2"
        binary=$2 ;;
    *) usage >&2; exit 2 ;;
esac

case ${HOME:-} in
    /*) ;;
    *) fail 'HOME must be an absolute path' ;;
esac

repo=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
case ${XDG_CONFIG_HOME:-} in
    /*) config_dir=$XDG_CONFIG_HOME ;;
    *) config_dir=$HOME/.config ;;
esac
bin_dir=$HOME/.local/bin
unit_dir=$config_dir/systemd/user
config=$config_dir/cubicle/config.toml

build_stage=
bin_stage=
unit_stage=
cleanup() {
    if [ -n "$bin_stage" ]; then rm -f -- "$bin_stage"; fi
    if [ -n "$unit_stage" ]; then rm -f -- "$unit_stage"; fi
    if [ -n "$build_stage" ]; then rm -rf -- "$build_stage"; fi
}
trap cleanup 0
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

if [ -z "$binary" ]; then
    build_stage=$(mktemp -d "${TMPDIR:-/tmp}/cubicle-install.XXXXXXXX")
    CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$repo/target"} \
        cargo install --locked --path "$repo" --root "$build_stage" --bin cubicle
    binary=$build_stage/bin/cubicle
fi

install -d -- "$bin_dir" "$unit_dir"
bin_stage=$(mktemp "$bin_dir/.cubicle.XXXXXXXX")
unit_stage=$(mktemp "$unit_dir/.cubicle.service.XXXXXXXX")
install -m 0755 -- "$binary" "$bin_stage"
install -m 0644 -- "$repo/packaging/cubicle.service" "$unit_stage"

if [ ! -e "$config" ] && [ ! -L "$config" ]; then
    # Cubicle creates this file without clobbering another install's config.
    if ! "$bin_stage" init; then
        [ -e "$config" ] || [ -L "$config" ] || exit 1
    fi
fi

# Rename within each destination directory so a running shell keeps its old binary.
mv -fT -- "$bin_stage" "$bin_dir/cubicle"
bin_stage=
mv -fT -- "$unit_stage" "$unit_dir/cubicle.service"
unit_stage=

printf 'Installed %s\n' "$bin_dir/cubicle" "$unit_dir/cubicle.service"
printf '%s\n' 'For managed graphical sessions, reload the user units and enable Cubicle:' \
    '  systemctl --user daemon-reload' \
    '  systemctl --user enable --now cubicle.service'
