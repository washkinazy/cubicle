#!/bin/sh
set -eu

usage() {
    printf '%s\n' 'Usage: scripts/install.sh [--binary PATH]' \
        'Install Cubicle, its config template, bundled themes, and user integration files.' \
        'Pass --binary to install a trusted prebuilt Cubicle executable.'
}

fail() {
    printf 'cubicle installer: %s\n' "$*" >&2
    exit 1
}

geoclue_present() {
    for directory in /etc/dbus-1/system-services /run/dbus-1/system-services \
        /usr/local/share/dbus-1/system-services /usr/share/dbus-1/system-services \
        /lib/dbus-1/system-services
    do
        if [ -f "$directory/org.freedesktop.GeoClue2.service" ]; then
            return 0
        fi
    done
    return 1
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
case ${XDG_DATA_HOME:-} in
    /*) data_dir=$XDG_DATA_HOME ;;
    *) data_dir=$HOME/.local/share ;;
esac
bin_dir=$HOME/.local/bin
unit_dir=$config_dir/systemd/user
applications_dir=$data_dir/applications
desktop_name=io.github.washkinazy.cubicle.desktop

if ! geoclue_present; then
    printf '%s\n' 'cubicle installer: warning: GeoClue service was not found. Automatic Night Light location needs GeoClue.' >&2
fi

build_stage=
bin_stage=
unit_stage=
desktop_stage=
cleanup() {
    if [ -n "$bin_stage" ]; then rm -f -- "$bin_stage"; fi
    if [ -n "$unit_stage" ]; then rm -rf -- "$unit_stage"; fi
    if [ -n "$desktop_stage" ]; then rm -f -- "$desktop_stage"; fi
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

install -d -- "$bin_dir" "$unit_dir" "$applications_dir"
bin_stage=$(mktemp "$bin_dir/.cubicle.XXXXXXXX")
unit_stage=$(mktemp -d "$unit_dir/.cubicle-units.XXXXXXXX")
desktop_stage=$(mktemp "$applications_dir/.$desktop_name.XXXXXXXX")
install -m 0755 -- "$binary" "$bin_stage"
for unit in cubicle.service cubicle-backends.target cubicle-session-policy.service \
    cubicle-display-policy.service cubicle-notifications.service cubicle-clipboard.service cubicle-lock@.service; do
    install -m 0644 -- "$repo/packaging/$unit" "$unit_stage/"
done
install -m 0644 -- "$repo/packaging/$desktop_name" "$desktop_stage"

# Cubicle installs any missing configuration and themes atomically per file.
"$bin_stage" init

# Rename within each destination directory so a running shell keeps its old binary.
mv -fT -- "$bin_stage" "$bin_dir/cubicle"
bin_stage=
for staged_unit in "$unit_stage"/*; do
    unit=${staged_unit##*/}
    mv -fT -- "$staged_unit" "$unit_dir/$unit"
    printf 'Installed %s\n' "$unit_dir/$unit"
done
rmdir -- "$unit_stage"
unit_stage=
mv -fT -- "$desktop_stage" "$applications_dir/$desktop_name"
desktop_stage=

printf 'Installed %s\n' "$bin_dir/cubicle" "$applications_dir/$desktop_name"
printf '%s\n' 'For managed graphical sessions, reload the user units and enable Cubicle:' \
    '  systemctl --user daemon-reload' \
    '  systemctl --user enable --now cubicle.service'
