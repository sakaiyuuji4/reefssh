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

# Exercise the native helper as-is where possible. Intercept only the exact
# exchange boundary for race injection or a filesystem refusing the syscall.
real_mv=$(command -v mv)
real_sha=$(command -v sha256sum)
case $("$real_mv" --help 2>/dev/null) in
    *--exchange*) backend=mv ;;
    *)
        if perl -e 'require "syscall.ph"; exit !($^O eq "linux" && defined &SYS_renameat2)' 2>/dev/null; then
            backend=perl
        else
            backend=simulated
        fi ;;
esac
export real_mv real_sha backend
printf 'exchange backend: %s\n' "$backend"
mkdir "$work/shim" "$work/none" "$work/slow" "$work/tamper"
cat > "$work/shim/mv" <<'EOF'
#!/bin/sh
set -eu
if [ "$1" = --help ]; then printf '%s\n' '--exchange'; exit 0; fi
[ "$#" = 5 ] && [ "$1 $2 $3" = '-T --exchange --no-copy' ] || exit 2
case "$action" in
    race_exchange) "$real_mv" -f contender "$5" ;;
    refused) exit 1 ;;
esac
case "$backend" in
    mv) exec "$real_mv" "$@" ;;
    perl) exec perl -e 'require "syscall.ph"; exit(syscall(&SYS_renameat2,-100,$ARGV[0],-100,$ARGV[1],2) != 0)' "$4" "$5" ;;
    simulated)
        # Test-only protocol simulation for hosts without an exchange primitive.
        "$real_mv" "$4" staged
        "$real_mv" "$5" "$4"
        "$real_mv" staged "$5" ;;
esac
EOF
printf '#!/bin/sh\nexit 1\n' > "$work/none/mv"
cp "$work/none/mv" "$work/none/perl"
cat > "$work/slow/sha256sum" <<'EOF'
#!/bin/sh
if [ ! -f delayed ]; then : > delayed; sleep 4; fi
exec "$real_sha" "$@"
EOF
chmod 700 "$work/shim/mv" "$work/none/mv" "$work/none/perl" "$work/slow/sha256sum"
cat > "$work/tamper/cat" <<'EOF'
#!/bin/sh
set -eu
printf 'xyz' > changed
"$real_mv" -f changed "$1"
exec /bin/cat "$1"
EOF
chmod 700 "$work/tamper/cat"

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
    [ "$action" != unavailable ] || return 0
    await_reply R
    printf '%s\n%s\n' "$target" "$spec"
    case "$action" in reject|tamper) return 0 ;; esac
    await_reply RP
    cmp original "$target" || fail "published before commit"
    cmp expected "$backup" || fail "missing staged contents before commit"
    staged_inode=$(stat -c '%d:%i' "$backup")
    [ "$staged_inode" != "$inode" ] || fail "staging aliases the original"
    case "$action" in
        drop_commit) return 0 ;;
        race_commit|race_exchange)
            # Replace the inode while preserving size, mode and mtime.
            cp -p original contender
            printf 'xyz' > contender
            touch -r original contender
            [ "$(stat -c '%s:%a:%y' contender)" = "$(stat -c '%s:%a:%y' "$target")" ] ||
                fail "contender metadata differs"
            stat -c '%d:%i' contender > contender.id
            [ "$(cat contender.id)" != "$inode" ] || fail "contender aliases original"
            if [ "$action" = race_commit ]; then mv -f contender "$target"; fi
            ;;
    esac
    printf 'commit\n'
    case "$action" in race_commit|race_exchange|refused) return 0 ;; esac
    await_reply RPX
    cmp expected "$target" || fail "incorrect published bytes"
    cmp original "$backup" || fail "missing original at X"
    [ "$(stat -c '%d:%i' "$target")" = "$staged_inode" ] || fail "wrong published inode"
    [ "$(stat -c '%d:%i' "$backup")" = "$inode" ] || fail "wrong backup inode"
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
    (client; : > sent) | (
        export action
        case "$action" in
            unavailable) PATH="$work/none:$PATH" ;;
            race_exchange|refused) PATH="$work/shim:$PATH" ;;
            *) if [ "$backend" = simulated ]; then PATH="$work/shim:$PATH"; fi ;;
        esac
        if [ "$action" = slow ]; then PATH="$work/slow:$PATH"; fi
        if [ "$action" = tamper ]; then PATH="$work/tamper:$PATH"; fi
        sh "$helper" || :
    ) > replies
    [ -f sent ] || fail "client stopped early"
    tr -d . < replies > actual
    printf '%s' "$2" > wanted
    cmp wanted actual || fail "expected $2, got $(cat actual)"
    [ ! -e INJECTED ] || fail "filename evaluated as a shell command"
    [ -f "$part" ] || fail "helper removed client upload"
    [ ! -e "$stem.new" ] || fail "left temporary output behind"
    case "$action" in
        race_commit|race_finish) printf 'xyz' | cmp - "$target" || fail "lost concurrent edit" ;;
        reject|tamper|drop_commit|unavailable|refused)
            cmp original "$target" || fail "changed original"
            [ "$(stat -c '%d:%i' "$target")" = "$inode" ] || fail "replaced original" ;;
        *) cmp expected "$target" || fail "wrong final bytes" ;;
    esac
    case "$action" in
        race_exchange)
            printf 'xyz' | cmp - "$backup" || fail "lost intervening writer's data"
            [ "$(stat -c '%d:%i' "$backup")" = "$(cat contender.id)" ] || fail "wrong displaced inode" ;;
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
prepare patch_changed_while_building 'first' old 'last' new
run tamper RC
prepare stale_selection '' old '' new
printf 'xyz' > "$target"
touch -r original "$target"
cp -p "$target" original
run reject RC

prepare disconnect_before_commit '' old '' new
run drop_commit RPC
prepare replace_before_commit '' old '' new
run race_commit RPC
prepare replace_at_exchange '' old '' new
run race_exchange RPC
# A digest alone cannot distinguish a new inode with identical bytes.
prepare identical_bytes_at_exchange '' xyz '' new
run race_exchange RPC
prepare disconnect_before_finish '' old '' new
run drop_finish RPXC
prepare change_before_finish '' old '' new
run race_finish RPXC

prepare missing_exchange '' old '' new
run unavailable U
prepare filesystem_without_exchange '' old '' new
run refused RPU
prepare slow_disk 'first\n' old '\nlast' '新的内容'
run slow RPXS
grep -q 'R\..*P' replies || fail "missing heartbeat during hashing"
