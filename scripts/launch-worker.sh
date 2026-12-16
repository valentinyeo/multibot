#!/usr/bin/env bash
# Launch a coding worker for this worktree and always report how it ended.
#
#   scripts/launch-worker.sh [--label NAME] [plan-pick flags...]
#
# Runs from a feature-branch worktree that holds brief.txt. Checks that the VPS can take a
# worker, refuses `main`, then runs `plan-pick [flags] --run` via systemd-run (setsid
# fallback) so it survives the calling chat. When it exits, the chat in $SESSION_ID (default
# $MULTIBOT_SESSION_ID) gets one message. A worker that failed, or left no new PR head for
# its branch, sends a loud [WORKER ALERT — FAILED/NO PR] with the last 3 log lines.
set -euo pipefail
export PATH="$HOME/.local/bin:$PATH"
self=$(readlink -f "${BASH_SOURCE[0]}")

notify() {
    local target=$1 msg=$2 bin=${MULTIBOT_BIN:-$HOME/.multibot/multibotd}
    [[ -x $HOME/.multibot/multibotd ]] && bin=$HOME/.multibot/multibotd
    for _ in 1 2 3; do
        env -u MULTIBOT_SESSION_ID "$bin" sessions send "$target" "$msg" >/dev/null 2>&1 && return 0
        sleep 5
    done
    echo "launch-worker: could not reach chat $target: $msg" >&2
    return 1
}

pr_head() {
    gh pr list --head "$1" --state all --limit 1 --json headRefOid,url \
        -q '.[0] | select(.) | .headRefOid + " " + .url' 2>/dev/null || true
}

supervise() {
    local label=$1 target=$2 branch=$3 start_head=$4 log=$5
    shift 5
    local rc=0
    plan-pick "$@" --run >"$log" 2>&1 || rc=$?
    local pr head url
    pr=$(pr_head "$branch")
    head=${pr%% *}
    url=${pr#* }
    local msg
    if [[ $rc -ne 0 || -z $pr || $head == "$start_head" ]]; then
        local tail_lines
        tail_lines=$(tail -n 3 "$log" 2>/dev/null | tr '\n' ' ' | cut -c1-400)
        msg="[WORKER ALERT — FAILED/NO PR] $label rc=$rc branch=$branch pr=${url:-none}"
        [[ -n $pr && $head == "$start_head" ]] && msg+=" (PR head unchanged)"
        msg+=" | last log: ${tail_lines:-<empty>} | log: $log"
    else
        msg="[Worker done] $label rc=0 branch=$branch pr=$url"
    fi
    notify "$target" "$msg"
}

if [[ ${1:-} == --supervise ]]; then
    shift
    supervise "$@"
    exit
fi

label=""
if [[ ${1:-} == --label ]]; then
    [[ -n ${2:-} ]] || { echo "usage: $self [--label NAME] [plan-pick flags...]" >&2; exit 2; }
    label=$2
    shift 2
fi

target=${SESSION_ID:-${MULTIBOT_SESSION_ID:-}}
[[ -n $target ]] || { echo "refused: set SESSION_ID (or MULTIBOT_SESSION_ID) so the worker can report back" >&2; exit 2; }

branch=$(git rev-parse --abbrev-ref HEAD)
if [[ $branch == main || $branch == master || $branch == HEAD ]]; then
    echo "refused: workers never run on '$branch'; create a feature branch worktree first" >&2
    exit 2
fi
[[ -f brief.txt ]] || { echo "refused: no brief.txt in $(pwd)" >&2; exit 2; }
command -v plan-pick >/dev/null || { echo "refused: plan-pick not on PATH" >&2; exit 2; }

state_rc=0
vps-state --can-launch worker --brief || state_rc=$?
case $state_rc in
    0) ;;
    1) echo "launch-worker: VPS is CAREFUL; launching one worker anyway" >&2 ;;
    *) echo "refused: vps-state --can-launch worker exited $state_rc (HOLD or probe failure)" >&2; exit 3 ;;
esac

label=${label:-$(basename "$(pwd)")}
log_dir=${XDG_STATE_HOME:-$HOME/.local/state}/multibot-workers
mkdir -p "$log_dir"
log="$log_dir/$label-$(date +%Y%m%d-%H%M%S).log"
start_head=$(git rev-parse HEAD)

if command -v systemd-run >/dev/null; then
    systemd-run --user --no-block --unit="mb-worker-${label}-$(date +%H%M%S)" \
        --setenv="MULTIBOT_SESSION_ID=$target" --setenv="PLAN_PICK_WORKER=1" \
        --working-directory="$(pwd)" \
        "$self" --supervise "$label" "$target" "$branch" "$start_head" "$log" "$@"
else
    MULTIBOT_SESSION_ID=$target PLAN_PICK_WORKER=1 setsid "$self" --supervise "$label" "$target" "$branch" "$start_head" "$log" "$@" \
        </dev/null >/dev/null 2>&1 &
fi
echo "launched worker '$label' branch=$branch log=$log (reports to chat $target)"
