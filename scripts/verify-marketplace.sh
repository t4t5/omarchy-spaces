#!/usr/bin/env bash
# Asks the Omarchy plugin marketplace to list main as it is on GitHub, once
# its version's release is out. `just verify-marketplace` runs it.
set -euo pipefail

repo=t4t5/omarchy-spaces
marketplace=omacom/omarchy-plugin-marketplace

# The marketplace only takes the repository's HEAD, so that's what goes in.
sha=$(gh api "repos/$repo/commits/main" --jq .sha)
[[ $(git rev-parse HEAD) == "$sha" ]] || { echo "main on GitHub is at ${sha:0:7}, not at your HEAD: push or pull first" >&2; exit 1; }
name=$(git show HEAD:manifest.json | jq -r .name)
version=$(git show HEAD:manifest.json | jq -r .version)

# New installs download `space` from it, so it has to be there first.
assets=$(gh release view "v$version" --repo "$repo" --json isDraft,assets --jq 'if .isDraft then 0 else (.assets | length) end' 2>/dev/null || echo 0)
(( assets > 0 )) || { echo "v$version has no published release with downloads yet: wait for the Release workflow" >&2; exit 1; }

open=$(gh issue list --repo "$marketplace" --state open --search "Omarchy Spaces in:title" --json title,url \
  --jq '.[] | select(.title | startswith("[Verify]: Omarchy Spaces")) | .url')
[[ -z $open ]] || { echo "A request is still open: $open" >&2; exit 1; }

title="[Verify]: $name v$version"
echo "$title, at ${sha:0:7}: $(git log -1 --format=%s "$sha")"
read -rp "Open the request on $marketplace? [y/N] " answer
[[ $answer == [yY] ]] || exit 1

# What the issue form writes, which the marketplace's workflows read.
gh issue create --repo "$marketplace" --title "$title" --body-file - <<EOF
### Verification action

Verify and publish a newer upstream commit

### Plugin ID

com.t4t5.spaces

### Repository URL

https://github.com/$repo

### Target commit

$sha

### Verification acknowledgment

- [x] I understand that only the exact target commit can become a verified marketplace snapshot and that verification is not a security audit.

### Standard installation acknowledgment

- [ ] I confirm that this listed root plugin supports the standard Omarchy installation path and does not require manual setup.
EOF
echo "Leave main where it is until a maintainer labels it approved-and-verified."
