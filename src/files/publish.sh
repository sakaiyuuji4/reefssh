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
# Gather the metadata once per snapshot. Exchange changes only the last
# field (ctime), which is excluded when comparing across the exchange.
stamp() { stat -c '%s:%u:%g:%a:%Y:%h|%d:%i:%y|%z' "$1"; }
# Unsupported commands are detected before requesting a patch.
for tool in stat head tail sha256sum cat rm chmod sleep; do
    command -v "$tool" >/dev/null 2>&1 || stop U
done
[ "$(printf ab | tail -c +2 | head -c 1)" = b ] || stop U
[ "$(stat -c %s /dev/null)" = 0 ] || stop U
case $(mv --help 2>/dev/null) in
    *--exchange*) exchange() { mv -T --exchange --no-copy "$1" "$2"; } ;;
    *)
        # Older coreutils: use the local Linux syscall number if available.
        perl -e '@INC = grep m{^/}, @INC; require "syscall.ph"; exit !($^O eq "linux" && defined &SYS_renameat2)' 2>/dev/null || stop U
        exchange() {
            perl -e '@INC = grep m{^/}, @INC; require "syscall.ph"; exit(syscall(&SYS_renameat2,-100,$ARGV[0],-100,$ARGV[1],2) != 0)' "$1" "$2"
        } ;;
esac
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
backup=./$stem.bak
clean=
cleanup() {
    kill "$pulse" 2>/dev/null || :
    if [ "$clean" = yes ]; then rm -f "$backup"; fi
}
# Keep the SSH stream active during local disk work. The sleeper inherits
# neither the control channel's input nor its output.
(while sleep 3 >/dev/null; do printf . || break; done) </dev/null 2>/dev/null &
pulse=$!
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
[ -f "$target" ] && [ ! -L "$target" ] && [ -w "$target" ] || stop D
[ -f "$part" ] && [ ! -L "$part" ] || stop C
before=$(stamp "$target") || stop C
[ "${before%%|*}" = "$size:$uid:$gid:$mode:$mtime:1" ] || stop C
[ "$(stat -c '%s:%a:%h' "$part")" = "$length:600:1" ] || stop C
patch=$(stamp "$part") || stop C
original=$(hash "$target") || stop E
if [ "$offset" = 0 ] && [ "$remove" = "$size" ]; then
    selected=$original
else
    [ "$(hash "$part")" = "$digest" ] || stop C
    selected=$(tail -c "+$((offset + 1))" "$target" | head -c "$remove" | sha256sum) || stop E
    selected=${selected%% *}
fi
[ "$selected" = "$expected" ] || stop C
[ ! -e "$backup" ] && [ ! -L "$backup" ] || stop C

# Build in an exclusive sibling. A short write never reaches the live file.
set -C
build() {
    clean=yes
    head -c "$offset" "$target" && cat "$part" && tail -c "+$((offset + remove + 1))" "$target"
}
build > "$backup" || stop E
[ "$(stamp "$part")" = "$patch" ] || stop C
[ "$(stat -c %s "$backup")" = "$((size - remove + length))" ] || stop E
if [ "$(stat -c '%u:%g' "$backup")" != "$uid:$gid" ]; then
    chown "$uid:$gid" "$backup" || stop D
fi
chmod "$mode" "$backup" || stop D
[ "$(stat -c '%u:%g:%a:%h' "$backup")" = "$uid:$gid:$mode:1" ] || stop D
new=$(stamp "$backup") || stop E
proposed=$(hash "$backup") || stop E
if [ "$offset" = 0 ] && [ "$remove" = "$size" ]; then
    [ "$proposed" = "$digest" ] || stop C
fi
[ "$(stamp "$target")" = "$before" ] || stop C
printf P
IFS= read -r answer && [ "$answer" = commit ] || stop C
[ "$(stamp "$target")" = "$before" ] && [ "$(stamp "$backup")" = "$new" ] || stop C
# The path at .bak may belong to another writer from this point on.
clean=
if ! exchange "$backup" "$target"; then
    if [ "$(stamp "$backup")" = "$new" ] && [ "$(stamp "$target")" = "$before" ]; then
        clean=yes
        stop U
    fi
    stop C
fi
[ -f "$target" ] && [ ! -L "$target" ] && [ -f "$backup" ] && [ ! -L "$backup" ] || stop C
saved=$(stamp "$target") || stop C
old=$(stamp "$backup") || stop C
[ "${saved%|*}" = "${new%|*}" ] && [ "${old%|*}" = "${before%|*}" ] || stop C
[ "$(hash "$backup")" = "$original" ] && [ "$(hash "$target")" = "$proposed" ] || stop C
printf X
IFS= read -r answer && [ "$answer" = finish ] || stop C
[ "$(stamp "$target")" = "$saved" ] && [ "$(stamp "$backup")" = "$old" ] || stop C
rm -f "$backup" || stop E
printf S
