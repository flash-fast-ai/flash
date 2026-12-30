#!/bin/sh
# Installs FLASH and its skill for AI agents:
#
#   curl -fsSL https://flash-fast-ai.github.io/install.sh | sh
#
# Needs no administrator. Everything goes to ~/.flash, except the skill, which goes to where agents look for
# it (such as ~/.claude/skills/flash), and one line in the startup file of your shell. Run it again to update.
# To remove FLASH, delete ~/.flash, the `flash` folders with the skill, that line, and ~/.cache/flash, where
# FLASH keeps programs that it has compiled.
set -eu

main() {
    home=${FLASH_HOME:-$HOME/.flash}
    from=${FLASH_FROM:-https://github.com/flash-fast-ai/flash/releases/latest/download}
    case "$(uname -s) $(uname -m)" in
        "Darwin arm64") file=flash-macos-arm64 ;;
        "Linux x86_64") file=flash-linux-x86_64 ;;
        "Linux aarch64" | "Linux arm64") file=flash-linux-arm64 ;;
        "Darwin x86_64") fail "FLASH needs a Mac with Apple silicon (M1 or newer)." ;;
        *) fail "FLASH runs on macOS and Linux, not yet on $(uname -s) $(uname -m)." ;;
    esac

    echo "Downloading FLASH ..."
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    curl -fsSL "$from/$file.tar.gz" -o "$tmp/$file.tar.gz" || fail "The download failed: $from/$file.tar.gz"
    curl -fsSL "$from/SHA256SUMS" -o "$tmp/SHA256SUMS" || fail "The download failed: $from/SHA256SUMS"
    want=$(awk -v f="$file.tar.gz" '$2 == f { print $1 }' "$tmp/SHA256SUMS")
    if command -v sha256sum >/dev/null; then got=$(sha256sum <"$tmp/$file.tar.gz"); else got=$(shasum -a 256 <"$tmp/$file.tar.gz"); fi
    [ -n "$want" ] && [ "$want" = "${got%% *}" ] || fail "The download is damaged. Nothing was installed; please try again."
    tar -xzf "$tmp/$file.tar.gz" -C "$tmp"
    mkdir -p "$home/bin"
    # A new file, because a program that runs now cannot be overwritten.
    cp "$tmp/flash" "$home/bin/flash.new"
    chmod 755 "$home/bin/flash.new"
    mv -f "$home/bin/flash.new" "$home/bin/flash"
    flash=$home/bin/flash
    "$flash" version >/dev/null || fail "FLASH was downloaded but does not start on this computer."

    echo "Teaching your AI agents FLASH ..."
    "$flash" skill install

    add_path "$home/bin"

    echo
    if works; then
        echo "FLASH is ready. ($("$flash" version), in $flash)"
    else
        echo "FLASH is installed in $flash, but it needs one more thing: the free compiler \`clang\`."
        if [ "$(uname -s)" = Darwin ]; then
            echo "Run this, press Install in the window that opens, and wait until it is done:"
            echo "    xcode-select --install"
        else
            echo "Run this (Debian, Ubuntu), or install \`clang\` 16 or newer in the way of your system:"
            echo "    sudo apt install clang"
        fi
    fi
    echo
    echo "Next: start a new session of your AI agent and ask, for example:"
    echo "    Use FLASH to test the sign-in page at localhost:3000."
    echo "In this terminal, run this first, or open a new one:"
    echo "    export PATH=\"$home/bin:\$PATH\""
}

fail() {
    echo "$1" >&2
    exit 1
}

# On a Mac without its developer tools, `clang` is there but only opens a window that offers them.
works() {
    if [ "$(uname -s)" = Darwin ] && ! xcode-select -p >/dev/null 2>&1; then return 1; fi
    [ "$(echo 'print(6 * 7)' | "$flash" run - 2>/dev/null)" = 42 ]
}

add_path() {
    case ":$PATH:" in *":$1:"*) return ;; esac
    case "${SHELL:-}" in
        */zsh) rc=${ZDOTDIR:-$HOME}/.zshrc ;;
        */bash) if [ "$(uname -s)" = Darwin ]; then rc=$HOME/.bash_profile; else rc=$HOME/.bashrc; fi ;;
        */fish) rc=${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish ;;
        *) rc=$HOME/.profile ;;
    esac
    if [ -f "$rc" ] && grep -qF "$1" "$rc"; then return; fi
    mkdir -p "$(dirname "$rc")"
    case "$rc" in
        *.fish) line="fish_add_path \"$1\"" ;;
        *) line="export PATH=\"$1:\$PATH\"" ;;
    esac
    printf '\n# FLASH\n%s\n' "$line" >>"$rc"
}

# Only now, so that half a download does nothing.
main
