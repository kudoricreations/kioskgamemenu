#!/usr/bin/env bash
# Run on the development desktop from a checkout with the kiosk assets.
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
target=${1:-root@192.168.1.7}
mode=${2:-grid}
case "$mode" in
    grid|--attract-only) ;;
    *) echo "usage: $0 [target [--attract-only [attract-config]]]" >&2; exit 2 ;;
esac
cargo build --locked --release

bundle=$(mktemp -d)
trap 'rm -rf -- "$bundle"' EXIT
if [ "$mode" = "--attract-only" ]; then
    if [ "$#" -ge 3 ]; then
        cp -- "$3" "$bundle/attract-mode"
    else
        awk '
            /^\[attract_mode\]$/ { attract = 1 }
            attract && /^$/ { exit }
            attract && /^enabled = / { print "enabled = true"; next }
            attract { print }
        ' config.toml > "$bundle/attract-mode"
    fi
    # Only accept the one section that this update is supposed to replace.
    awk '
        /^\[attract_mode\][[:space:]]*($|#)/ { count++; next }
        /^[[:space:]]*\[/ || (!count && !/^[[:space:]]*(#|$)/) { bad = 1 }
        END { exit bad || count != 1 }
    ' "$bundle/attract-mode"
    : > "$bundle/artwork-files"
    install -m 0755 scripts/mame-run.sh "$bundle/mame-run.sh"
    install -m 0755 scripts/kiosk-loop.sh "$bundle/kiosk-loop.sh"
else
    files=(assets/{background.jpg,banner.png,launch.opus,music.opus,select.opus}
           platforms/{arcade,nes,ps1,snes}.png games/tekken-2/cover.png)
    for file in "${files[@]}"; do
        install -D -m 0644 "$file" "$bundle/content/$file"
    done
    for cover in assets/kiosk-covers/*.png; do
        folder=$(basename "$cover" .png)
        file="games/$folder/cover.png"
        install -D -m 0644 "$cover" "$bundle/content/$file"
        files+=("$file")
    done
    printf '%s\n' "${files[@]}" > "$bundle/artwork-files"
    sed -n '/^\[layout\]/,/^$/p' config.toml > "$bundle/layout"
fi
install -m 0755 target/release/kioskgamemenu "$bundle/kioskgamemenu"

stage=$(ssh "$target" 'mktemp -d /var/tmp/kioskgamemenu-deploy.XXXXXX')
tar -C "$bundle" -cf - . | ssh "$target" "tar -xm --no-same-owner --no-same-permissions -C '$stage'"
ssh "$target" bash -s -- "$stage" <<'REMOTE'
set -eu
stage=$1
app=/home/arcade/kioskgamemenu
cd "$app"
preamble="$stage/config-base"
if [ -f "$stage/attract-mode" ]; then
    awk '
        /^[[:space:]]*\[attract_mode\][[:space:]]*($|#)/ { attract = 1; next }
        /^[[:space:]]*\[/ { attract = 0 }
        !attract && /^[[:space:]]*$/ { blank = blank $0 "\n"; next }
        !attract { printf "%s", blank; blank = ""; print }
        END { print "" }
    ' config.toml > "$preamble"
    cat "$preamble" "$stage/attract-mode" > "$stage/config.toml"
    backup_name=attract
else
    awk '
        /^\[layout\][[:space:]]*($|#)/ { layout = 1; next }
        /^[[:space:]]*\[/ { layout = 0 }
        !layout { print }
    ' config.toml > "$preamble"
    cat "$preamble" "$stage/layout" > "$stage/config.toml"
    sed -i 's/^background_dim = 40$/background_dim = 15/' "$stage/config.toml"
    backup_name=grid
fi

chmod 0755 "$stage" "$stage/kioskgamemenu"
ldd "$stage/kioskgamemenu" | awk '/not found/ { print; bad = 1 } END { exit bad }'
install -o arcade -g arcade -m 0664 "$stage/config.toml" .config-density-new
runuser -u arcade -- "$stage/kioskgamemenu" --check --config "$app/.config-density-new"
while IFS= read -r file; do
    case "$file" in
        games/*/cover.png) test -f "${file%/*}/game.toml" ;;
        assets/*|platforms/*) ;;
        *) exit 2 ;;
    esac
    test -f "$stage/content/$file"
done < "$stage/artwork-files"

backup=$(mktemp -d "/root/kioskgamemenu-before-$backup_name.XXXXXX")
cp -a -- kioskgamemenu config.toml "$backup/"
if [ -f "$stage/kiosk-loop.sh" ] && ! cmp -s "$stage/kiosk-loop.sh" scripts/kiosk-loop.sh; then
    cp --parents -a -- scripts/kiosk-loop.sh "$backup/"
fi
if [ -f "$stage/mame-run.sh" ] && [ -f scripts/mame-run.sh ]; then
    # Update the known HP wrapper. Preserve any locally customized wrapper.
    if sed '2,/^fi$/d' "$stage/mame-run.sh" | cmp -s - scripts/mame-run.sh; then
        cp --parents -a -- scripts/mame-run.sh "$backup/"
    elif ! cmp -s "$stage/mame-run.sh" scripts/mame-run.sh; then
        echo "Keeping customized MAME wrapper. Verify that it allows graceful shutdown." >&2
    fi
fi
cp "$stage/artwork-files" "$backup/artwork-files"
while IFS= read -r file; do
    if [ -e "$file" ]; then
        cp --parents -a -- "$file" "$backup/"
    else
        printf '%s\n' "$file" >> "$backup/new-files"
    fi
done < "$stage/artwork-files"
echo "Backup: $backup"

if [ -f data/kiosk.pid ]; then
    runuser -u arcade -- scripts/kiosk-loop.sh stop
fi
if [ -f "$backup/scripts/mame-run.sh" ]; then
    install -o arcade -g arcade -m 0755 "$stage/mame-run.sh" scripts/mame-run.sh
fi
if [ -f "$backup/scripts/kiosk-loop.sh" ]; then
    install -o arcade -g arcade -m 0755 "$stage/kiosk-loop.sh" scripts/kiosk-loop.sh
fi
while IFS= read -r file; do
    install -o arcade -g arcade -m 0644 "$stage/content/$file" "$file"
    cmp "$stage/content/$file" "$file"
done < "$stage/artwork-files"
install -o arcade -g arcade -m 0755 "$stage/kioskgamemenu" .kioskgamemenu-density-new
mv -T .kioskgamemenu-density-new kioskgamemenu
mv -T .config-density-new config.toml
systemctl restart getty@tty1.service
cmp "$stage/kioskgamemenu" kioskgamemenu
rm -r -- "$stage"
REMOTE
