#!/usr/bin/env bash
set -euo pipefail
mkdir -p target/dist
sed 's|@bindir@|/usr/bin|g' data/dev.erencan.Raf.service.in > target/dist/dev.erencan.Raf.service
sed 's|@bindir@|/usr/bin|g' data/org.freedesktop.FileManager1.service.in > target/dist/dev.erencan.Raf.FileManager1.service
sed 's|@bindir@|/usr/bin|g' data/org.freedesktop.impl.portal.desktop.raf.service.in > target/dist/org.freedesktop.impl.portal.desktop.raf.service
sed 's|@bindir@|/usr/bin|g' data/raf.service.in > target/dist/raf.service
