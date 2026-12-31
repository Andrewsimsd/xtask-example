#!/bin/sh
set -eu
exec sh "$(dirname -- "$0")/convert.sh" nextest "$@"
