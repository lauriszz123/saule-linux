#!/usr/bin/env bash
# mkskel.sh DOTFILES OUT FONTS_CACHE
#
# The settings a person's home starts with: a dotfiles folder laid out as
# DOTFILES/zsh, nvim, tmux, starship and git (with its history, so that it
# can be pulled), put in OUT under the folder's own name, and linked from
# where each is used, as that folder's install.sh links them; and the
# terminal's font, FiraCode Nerd Font Mono, which the prompt and Neovim
# draw icons with. Init copies OUT into the person's home where nothing
# is yet (init/src/software.rs); the stick and an update carry it as
# disk/<version>/share/skel.
#
# The links are relative, so they hold wherever the home is, and are
# listed in OUT's sibling skel-links for init to make. The font is
# fetched once, into FONTS_CACHE. Without DOTFILES only the font is put.

set -euo pipefail

dotfiles=${1:?usage: mkskel.sh DOTFILES OUT FONTS_CACHE}
out=${2:?}
cache=${3:?}

mkdir -p "$out/.local/share/fonts/FiraCode"

if [ -d "$dotfiles" ]; then
    name=$(basename "$dotfiles")
    mkdir -p "$out/$name"
    tar -C "$dotfiles" --exclude=node_modules -cf - . | tar -C "$out/$name" -xf -
    # As committed: changes the build machine made to its own copy (an
    # installer adding a line that names its home) are not a new home's,
    # and a home's copy that pulls has none of its own to keep.
    if [ -d "$out/$name/.git" ]; then
        git -C "$out/$name" checkout -q -- .
    fi

    # The links are not made here but listed, beside OUT, a line each: the
    # archive an update carries them in has files and folders only.
    links=$(dirname "$out")/skel-links
    : > "$links"
    link() {
        # link FROM TO: TO, in the home, a link to FROM in the folder.
        [ -e "$out/$name/$1" ] || return 0
        local up=""
        if [ "$(dirname "$2")" != . ]; then
            up=$(dirname "$2" | sed -e 's#[^/][^/]*#..#g')
        fi
        printf '%s\t%s\n' "$2" "${up:+$up/}$name/$1" >> "$links"
    }
    link zsh/zshrc              .zshrc
    link zsh/zprofile           .zprofile
    link git/gitconfig          .gitconfig
    link tmux/tmux.conf         .config/tmux/tmux.conf
    link starship/starship.toml .config/starship.toml
    link nvim                   .config/nvim
else
    echo "mkskel.sh: no $dotfiles: the home starts with the font alone"
fi

font=FiraCodeNerdFontMono-Regular.ttf
if [ ! -f "$cache/$font" ]; then
    mkdir -p "$cache"
    url=https://github.com/ryanoasis/nerd-fonts/releases/latest/download/FiraCode.zip
    echo "mkskel.sh: fetching $url"
    curl -fsSL -o "$cache/FiraCode.zip" "$url"
    (cd "$cache" && unzip -oq FiraCode.zip "$font" FiraCodeNerdFontMono-Bold.ttf LICENSE)
fi
cp "$cache"/FiraCodeNerdFontMono-*.ttf "$out/.local/share/fonts/FiraCode/"
if [ -f "$cache/LICENSE" ]; then
    cp "$cache/LICENSE" "$out/.local/share/fonts/FiraCode/LICENSE"
fi

echo "skel: $out ($(du -sh "$out" | cut -f1))"
