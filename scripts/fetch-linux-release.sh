#!/usr/bin/env bash
# Download the four published Linux packages from the latest trusted release.
set -euo pipefail

repo=anabelle2001/meshmux
out=${1:?usage: fetch-linux-release.sh OUTPUT_DIR [RELEASE_RUN_ID]}
run_id=${2:-}

release=$(gh api "repos/$repo/releases/latest")
tag=$(jq -er 'select(.draft == false and .prerelease == false) | .tag_name' <<<"$release")
if [[ ! "$tag" =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
    echo "Latest release is not a stable vMAJOR.MINOR.PATCH tag: $tag" >&2
    exit 1
fi

tag_sha=$(gh api "repos/$repo/commits/$tag" --jq .sha)
if [[ -n "$run_id" ]]; then
    [[ "$run_id" =~ ^[0-9]+$ ]]
    runs=$(gh api "repos/$repo/actions/runs/$run_id" --jq '[.]')
else
    runs=$(gh api --method GET "repos/$repo/actions/workflows/release.yml/runs" \
        -f branch="$tag" -f event=push -f status=success --jq .workflow_runs)
fi

# Old successful runs can arrive late or be rerun. Never republish their tag.
if [[ -n "$run_id" && "$(jq -er '.[0].head_branch' <<<"$runs")" != "$tag" ]]; then
    echo "Release run $run_id is not for the latest stable tag $tag; skipping." >&2
    exit 0
fi

jq -e --arg repo "$repo" --arg tag "$tag" --arg sha "$tag_sha" '
    any(.[]; .path == ".github/workflows/release.yml" and .event == "push"
        and .status == "completed" and .conclusion == "success"
        and .repository.full_name == $repo and .head_repository.full_name == $repo
        and .head_branch == $tag and .head_sha == $sha)
' <<<"$runs" >/dev/null || {
    echo "No successful upstream tag-push Release run for $tag at $tag_sha." >&2
    exit 1
}
merge_base=$(gh api "repos/$repo/compare/$tag_sha...main" --jq .merge_base_commit.sha)
if [[ "$merge_base" != "$tag_sha" ]]; then
    echo "Release commit for $tag is not on main." >&2
    exit 1
fi

version=${tag#v}
packages=(
    "meshmux_${version}-1_amd64.deb"
    "meshmux-gtk_${version}-1_all.deb"
    "meshmux-${version}-1.x86_64.rpm"
    "meshmux-gtk-${version}-1.noarch.rpm"
)
mkdir "$out"
for package in "${packages[@]}"; do
    digest=$(jq -er --arg name "$package" '
        .assets[] | select(.name == $name and .state == "uploaded")
        | .digest | select(test("^sha256:[a-f0-9]{64}$")) | ltrimstr("sha256:")
    ' <<<"$release")
    gh release download "$tag" --repo "$repo" --pattern "$package" --dir "$out"
    (cd "$out" && printf '%s  %s\n' "$digest" "$package" | sha256sum --check --status)
done
printf '%s\n' "$tag"
