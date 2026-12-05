#!/usr/bin/env bash
# Run on the development desktop from a checkout with the kiosk assets.
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
target=${1:-root@192.168.1.7}
cargo build --locked --release

bundle=$(mktemp -d)
trap 'rm -rf -- "$bundle"' EXIT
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
install -m 0755 target/release/kioskgamemenu "$bundle/kioskgamemenu"

stage=$(ssh "$target" 'mktemp -d /var/tmp/kioskgamemenu-grid.XXXXXX')
tar -C "$bundle" -cf - . | ssh "$target" "tar -xm --no-same-owner --no-same-permissions -C '$stage'"
ssh "$target" bash -s -- "$stage" <<'REMOTE'
set -eu
stage=$1
app=/home/arcade/kioskgamemenu
cd "$app"
preamble="$stage/config-base"
awk '
    /^\[layout\][[:space:]]*($|#)/ { layout = 1; next }
    /^[[:space:]]*\[/ { layout = 0 }
    !layout { print }
' config.toml > "$preamble"
cat "$preamble" "$stage/layout" > "$stage/config.toml"
sed -i 's/^background_dim = 40$/background_dim = 15/' "$stage/config.toml"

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

backup=$(mktemp -d /root/kioskgamemenu-before-grid.XXXXXX)
cp -a -- kioskgamemenu config.toml "$backup/"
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
