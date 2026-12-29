# The parent keeps stdin open for the lifetime of this SSH session channel.
set -f
umask 077
IFS= read -r program || exit 1
case "$program" in /*/frpc|/*/frps|/frpc|/frps) ;; *) exit 1 ;; esac
[ -f "$program" ] && [ -x "$program" ] || exit 1
dir=$(mktemp -d /tmp/reefssh-frp.XXXXXXXX) || exit 1
conf="$dir/session.toml"
trap 'rm -f "$conf"; rmdir "$dir" 2>/dev/null' EXIT
while IFS= read -r line; do
    [ "$line" = REEF_END ] && break
    printf '%s\n' "$line" >> "$conf" || exit 1
done
[ "$line" = REEF_END ] || exit 1
exec 3<&0
unset http_proxy https_proxy all_proxy HTTP_PROXY HTTPS_PROXY ALL_PROXY
"$program" -c "$conf" </dev/null 3<&- 2>&1 &
child=$!
( IFS= read -r stop <&3; kill "$child" 2>/dev/null ) </dev/null &
guard=$!
trap 'kill "$child" "$guard" 2>/dev/null' HUP INT TERM
wait "$child"
kill "$guard" 2>/dev/null
wait "$guard" 2>/dev/null
printf '\nREEF_FRP_STOPPED\n'
