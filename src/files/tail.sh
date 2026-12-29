# Only the fixed script goes through the shell. Read both arguments literally.
IFS= read -r offset && IFS= read -r file || exit 1
case "$offset" in ''|*[!0-9]*) exit 1 ;; esac
case "$file" in /*) ;; *) exit 1 ;; esac
[ -f "$file" ] && [ ! -L "$file" ] && [ -r "$file" ] || exit 1
command -v tail >/dev/null 2>&1 || exit 1

# Watch stdin independently. A quiet tail might never write to the closed pipe.
exec 3<&0
printf 'REEF_TAIL_V1\n'
tail -F -c "+$offset" -- "$file" </dev/null 3<&- &
child=$!
( IFS= read -r stop <&3; kill "$child" 2>/dev/null ) </dev/null &
guard=$!
trap 'kill "$child" "$guard" 2>/dev/null' HUP INT TERM
wait "$child"
kill "$guard" 2>/dev/null
wait "$guard" 2>/dev/null
