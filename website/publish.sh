#!/bin/sh
# Proposes the website's files for https://flash-fast-ai.github.io/ as a pull
# request; it is online about a minute after somebody merges that.
# The public repository flash-fast-ai/flash-fast-ai.github.io holds only these files.
set -e
cd "$(dirname "$0")"
to=$(mktemp -d)
branch=update-$(date +%Y%m%d-%H%M%S)
git clone -q https://github.com/flash-fast-ai/flash-fast-ai.github.io "$to"
cp index.html install.sh flash.mp4 flash.jpg video.mp4 video.jpg "$to"
cd "$to"
git checkout -q -b "$branch"
git add -A
# An address that shows nobody's email.
git -c user.name=flash-fast-ai -c user.email=noreply@github.com commit -qm "${1:-Update the website}" || { echo "nothing new"; exit; }
git push -q origin "$branch:$branch"
gh pr create -R flash-fast-ai/flash-fast-ai.github.io -B main -H "$branch" -t "${1:-Update the website}" -b "Files from \`website/\` of the FLASH repository."
