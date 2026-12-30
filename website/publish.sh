#!/bin/sh
# Puts the website online: https://zackion-ai.github.io/
# The public repository Zackion-AI/zackion-ai.github.io holds only these files.
set -e
cd "$(dirname "$0")"
to=$(mktemp -d)
git clone -q https://github.com/Zackion-AI/zackion-ai.github.io "$to"
cp index.html flash.mp4 flash.jpg video.mp4 video.jpg "$to"
touch "$to/.nojekyll"
cd "$to"
git add -A
# An address that shows nobody's email.
git -c user.name=Zackion-AI -c user.email=noreply@github.com commit -qm "${1:-Update the website}" || { echo "nothing new"; exit; }
git push -q origin HEAD:main
git log -1 --format='published %h by %an <%ae>'
