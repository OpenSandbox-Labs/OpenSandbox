#!/usr/bin/env bash
# 仅在发布任务的临时检出目录中对齐版本，不改写主干历史。
set -euo pipefail
tag=${1:?expected release tag}
[[ $tag =~ ^v([0-9]+\.[0-9]+)(\.[0-9]+)?$ ]] || exit 1
version="${BASH_REMATCH[1]}${BASH_REMATCH[2]:-.0}"
sed -i -E "s/^version = \"[^\"]+\"/version = \"$version\"/" client/Cargo.toml sdk/rust/Cargo.toml sdk/python/pyproject.toml
sed -i -E "/^opensandbox-client = /s/version = \"=[^\"]+\"/version = \"=$version\"/" sdk/rust/Cargo.toml
sed -i -E "/^name = \"opensandbox-(client|sdk)\"$/ { n; s/^version = .*/version = \"$version\"/; }" client/Cargo.lock sdk/rust/Cargo.lock
(cd sdk/typescript && npm version "$version" --allow-same-version --no-git-tag-version --ignore-scripts >/dev/null)
echo "$version"
