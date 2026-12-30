#!/bin/sh
# Proposes the website's files for https://zackion-ai.github.io/ as a pull
# request; it is online about a minute after somebody merges that.
# The public repository Zackion-AI/zackion-ai.github.io holds only these files.
set -e
cd "$(dirname "$0")"
to=$(mktemp -d)
branch=update-$(date +%Y%m%d-%H%M%S)
git clone -q https://github.com/Zackion-AI/zackion-ai.github.io "$to"
cp index.html flash.mp4 flash.jpg video.mp4 video.jpg "$to"
cd "$to"
git checkout -q -b "$branch"
git add -A
# An address that shows nobody's email.
git -c user.name=Zackion-AI -c user.email=noreply@github.com commit -qm "${1:-Update the website}" || { echo "nothing new"; exit; }
git push -q origin "$branch:$branch"
gh pr create -R Zackion-AI/zackion-ai.github.io -B main -H "$branch" -t "${1:-Update the website}" -b "Files from \`website/\` of the FLASH repository."
