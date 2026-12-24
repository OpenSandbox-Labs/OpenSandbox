# 仅接受本机、当前状态目录创建的 Compose 项目。容器名或端口都不能证明归属。
export OPENSANDBOX_STATE="$(realpath -e "${OPENSANDBOX_STATE:-$PWD/.state}")"
[[ $(stat -c '%a %u' "$OPENSANDBOX_STATE") == "700 $EUID" ]]
project=$(<"$OPENSANDBOX_STATE/project")
[[ $project =~ ^opensandbox-([0-9a-f]{10}|dr-[0-9a-f]{12})$ ]]
unset COMPOSE_FILE COMPOSE_PROJECT_NAME COMPOSE_PROFILES DOCKER_HOST DOCKER_CONTEXT
daemon() { docker --host unix:///var/run/docker.sock "$@"; }
compose() { daemon compose --env-file "$PWD/deploy/recovery/compose.env" -p "$project" -f "$PWD/compose.deps.yaml" "$@"; }

owned_service() {
  local service=$1 id mount
  case $service in
    pg) mount=pg-user ;;
    redis) mount=redis-conf ;;
    *) return 1 ;;
  esac
  id=$(compose ps --all --quiet "$service") || return 1
  [[ $id =~ ^[a-f0-9]{64}$ ]] || return 1
  daemon inspect "$id" | jq -e --arg project "$project" --arg service "$service" \
    --arg dest "/run/secrets/$mount" --arg path "$OPENSANDBOX_STATE/${mount/redis-conf/redis.conf}" '
    .[0] | .Config.Labels["com.docker.compose.project"] == $project and
    .Config.Labels["com.docker.compose.service"] == $service and
    any(.Mounts[]; .Destination == $dest and .Source == $path and .RW == false)' | grep -qx true || return 1
  printf '%s\n' "$id"
}
