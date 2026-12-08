#!/usr/bin/env bash
# Release DbRust: bump version, tag + push to GitHub, then update the AUR package.
# Usage: scripts/release.sh 0.1.1        (DRY_RUN=1 skips pushes and the checksum download)
# AUR checkout defaults to ../dbrust-aur next to this repo; override with AUR_DIR.
set -euo pipefail

ver=${1:?usage: scripts/release.sh <version>   e.g. 0.1.1}
[[ $ver =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "version must be X.Y.Z" >&2; exit 1; }
repo=$(git -C "$(dirname "$0")/.." rev-parse --show-toplevel)
aur=${AUR_DIR:-$repo/../dbrust-aur}
run() { if [[ -n ${DRY_RUN:-} ]]; then echo "[dry-run] $*"; else "$@"; fi; }
die() { echo "error: $*" >&2; exit 1; }

cd "$repo"
[[ $(git branch --show-current) == main ]] || die "not on main"
[[ -z $(git status --porcelain) ]] || die "working tree not clean"
! git rev-parse -q --verify "refs/tags/v$ver" >/dev/null || die "tag v$ver already exists"
[[ -f $aur/PKGBUILD ]] || die "no PKGBUILD in $aur (set AUR_DIR)"
[[ -z $(git -C "$aur" status --porcelain) ]] || die "$aur not clean"

# 1. GitHub: bump both crates (first `version =` line) + lockfile, test, tag, push.
for f in crates/app/Cargo.toml crates/core/Cargo.toml; do
  sed -i "0,/^version = \".*\"/s//version = \"$ver\"/" "$f"
done
cargo update --workspace --offline -q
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

echo "Released v$ver: GitHub tag pushed, AUR updated (yay -Syu picks it up)."
