# Terminal requests use sh -c to leave the SSH PTY available on stdin.
set -f
export LC_ALL=C
reject() {
    if [ "$action" = terminal ]; then
        printf '%s\n' "$1" >&2
        exit 1
    fi
    printf '{"ok":false,"text":"%s"}\n' "$1"
    exit 0
}
action=$1
shift
target= name= lines=200 follow= shell= root=
for arg do
    case $arg in
        target=*) target=${arg#*=} ;;
        name=*) name=${arg#*=} ;;
        lines=*) lines=${arg#*=} ;;
        follow=1) follow=--follow ;;
        shell=bash|shell=sh) [ "$action" = terminal ] || reject '无效的容器参数'; shell=${arg#*=} ;;
        root=0|root=1) [ "$action" = terminal ] || reject '无效的容器参数'; root=${arg#*=} ;;
        *) reject '无效的容器参数' ;;
    esac
done
command -v docker >/dev/null 2>&1 || reject '当前服务器未检测到 Docker'
list() {
    printf 'REEF_ROWS\n'
    exec docker ps -a --no-trunc --format '{"id":{{json .ID}},"name":{{json .Names}},"state":{{json .State}},"detail":{{json .Status}},"image":{{json .Image}},"ports":{{json .Ports}}}' </dev/null
}
case $action in
    list) list ;;
    start|stop|restart|logs) ;;
    terminal)
        # Four required keys, each exactly once. Reject duplicates and log flags.
        [ "$#" -eq 4 ] && [ -n "$shell" ] && [ -n "$root" ] || reject '无效的终端参数'
        ;;
    *) reject '不支持此操作' ;;
esac
case $target in *[!0-9a-f]*) reject '无效的容器 ID' ;; esac
[ "${#target}" = 64 ] || reject '请使用完整的容器 ID'
case $name in ''|[!A-Za-z0-9]*|*[!A-Za-z0-9._-]*) reject '无效的容器名称' ;; esac
[ "${#name}" -le 1024 ] || reject '无效的容器名称'
if [ "$action" = terminal ]; then
    current=$(docker inspect --type container --format '{{.Id}} {{.Name}} {{.State.Status}}' "$target" </dev/null) ||
        reject '无法查询容器，请检查权限或刷新列表'
    [ "$current" = "$target /$name running" ] || reject '容器已变更或未运行，请刷新列表'
    if [ "$root" = 1 ]; then
        exec docker exec -it --user 0 "$target" "$shell"
    fi
    exec docker exec -it "$target" "$shell"
fi
case $lines in 50|100|200|500|1000) ;; *) reject '无效的日志行数' ;; esac
current=$(docker inspect --type container --format '{{.Id}} {{.Name}}' "$target" </dev/null) ||
    reject '无法查询容器，请检查权限或刷新列表'
[ "$current" = "$target /$name" ] || reject '容器已变更，请刷新列表'
if [ "$action" = logs ]; then
    printf 'REEF_TEXT\n'
    exec docker logs $follow --tail "$lines" "$target" </dev/null 2>&1
fi
docker "$action" "$target" </dev/null >/dev/null || reject '操作失败，请检查权限和容器状态'
list
