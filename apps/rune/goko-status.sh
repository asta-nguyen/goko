#!/usr/bin/env bash
# Show local macOS Goko bundles and daemons without changing them.
set -euo pipefail

usage() { echo 'Usage: goko-status.sh [--app-dir DIR] [--dev-root DIR]'; }
die() { printf 'goko-status: %s\n' "$*" >&2; exit 1; }

app_dir="$HOME/Applications"
dev_root=${GOKO_DEV_ROOT:-"$HOME/Library/Application Support/Goko Dev"}
while [[ $# -gt 0 ]]; do
  case "$1" in
    --app-dir|--dev-root)
      [[ $# -ge 2 && -n $2 && $2 != --* ]] || die "$1 needs a value"
      if [[ $1 == --app-dir ]]; then app_dir=$2; else dev_root=$2; fi
      shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
  shift
done
if [[ -d $app_dir ]]; then app_dir=$(cd -- "$app_dir" && pwd -P); fi
if [[ -d $dev_root ]]; then dev_root=$(cd -- "$dev_root" && pwd -P); fi

proc_home() {
  # Print only GOKO_HOME, never the rest of the process environment.
  ps eww -p "$1" -o command= |
    sed -nE 's/.*[[:blank:]]GOKO_HOME=//p' |
    sed -E 's/[[:blank:]][A-Za-z_][A-Za-z0-9_]*=.*//' || :
}

field() { plutil -extract "$1" raw "$2" 2>/dev/null || :; }

app_row() {
  local channel=$1 app=$2 fallback_home=$3
  local plist="$app/Contents/Info.plist" metadata="$app/Contents/Resources/build.json"
  local id= version= branch= sha= home= pids= pid command reported
  if [[ -f $plist ]]; then
    id=$(field CFBundleIdentifier "$plist")
    version=$(field CFBundleShortVersionString "$plist")
    branch=$(field GokoBranch "$plist")
    sha=$(field GokoCommit "$plist")
  fi
  if [[ -f $metadata ]]; then
    if [[ -z $branch ]]; then branch=$(field branch "$metadata"); fi
    if [[ -z $sha ]]; then sha=$(field commit "$metadata"); fi
    home=$(field home "$metadata")
  fi
  for pid in $app_processes; do
    command=$(ps -ww -p "$pid" -o comm=) || continue
    if [[ $command == "$app/Contents/MacOS/goko-rune" ]]; then
      pids="${pids:+$pids,}$pid"
      reported=$(proc_home "$pid")
      home=${reported:-$home}
    fi
  done
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$channel" "$app" "${id:--}" "${version:--}" \
    "${branch:-?}@${sha:-?}" "${home:-$fallback_home}" "${pids:--}"
}

app_processes=$(pgrep -u "$UID" -x goko-rune || :)
{
  printf 'CHANNEL\tAPP PATH\tBUNDLE ID\tVERSION\tBRANCH@SHA\tGOKO_HOME\tPID(S)\n'
  app_row stable "${app_dir%/}/Goko.app" "$HOME/Library/Application Support/Goko"
  for bundle in "${dev_root%/}"/*/"Goko Dev.app"; do
    [[ -d $bundle ]] || continue
    app_row dev "$bundle" "${bundle%/*}/home"
  done
} | column -t -s $'\t'

printf '\nRunning gokod processes:\n'
{
  printf 'PID\tGOKO_HOME\tCOMMAND\n'
  for pid in $(pgrep -u "$UID" -x gokod || :); do
    command=$(ps -ww -p "$pid" -o comm=) || continue
    home=$(proc_home "$pid")
    if [[ -z $home ]]; then
      # A daemon may be using the platform default without GOKO_HOME in env.
      home=$(lsof -p "$pid" -Fn 2>/dev/null | sed -nE 's#^n(/.*)/daemon\.lock$#\1#p' || :)
    fi
    printf '%s\t%s\t%s\n' "$pid" "${home:-(unavailable)}" "$command"
  done
} | column -t -s $'\t'
