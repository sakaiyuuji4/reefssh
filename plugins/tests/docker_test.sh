#!/bin/sh
# Only the fake docker below is on the plugin's PATH.
set -eu
root=$(CDPATH='' cd -P "$(dirname "$0")/.." && pwd -P)
mock=$(mktemp -d "$root/.docker-test.XXXXXXXX")
trap 'case "$mock" in "$root"/.docker-test.????????) rm -rf -- "$mock" ;; esac' EXIT
export ID=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
export calls=$mock/calls
cat > "$mock/docker" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >> "$calls"
case $1 in
    ps) printf '{"id":"%s","name":"api","state":"running"}\n' "$ID" ;;
    inspect)
        [ "$6" = "$ID" ] || exit 1
        case $5 in
            '{{.Id}} {{.Name}}') printf '%s /%s\n' "$ID" "${actual:-api}" ;;
            '{{.Id}} {{.Name}} {{.State.Status}}')
                printf '%s /%s %s\n' "${actual_id:-$ID}" "${actual:-api}" "${state:-running}" ;;
            *) exit 1 ;;
        esac ;;
    exec)
        IFS= read -r line || exit 1
        printf 'stdin=%s\n' "$line" ;;
    logs) printf 'out\n'; printf 'err\n' >&2 ;;
    start|stop|restart) [ "$2" = "$ID" ] ;;
    *) exit 1 ;;
esac
EOF
chmod 700 "$mock/docker"
shell=$(command -v sh)
run() { PATH="$mock" "$shell" -s -- "$@" < "$root/docker/remote.sh"; }
reject() {
    : > "$calls"
    run "$@" | grep -q '"ok":false'
    [ ! -s "$calls" ]
}
run list | grep -q '"state":"running"'
grep -q 'ps -a --no-trunc --format' "$calls"
reject rm target="$ID" name=api
reject logs target="$ID" name='$(id)'
reject logs target="$ID" name=api lines='50;id'
reject logs target="$ID" name=api lines=9
reject logs target="$ID" name=api 'follow=--since'
reject restart target=1234 name=api
for action in start stop restart logs; do
    : > "$calls"
    actual=other run "$action" target="$ID" name=api | grep -q '"ok":false'
    [ "$(wc -l < "$calls")" -eq 1 ]
done
for action in start stop restart; do
    run "$action" target="$ID" name=api | grep -q 'REEF_ROWS'
    grep -qx "$action $ID" "$calls"
done
for n in 50 100 200 500 1000; do
    [ "$(run logs target="$ID" name=api lines=$n follow=1)" = "$(printf 'REEF_TEXT\nout\nerr')" ]
    grep -qx "logs --follow --tail $n $ID" "$calls"
    [ "$(run logs target="$ID" name=api lines=$n)" = "$(printf 'REEF_TEXT\nout\nerr')" ]
    grep -qx "logs --tail $n $ID" "$calls"
done
reject logs target="$ID" name=api root=1
reject restart target="$ID" name=api shell=sh

# Unlike sh -s, the terminal's stdin belongs to docker exec.
program=$(cat "$root/docker/remote.sh")
terminal() { PATH="$mock" "$shell" -c "$program" -- terminal "$@"; }
reject_terminal() {
    : > "$calls"
    if terminal "$@" </dev/null 2>"$mock/error"; then exit 1; fi
    [ -s "$mock/error" ] && [ ! -s "$calls" ]
}
reject_terminal target="$ID" name=api shell=bash
reject_terminal target="$ID" name=api root=0
reject_terminal target="$ID" name=api shell=sh root=true
reject_terminal target="$ID" name=api 'shell=sh;id' root=0
reject_terminal target="$ID" name=api shell=sh root=0 root=1
reject_terminal target="$ID" name=api shell=sh root=0 lines=200
reject_terminal target="$ID" name=api shell=sh root=0 follow=1
reject_terminal target=abc name=api shell=sh root=0
reject_terminal target="$ID" name=--help shell=sh root=1
for mismatch in actual=other actual_id=wrong state=paused state=exited state=restarting; do
    : > "$calls"
    if (export "$mismatch"; terminal target="$ID" name=api shell=sh root=1) </dev/null 2>"$mock/error"; then exit 1; fi
    [ "$(wc -l < "$calls")" -eq 1 ]
    grep -q '^inspect ' "$calls"
done
for cmd in bash sh; do
    for admin in 0 1; do
        : > "$calls"
        user=''
        if [ "$admin" = 1 ]; then user=' --user 0'; fi
        output=$(printf 'hello\n' | terminal target="$ID" name=api shell="$cmd" root="$admin")
        [ "$output" = 'stdin=hello' ]
        [ "$(wc -l < "$calls")" -eq 2 ]
        grep -Fxq "exec -it$user $ID $cmd" "$calls"
    done
done
printf 'Docker commands, identity checks, filtering, logs and terminals passed\n'
