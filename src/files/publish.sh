# Optional server-side splice. No file name or payload is inserted into shell code.
set -f
unset CDPATH
export LC_ALL=C
umask 077
stop() { printf '%s' "$1"; exit 1; }
hash() {
    result=$(sha256sum < "$1") || return 1
    printf '%s' "${result%% *}"
}
stamp() { stat -c '%d:%i:%s:%Y:%y:%z:%u:%g:%a:%h' "$1"; }
# Unsupported commands are detected before requesting a patch.
for tool in stat head tail sha256sum cat mv rm chmod; do
    command -v "$tool" >/dev/null 2>&1 || stop U
done
[ "$(printf ab | tail -c +2 | head -c 1)" = b ] || stop U
[ "$(stat -c %s /dev/null)" = 0 ] || stop U
printf R
IFS= read -r path || stop C
read -r stem size uid gid mode mtime offset remove length expected digest || stop C
case "$path" in /*) ;; *) stop C ;; esac
case "$stem" in .reefssh-*) ;; *) stop C ;; esac
case "${stem#.reefssh-}" in ''|*[!0-9a-f]*) stop C ;; esac
[ "${#stem}" = 41 ] || stop C
case "$size$uid$gid$mode$mtime$offset$remove$length" in *[!0-9]*) stop C ;; esac
[ "$((offset + remove))" -le "$size" ] || stop C
parent=${path%/*}
cd -P "${parent:-/}" || stop D
[ "$(pwd -P)" = "${parent:-/}" ] || stop C
target=./${path##*/}
part=./$stem.part
out=./$stem.new
backup=./$stem.bak
[ -f "$target" ] && [ ! -L "$target" ] && [ -w "$target" ] || stop D
[ -f "$part" ] && [ ! -L "$part" ] || stop C
before=$(stamp "$target") || stop C
[ "$(stat -c '%s:%u:%g:%a:%Y:%h' "$target")" = "$size:$uid:$gid:$mode:$mtime:1" ] || stop C
[ "$(stat -c '%s:%a:%h' "$part")" = "$length:600:1" ] || stop C
[ "$(hash "$part")" = "$digest" ] || stop C
original=$(hash "$target") || stop E
if [ "$offset" = 0 ] && [ "$remove" = "$size" ]; then
    selected=$original
else
    selected=$(tail -c "+$((offset + 1))" "$target" | head -c "$remove" | sha256sum) || stop E
    selected=${selected%% *}
fi
[ "$selected" = "$expected" ] || stop C
[ ! -e "$out" ] && [ ! -L "$out" ] && [ ! -e "$backup" ] && [ ! -L "$backup" ] || stop C

# Build in an exclusive sibling. A short write never reaches the live file.
set -C
build() {
    trap 'rm -f "$out"' EXIT
    head -c "$offset" "$target" && cat "$part" && tail -c "+$((offset + remove + 1))" "$target"
}
build > "$out" || stop E
[ "$(stat -c %s "$out")" = "$((size - remove + length))" ] || stop E
if [ "$(stat -c '%u:%g' "$out")" != "$uid:$gid" ]; then
    chown "$uid:$gid" "$out" || stop D
fi
chmod "$mode" "$out" || stop D
[ "$(stat -c '%u:%g:%a:%h' "$out")" = "$uid:$gid:$mode:1" ] || stop D
new=$(stamp "$out") || stop E
proposed=$(hash "$out") || stop E
[ "$(stamp "$target")" = "$before" ] || stop C
printf P
IFS= read -r answer && [ "$answer" = commit ] || stop C
[ "$(stamp "$target")" = "$before" ] && [ "$(stamp "$out")" = "$new" ] || stop C
# Link instead of moving the old path away. Keep the old inode through
# confirmation so that a late write to an open descriptor is detectable.
if ln "$target" "$backup" 2>/dev/null; then
    ready=X
    linked=$(stamp "$backup") || stop C
    [ "$(hash "$backup")" = "$original" ] && [ "$(stamp "$target")" = "$linked" ] &&
        [ "$target" -ef "$backup" ] || stop C
else
    # No hard links on this filesystem. A verified private copy still
    # protects the original through a disconnect.
    cat "$target" > "$backup" || stop E
    ready=K
    [ "$(hash "$backup")" = "$original" ] && [ "$(stamp "$target")" = "$before" ] || stop C
fi
[ ! -L "$target" ] && [ "$(stamp "$out")" = "$new" ] || stop C
mv -f "$out" "$target" || stop E
trap - EXIT
saved=$(stamp "$target") || stop C
old=$(stamp "$backup") || stop C
[ "$(hash "$backup")" = "$original" ] && [ "$(hash "$target")" = "$proposed" ] || stop C
printf '%s' "$ready"
IFS= read -r answer && [ "$answer" = finish ] || stop C
[ "$(stamp "$target")" = "$saved" ] && [ "$(stamp "$backup")" = "$old" ] || stop C
rm -f "$backup" || stop E
printf S
