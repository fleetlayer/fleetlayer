#!/usr/bin/env bash
# What the core uses that FoundationEssentials alone doesn't have (without it an Android app needn't ship ICU):
# builds a copy of the core with `import Foundation` swapped for `import FoundationEssentials` and lists the errors.
# Runs in the container (see docker/Dockerfile), from apps/mobile/android-core.
set -uo pipefail
copy=$(mktemp -d)
cp -r ../core/Package.swift ../core/Sources ../core/Tests "$copy/"
# Foundation also brings in the C library (pow); without it that's an import of its own.
sed -i 's/^import Foundation$/import FoundationEssentials\nimport Glibc/' "$copy"/Sources/FleetlayerCore/*.swift
# FoundationNetworking brings all of Foundation with it, for every file of the module: out too (URLRequest goes with it).
sed -i '/canImport(FoundationNetworking)/,/#endif/d' "$copy"/Sources/FleetlayerCore/API.swift
sed -i '/public func urlRequest/,/^    }$/d' "$copy"/Sources/FleetlayerCore/API.swift
cd "$copy" || exit 1
swift build --target FleetlayerCore -Xswiftc -enable-upcoming-feature -Xswiftc MemberImportVisibility 2>&1 | sed -E 's/\x1b\[[0-9;]*m//g' | grep -E '\.swift:[0-9]+:[0-9]+: error:' |
  sed -E 's|^.*/Sources/FleetlayerCore/||' | sort -u > errors.txt
echo "$(wc -l < errors.txt) errors"
cat errors.txt
