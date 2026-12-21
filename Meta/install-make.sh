#!/usr/bin/env bash

set -euo pipefail

version=4.4.1
prefix="${1:-/usr/local}"
sha256=dd16fb1d67bfab79a72f5e8390735c49e3e8e70b4945a15ab1f81ddb78658fb3
directory="$(mktemp -d)"
trap 'rm -rf "${directory}"' EXIT

cd "${directory}"
curl --fail --silent --show-error --location --retry 5 --retry-all-errors \
    --output make.tar.gz "https://ftp.gnu.org/gnu/make/make-${version}.tar.gz"
echo "${sha256}  make.tar.gz" | sha256sum --check --quiet
tar -xzf make.tar.gz
cd "make-${version}"
./configure --prefix="${prefix}"
make -j2
make install
if [[ ! "${prefix}/bin/gmake" -ef "${prefix}/bin/make" ]]; then
    ln -sfT make "${prefix}/bin/gmake"
fi
