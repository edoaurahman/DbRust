#!/usr/bin/env bash
# Release DbRust: bump version, tag + push to GitHub, update the AUR source package, then
# wait for the CI release (Linux, macOS, Windows builds), update the AUR prebuilt package and the Homebrew cask.
# Usage: scripts/release.sh 0.1.1        (DRY_RUN=1 skips pushes and downloads)
# AUR checkouts default to ../dbrust-aur and ../dbrust-bin-aur; override with AUR_DIR / AUR_BIN_DIR.
set -euo pipefail

ver=${1:?usage: scripts/release.sh <version>   e.g. 0.1.1}
[[ $ver =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "version must be X.Y.Z" >&2; exit 1; }
repo=$(git -C "$(dirname "$0")/.." rev-parse --show-toplevel)
aur=${AUR_DIR:-$repo/../dbrust-aur}
aur_bin=${AUR_BIN_DIR:-$repo/../dbrust-bin-aur}
run() { if [[ -n ${DRY_RUN:-} ]]; then echo "[dry-run] $*"; else "$@"; fi; }
die() { echo "error: $*" >&2; exit 1; }

cd "$repo"
[[ $(git branch --show-current) == main ]] || die "not on main"
[[ -z $(git status --porcelain) ]] || die "working tree not clean"
! git rev-parse -q --verify "refs/tags/v$ver" >/dev/null || die "tag v$ver already exists"
[[ -f $aur/PKGBUILD ]] || die "no PKGBUILD in $aur (set AUR_DIR)"
[[ -z $(git -C "$aur" status --porcelain) ]] || die "$aur not clean"
[[ -f $aur_bin/PKGBUILD ]] || die "no PKGBUILD in $aur_bin (set AUR_BIN_DIR)"
[[ -z $(git -C "$aur_bin" status --porcelain) ]] || die "$aur_bin not clean"
command -v gh >/dev/null || die "gh (GitHub CLI) is needed to wait for the CI release"

# 1. GitHub: bump both crates (first `version =` line) + lockfile, test, tag, push.
for f in crates/app/Cargo.toml crates/core/Cargo.toml; do
  sed -i "0,/^version = \".*\"/s//version = \"$ver\"/" "$f"
done
cargo update --workspace --offline -q
sed -i "s/^## Unreleased$/## $ver — $(date +%F)/" CHANGELOG.md
cargo test -q --workspace
git commit -qam "release: v$ver"
git tag -a "v$ver" -m "DbRust $ver"
# ponytail: if the AUR step below fails, finish it by hand (tag already pushed, rerun would refuse).
run git push -q origin main "v$ver"

# 2. AUR: new pkgver, checksum of the GitHub tarball, regenerated .SRCINFO.
url="https://github.com/edoaurahman/DbRust/archive/refs/tags/v$ver.tar.gz"
if [[ -n ${DRY_RUN:-} ]]; then
  sum=SKIP
else
  sum=$(curl -fsSL --retry 5 --retry-delay 3 "$url" | sha256sum | cut -d' ' -f1)
fi
cd "$aur"
sed -i -e "s/^pkgver=.*/pkgver=$ver/" -e "s/^pkgrel=.*/pkgrel=1/" \
       -e "s/^sha256sums=.*/sha256sums=('$sum')/" PKGBUILD
makepkg --printsrcinfo > .SRCINFO
git commit -qam "Update to $ver"
run git push -q origin master

# 3. AUR prebuilt: wait for the tag's CI run to publish the release, checksum its tarball.
asset="dbrust-$ver-x86_64-linux.tar.gz"
if [[ -n ${DRY_RUN:-} ]]; then
  sum=SKIP
else
  echo "Waiting for the CI release of v$ver (Linux, macOS, Windows builds)…"
  for _ in $(seq 120); do
    gh release view "v$ver" --repo edoaurahman/DbRust --json assets -q '.assets[].name' 2>/dev/null | grep -qx "$asset" && break
    sleep 30
  done
  sum=$(curl -fsSL --retry 5 --retry-delay 3 "https://github.com/edoaurahman/DbRust/releases/download/v$ver/$asset" | sha256sum | cut -d' ' -f1) \
    || die "release asset $asset not found (check the GitHub Actions run), then update $aur_bin by hand"
fi
cd "$aur_bin"
sed -i -e "s/^pkgver=.*/pkgver=$ver/" -e "s/^pkgrel=.*/pkgrel=1/" \
       -e "s/^sha256sums=.*/sha256sums=('$sum')/" PKGBUILD
makepkg --printsrcinfo > .SRCINFO
git commit -qam "Update to $ver"
run git push -q origin master

# 4. Homebrew cask (this repo is the tap): version + checksum of the macOS zip.
cd "$repo"
zip="DbRust-$ver-macos-universal.zip"
if [[ -n ${DRY_RUN:-} ]]; then
  sum=SKIP
else
  sum=$(curl -fsSL --retry 5 --retry-delay 3 "https://github.com/edoaurahman/DbRust/releases/download/v$ver/$zip" | sha256sum | cut -d' ' -f1) \
    || die "release asset $zip not found; update Casks/dbrust.rb by hand"
fi
sed -i -e "s/^  version \".*\"/  version \"$ver\"/" -e "s/^  sha256 .*/  sha256 \"$sum\"/" Casks/dbrust.rb
git commit -qam "cask: $ver"
run git push -q origin main

echo "Released v$ver: GitHub release (Linux, macOS, Windows), AUR dbrust and dbrust-bin, Homebrew cask updated."
