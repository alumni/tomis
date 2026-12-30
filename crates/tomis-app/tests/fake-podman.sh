#!/bin/sh
# Stands in for Podman where it has machines. Keeps the state of a machine
# called "work" next to itself, and notes down every command that changes it.
here=$(dirname "$0")
case "$1 $2" in
"machine list")
    work=
    if [ -e "$here/work" ]; then
        work=',{"Name":"work","Running":'$(cat "$here/work")',"VMType":"applehv","CPUs":4,
            "Memory":"4294967296","DiskSize":"107374182400"}'
    fi
    echo '[{"Name":"podman-machine-default","Default":true,"Running":true,"VMType":"applehv",
        "CPUs":5,"Memory":"2147483648","DiskSize":"107374182400"}'"$work]"
    ;;
"machine inspect") echo "[]" ;;
"machine init")
    echo "$*" >>"$here/commands"
    echo "Looking up Podman Machine image at quay.io/podman/machine-os:6.2 to create VM"
    sleep 1
    echo "Machine init complete" >&2
    echo false >"$here/work"
    ;;
"machine start" | "machine stop")
    echo "$*" >>"$here/commands"
    [ "$2" = start ] && echo true >"$here/work" || echo false >"$here/work"
    echo "Machine \"$3\": $2 successful"
    ;;
"machine rm")
    echo "$*" >>"$here/commands"
    rm "$here/work"
    ;;
*) exit 1 ;;
esac
