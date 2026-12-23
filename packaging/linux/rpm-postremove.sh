#!/bin/sh
# The package lists its files but not the folders they are in.
if [ "$1" = 0 ]; then
    rmdir /usr/lib/Cadpad/worker/native /usr/lib/Cadpad/worker /usr/lib/Cadpad/mcp /usr/lib/Cadpad 2>/dev/null
fi
exit 0
