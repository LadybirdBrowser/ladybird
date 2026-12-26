#!/bin/sh
set -e

# Git and GitHub CLI
dnf install -y git gh

# Ladybird dev dependencies
dnf install -y autoconf-archive automake ccache cmake curl google-noto-sans-mono-fonts liberation-sans-fonts \
    libdrm-devel libglvnd-devel libtool libXScrnSaver-devel nasm ncurses-devel ninja-build patchelf perl-FindBin perl-IPC-Cmd perl-lib perl-Time-Piece pipewire-devel pre-commit qt6-qtbase-devel \
    qt6-qttools-devel qt6-qtwayland-devel tar unzip xcb-util-wm-devel zip zlib-ng-compat-static
