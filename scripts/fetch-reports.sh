#!/bin/sh
# The system reports Saule Linux machines have sent (system/src/send.rs),
# fetched from the private saule-reports repository into build/reports/:
# each one not already there. See docs/reports.md.
#
#   scripts/fetch-reports.sh          fetch the new ones, list them all
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
repo=lauriszz123/saule-reports
out="$here/build/reports"
mkdir -p "$out"
for branch in $(gh api --paginate "repos/$repo/branches" --jq '.[].name' | grep '^reports/'); do
    machine=$(echo "$branch" | cut -d/ -f2)
    for file in $(gh api "repos/$repo/contents?ref=$branch" --jq '.[].name'); do
        to="$out/$machine-$file"
        if [ ! -f "$to" ]; then
            gh api -H 'Accept: application/vnd.github.raw' "repos/$repo/contents/$file?ref=$branch" > "$to"
            echo "new: $to"
        fi
    done
done
ls -1 "$out"
