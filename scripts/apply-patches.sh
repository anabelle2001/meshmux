#!/usr/bin/env bash
# Applies patches/<submodule>/*.patch to the working copies of vendor/<submodule>.
# Idempotent: a patch that is already applied is skipped. Nothing is committed
# in the submodules; `scripts/apply-patches.sh --revert` takes the patches out.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mode=apply
case "${1:-}" in
	"") ;;
	--revert) mode=revert ;;
	*) echo "usage: $0 [--revert]" >&2; exit 2 ;;
esac

shopt -s nullglob
for dir in "$root"/patches/*/; do
	name="$(basename "$dir")"
	repo="$root/vendor/$name"
	if [ ! -e "$repo/.git" ]; then
		echo "error: $repo is not checked out (git submodule update --init)" >&2
		exit 1
	fi
	patches=("$dir"*.patch)
	if [ "$mode" = revert ]; then
		# Newest first.
		for ((i = ${#patches[@]} - 1; i >= 0; i--)); do
			p="${patches[$i]}"
			if git -C "$repo" apply --reverse --check "$p" 2>/dev/null; then
				git -C "$repo" apply --reverse "$p"
				echo "reverted  $name/$(basename "$p")"
			else
				echo "not applied  $name/$(basename "$p")"
			fi
		done
		continue
	fi
	for p in "${patches[@]}"; do
		if git -C "$repo" apply --reverse --check "$p" 2>/dev/null; then
			echo "already applied  $name/$(basename "$p")"
		elif git -C "$repo" apply --check "$p" 2>/dev/null; then
			git -C "$repo" apply "$p"
			echo "applied  $name/$(basename "$p")"
		else
			echo "error: $name/$(basename "$p") neither applies nor is applied; is vendor/$name at the pinned commit?" >&2
			git -C "$repo" apply --check "$p" || true
			exit 1
		fi
	done
done
