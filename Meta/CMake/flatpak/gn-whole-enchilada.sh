#!/usr/bin/env bash

set -e

REV_SHORT=ed7fee0 # ed7fee04cb30b96ed40ef188acfad5417349e399
REV_NUM=2614 # git describe HEAD --match initial-commit | cut -d- -f3

env CC=gcc CXX=g++ python3 build/gen.py --no-last-commit-position --allow-warnings

cat > out/last_commit_position.h <<EOF
    #ifndef OUT_LAST_COMMIT_POSITION_H_
    #define OUT_LAST_COMMIT_POSITION_H_

    #define LAST_COMMIT_POSITION_NUM ${REV_NUM}
    #define LAST_COMMIT_POSITION "${REV_NUM} (${REV_SHORT})"

    #endif  // OUT_LAST_COMMIT_POSITION_H_
EOF

ninja -j"$(nproc)" -C out gn

install -Dm755 out/gn -t "$FLATPAK_DEST/bin"
