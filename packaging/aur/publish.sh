#!/usr/bin/env bash
set -euo pipefail

remote=$1
pkgbuild=$2
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
repo="$work/aur"
git clone -- "$remote" "$repo"

# Ignore package version metadata when checking for packaging changes.
recipe() {
    sed -E '/^pkgver=[[:alnum:].+_]+$/d; /^pkgrel=[0-9]+([.][0-9]+)?$/d' "$1"
}

current="$repo/PKGBUILD"
if [[ -f "$current" ]] && cmp -s <(recipe "$current") <(recipe "$pkgbuild"); then
    # Keep the published version and release when regenerating metadata.
    :
elif [[ -f "$current" ]]; then
    old_version=$(sed -En 's/^pkgver=([[:alnum:].+_]+)$/\1/p' "$current")
    old_release=$(sed -En 's/^pkgrel=([0-9]+([.][0-9]+)?)$/\1/p' "$current")
    new_version=$(sed -En 's/^pkgver=([[:alnum:].+_]+)$/\1/p' "$pkgbuild")
    if [[ -z "$old_version" || -z "$old_release" || -z "$new_version" ]]; then
        printf '%s\n' 'Cannot read the package version or release.' >&2
        exit 1
    fi
    comparison=$(vercmp "$new_version" "$old_version")
    if (( comparison < 0 )); then
        printf '%s\n' 'Generated pkgver is older than the published version. Update AUR_REF and retry.' >&2
        exit 1
    elif (( comparison == 0 )); then
        release=$((10#${old_release%%.*} + 1))
        sed "s/^pkgrel=.*/pkgrel=$release/" "$pkgbuild" > "$current"
    else
        cp -- "$pkgbuild" "$current"
    fi
else
    cp -- "$pkgbuild" "$current"
fi

(
    cd "$repo"
    makepkg --printsrcinfo > .SRCINFO
    git add -- PKGBUILD .SRCINFO
    if git diff --cached --quiet -- PKGBUILD .SRCINFO; then
        printf '%s\n' 'No AUR packaging changes to publish.'
        exit 0
    fi
    git commit -m 'Update greetd-drmgreet-git packaging'
    git push origin HEAD:refs/heads/master
)
