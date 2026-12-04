#!/bin/sh
# Compare the two local replay example paths without printing their contents.
[ "$#" -eq 2 ] || exit 2

if [ -e "$1" ] || [ -L "$1" ] || [ -e "$2" ] || [ -L "$2" ]; then
    [ -f "$1" ] && [ ! -L "$1" ] &&
        [ -f "$2" ] && [ ! -L "$2" ] &&
        cmp -s -- "$1" "$2"
    exit $?
fi
