#!/bin/sh
# Run with sh tests/safe_save_test.sh. Exercise the actual helper over stdin/stdout.
set -eu
umask 077
root=$(CDPATH='' cd -P "$(dirname "$0")/.." && pwd -P)
helper=$root/src/files/publish.sh
work=$(mktemp -d "$root/.safe-save-test.XXXXXXXX")
cleanup() {
    cd "$root" || return
    case "$work" in
        "$root"/.safe-save-test.????????) rm -rf -- "$work" ;;
    esac
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
stem=.reefssh-0123456789abcdef0123456789abcdef

fail() {
    printf 'FAIL %s: %s\n' "$name" "$*" >&2
    exit 1
}

sha() {
    result=$(sha256sum < "$1")
    printf '%s' "${result%% *}"
}

# Keep binary bytes out of shell variables. Build the expected output from
# independent fragments so an off-by-one in either splice boundary is visible.
prepare() {
    name=$1
    mkdir "$work/$name"
    cd "$work/$name"
    target="$PWD/- 测试 file's \$(touch INJECTED); [x].conf"
    part=$PWD/$stem.part
    backup=$PWD/$stem.bak
    printf '%b' "$2" > prefix
    printf '%b' "$3" > selected
    printf '%b' "$4" > suffix
    printf '%b' "$5" > "$part"
    cat prefix selected suffix > "$target"
    cat prefix "$part" suffix > expected
    chmod 640 "$target"
    chmod 600 "$part"
    cp -p "$target" original
    attributes=$(stat -c '%u %g %a' "$target")
    inode=$(stat -c '%d:%i' "$target")
    spec="$stem $(stat -c %s "$target") $attributes $(stat -c %Y "$target")"
    spec="$spec $(stat -c %s prefix) $(stat -c %s selected) $(stat -c %s "$part")"
    spec="$spec $(sha selected) $(sha "$part")"
}

# A regular file also works on Git Bash, which lacks Unix FIFOs. The helper
# emits single characters without newlines, plus optional heartbeat dots.
await_reply() {
    attempts=0
    while [ "$attempts" -lt 200 ]; do
        seen=$(tr -d . < replies)
        case "$1" in
            "$seen") return ;;
            "$seen"*) sleep 0.05 ;;
            *) fail "expected $1, got $seen" ;;
        esac
        attempts=$((attempts + 1))
    done
    fail "timed out waiting for $1, got $seen"
}

client() {
    await_reply R
    printf '%s\n%s\n' "$target" "$spec"
    [ "$action" != reject ] || return 0
    await_reply RP
    cmp original "$target" || fail "published before commit"
    [ ! -e "$backup" ] || fail "backup created before commit"
    case "$action" in
        drop_commit) return 0 ;;
        race_commit)
            # Replace the inode while preserving size, mode and mtime.
            cp -p original contender
            printf 'xyz' > contender
            touch -r original contender
            mv -f contender "$target"
            ;;
    esac
    printf 'commit\n'
    [ "$action" != race_commit ] || return 0
    if [ "$name" = no_link ]; then await_reply RPK; else await_reply RPX; fi
    cmp expected "$target" || fail "incorrect published bytes"
    cmp original "$backup" || fail "missing original at X"
    if [ "$name" = no_link ]; then
        [ "$(stat -c '%d:%i' "$backup")" != "$inode" ] || fail "expected a private backup"
    else
        [ "$(stat -c '%d:%i' "$backup")" = "$inode" ] || fail "wrong backup inode"
    fi
    case "$action" in
        drop_finish) return 0 ;;
        race_finish) printf 'xyz' > "$target" ;;
    esac
    printf 'finish\n'
}

run() {
    action=$1
    : > replies
    # A pipeline's exit status alone cannot report a failed client assertion.
    (client; : > sent) | (sh "$helper" || :) > replies
    [ -f sent ] || fail "client stopped early"
    tr -d . < replies > actual
    printf '%s' "$2" > wanted
    cmp wanted actual || fail "expected $2, got $(cat actual)"
    [ ! -e INJECTED ] || fail "filename evaluated as a shell command"
    [ -f "$part" ] || fail "helper removed client upload"
    [ ! -e "$stem.new" ] || fail "left temporary output behind"
    case "$action" in
        race_commit|race_finish) printf 'xyz' | cmp - "$target" || fail "lost concurrent edit" ;;
        reject|drop_commit) cmp original "$target" || fail "changed original" ;;
        *) cmp expected "$target" || fail "wrong final bytes" ;;
    esac
    case "$action" in
        drop_finish|race_finish) cmp original "$backup" || fail "lost recovery copy" ;;
        *) [ ! -e "$backup" ] || fail "unexpected recovery copy" ;;
    esac
    [ "$(stat -c '%u %g %a' "$target")" = "$attributes" ] || fail "changed owner or mode"
    printf 'ok %s\n' "$name"
}

prepare splice 'head\r\n' old '\r\ntail' 'replacement\n'
run save RPXS
prepare empty '' '' '' 'first line\n'
run save RPXS
prepare truncate '' old '' ''
run save RPXS
prepare append 'no newline' '' '' '\n'
run save RPXS
prepare boundary "$(printf '%065535d' 0)" 'x\000y' '\000tail\n' 'A\000B'
run save RPXS

prepare corrupt_upload '' old '' new
printf 'NEW' > "$part"
run reject RC
prepare stale_selection '' old '' new
printf 'xyz' > "$target"
touch -r original "$target"
cp -p "$target" original
run reject RC

prepare disconnect_before_commit '' old '' new
run drop_commit RPC
prepare replace_before_commit '' old '' new
run race_commit RPC
prepare disconnect_before_finish '' old '' new
run drop_finish RPXC
prepare change_before_finish '' old '' new
run race_finish RPXC

prepare no_link 'first\n' old '\nlast' '新的内容'
printf '#!/bin/sh\nexit 1\n' > ln
chmod 700 ln
PATH="$PWD:$PATH" run save RPKS
