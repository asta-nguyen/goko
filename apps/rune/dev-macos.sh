#!/usr/bin/env bash
# Build and run a macOS dev bundle with its own Goko home.
set -euo pipefail

usage() {
  echo 'Usage: dev-macos.sh [--worktree PATH] [--profile release|debug] [--reset-home]
                    [--shared-home] [--clean] [--stop] [--dry-run] [--yes]'
}

die() { printf 'goko-dev: %s\n' "$*" >&2; exit 1; }

worktree=.
profile=release
mode=launch
shared=false
dry_run=false
yes=false
while [[ $# -gt 0 ]]; do
  case "$1" in
    --worktree|--profile)
      [[ $# -ge 2 && -n $2 && $2 != --* ]] || die "$1 needs a value"
      if [[ $1 == --worktree ]]; then worktree=$2; else profile=$2; fi
      shift ;;
    --reset-home|--clean|--stop)
      [[ $mode == launch ]] || die 'choose only one of --reset-home, --clean, and --stop'
      mode=${1#--} ;;
    --shared-home) shared=true ;;
    --dry-run) dry_run=true ;;
    --yes) yes=true ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
  shift
done
case "$profile" in release|debug) ;; *) die 'profile must be release or debug' ;; esac

worktree=$(git -C "$worktree" rev-parse --show-toplevel) || die 'not a Git worktree'
worktree=$(cd -- "$worktree" && pwd -P)
[[ -f $worktree/Cargo.toml && -x $worktree/apps/rune/bundle-macos.sh ]] ||
  die "not a Goko worktree: $worktree"

# Resolve existing ancestors without creating anything (also used by --dry-run).
physical_path() (
  local path=${1%/} parent leaf
  if [[ -z $path || -d $path ]]; then
    cd -- "${path:-/}" && pwd -P
  else
    leaf=${path##*/}
    [[ ! -e $path && ! -L $path && $leaf != . && $leaf != .. ]] || return 1
    parent=$(physical_path "${path%/*}") || return 1
    printf '%s/%s\n' "${parent%/}" "$leaf"
  fi
)

root=${GOKO_DEV_ROOT:-"$HOME/Library/Application Support/Goko Dev"}
[[ $root == /* ]] || root="$(pwd -P)/$root"
root=$(physical_path "$root") || die 'cannot resolve the dev root'
stable_home=$(physical_path "$HOME/Library/Application Support/Goko") || die 'cannot resolve the stable home'
# Also protect a stable app that is a symlink to a bundle elsewhere.
stable_bundle="$HOME/Applications/Goko.app"
if [[ -d $stable_bundle ]]; then
  stable_bundle=$(cd -- "$stable_bundle" && pwd -P)
fi
basename=$(printf '%s' "${worktree##*/}" | LC_ALL=C tr '[:upper:]' '[:lower:]' |
  LC_ALL=C sed -E 's/[^a-z0-9-]+/-/g; s/^-+//; s/-+$//')
hash=$(printf '%s' "$worktree" | shasum -a 256)
slug="${basename:-goko}-${hash:0:6}"
slot="${root%/}/$slug"
bundle="$slot/Goko Dev.app"
dev_home="$slot/home"
exe="$bundle/Contents/MacOS/goko-rune"

check_paths() (
  # macOS volumes are commonly case-insensitive, even when path strings differ.
  shopt -s nocasematch
  local protected
  [[ $root != / && $dev_home == "$root/$slug/home" && $dev_home != "$HOME" ]] ||
    die "unsafe dev path: $dev_home"
  for protected in "$stable_home" "$HOME/Library/Application Support/Goko" "$stable_bundle" "$HOME/Applications/Goko.app"; do
    if [[ $slot == "$protected" || $slot == "$protected/"* || $protected == "$slot/"* ]]; then
      die "dev paths overlap a stable path: $protected"
    fi
  done
  local path
  for path in "$slot" "$bundle" "$dev_home"; do
    [[ ! -L $path && ( ! -e $path || -d $path ) ]] || die "not a real directory: $path"
  done
)
check_paths

home=$dev_home
if $shared; then
  [[ $mode != reset-home && $mode != clean ]] || die 'cannot clean or reset with --shared-home'
  home=$stable_home
  printf '%s\n' 'WARNING: --shared-home writes REAL Goko data.' \
    'Quit stable Goko before launching dev, and do not run both apps on this home.' >&2
fi
if [[ $mode == launch || $mode == reset-home ]]; then
  # Darwin's sockaddr_un reserves 104 bytes including the terminating NUL.
  socket_bytes=$(printf '%s' "$home/daemon.sock" | wc -c)
  (( socket_bytes < 104 )) || die 'daemon socket path is too long; choose a shorter GOKO_DEV_ROOT'
fi

run() {
  if $dry_run; then
    printf '+'
    printf ' %q' "$@"
    printf '\n'
  else
    "$@"
  fi
}

app_pids() {
  local pid command
  for pid in $(pgrep -u "$UID" -x goko-rune || :); do
    command=$(ps -ww -p "$pid" -o comm=) || continue
    if [[ $command == "$exe" ]]; then printf '%s\n' "$pid"; fi
  done
}

stop_app() {
  local pid attempt
  if $dry_run; then printf '# Stop and wait for only %s\n' "$exe"; fi
  for pid in $(app_pids); do
    run kill -TERM "$pid" || :
  done
  if $dry_run; then return; fi
  for ((attempt=0; attempt<50; attempt++)); do
    [[ -n $(app_pids) ]] || return 0
    sleep 0.1
  done
  [[ -z $(app_pids) ]] || die "app did not stop: $exe"
}

daemon_pids() {
  local pid lock_pids= reported lock="$dev_home/daemon.lock"
  if [[ -e $lock || -L $lock ]]; then
    [[ ! -L $lock && -f $lock && $(stat -f %l "$lock") == 1 ]] ||
      die "unsafe daemon lock: $lock"
    lock_pids=$(lsof -t "$lock" || :)
  fi
  for pid in $(pgrep -u "$UID" -x gokod || :); do
    reported=$(ps eww -p "$pid" -o command= |
      sed -nE 's/.*[[:blank:]]GOKO_HOME=//p' |
      sed -E 's/[[:blank:]][A-Za-z_][A-Za-z0-9_]*=.*//' || :)
    if [[ $'\n'$lock_pids$'\n' == *$'\n'"$pid"$'\n'* || $reported == "$dev_home" ||
          ( -n $reported && $reported -ef $dev_home ) ]]; then
      printf '%s\n' "$pid"
    fi
  done
}

remove_home() {
  local pids pid attempt
  check_paths
  [[ -d $dev_home ]] || return 0
  pids=$(daemon_pids) || exit 1
  if [[ -n $pids ]]; then
    printf 'goko-dev: gokod serving this home (PID): %s\n' "${pids//$'\n'/, }" >&2
    $yes || die 'refusing to reset while the dev daemon runs; use --yes to send it SIGTERM'
    for pid in $pids; do
      run kill -TERM "$pid" || :
    done
    if ! $dry_run; then
      for ((attempt=0; attempt<50; attempt++)); do
        pids=$(daemon_pids) || exit 1
        [[ -n $pids ]] || break
        sleep 0.1
      done
      [[ -z $pids ]] || die "dev daemon did not stop: $pids"
    fi
  fi
  run rm -rf -- "$dev_home"
}

if [[ $mode == reset-home ]] && ! $yes && [[ -d $dev_home ]]; then
  if $dry_run; then
    printf '# Require interactive confirmation to remove %s (or pass --yes)\n' "$dev_home"
  else
    [[ -t 0 ]] || die '--reset-home requires interactive confirmation or --yes'
    printf 'Delete the isolated home %s? [y/N] ' "$dev_home" >&2
    read -r answer && [[ $answer == [Yy] || $answer == [Yy][Ee][Ss] ]] || die 'reset cancelled'
  fi
fi

if [[ $mode == stop ]]; then stop_app; exit 0; fi
if [[ $mode == clean && ! -d $slot ]] && ! $dry_run; then exit 0; fi

umask 077
run mkdir -p -- "$slot"
if ! $dry_run; then
  lock="$slot/.goko-dev.lock"
  mkdir "$lock" || die "another goko-dev operation may be running: $lock"
  trap 'rmdir -- "$lock"' EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
else
  printf '# Lock this dev bundle against concurrent build/clean/reset: %s\n' "$slot"
fi

case "$mode" in
  clean)
    stop_app
    if $yes; then remove_home; fi
    run rm -rf -- "$bundle"
    exit 0 ;;
  reset-home)
    stop_app
    if $dry_run; then printf '# Remove the isolated home if it exists: %s\n' "$dev_home"; fi
    remove_home ;;
esac

version=$(awk '
  /^[[:space:]]*\[/ { package = ($0 ~ /^[[:space:]]*\[workspace\.package\]/) }
  package && /^[[:space:]]*version[[:space:]]*=/ { split($0, fields, "\""); print fields[2]; exit }
' "$worktree/Cargo.toml")
[[ $version =~ ^[0-9A-Za-z.+-]+$ ]] || die 'could not read [workspace.package] version'
branch=$(git -C "$worktree" branch --show-current)
branch=${branch:-HEAD}
sha=$(git -C "$worktree" rev-parse --short HEAD)
changes=$(GIT_OPTIONAL_LOCKS=0 git -C "$worktree" status --porcelain)
dirty=false
suffix=
if [[ -n $changes ]]; then dirty=true; suffix=-dirty; fi
built_at=$(date -u '+%Y-%m-%dT%H:%M:%SZ')
bundle_id="dev.goko.rune.dev.$slug"
display="Goko Dev ($branch-$sha$suffix)"

cd -- "$worktree"
if $dry_run; then printf '# In worktree %s\n' "$worktree"; fi
build=(cargo build --workspace)
if [[ $profile == release ]]; then build+=(--release); fi
run "${build[@]}"
stop_app
check_paths
run apps/rune/bundle-macos.sh "target/$profile" "$bundle" "$version"
plist="$bundle/Contents/Info.plist"
run plutil -replace CFBundleIdentifier -string "$bundle_id" "$plist"
run plutil -replace CFBundleDisplayName -string "$display" "$plist"
run plutil -replace CFBundleName -string 'Goko Dev' "$plist"
run plutil -insert GokoBranch -string "$branch" "$plist"
run plutil -insert GokoCommit -string "$sha" "$plist"
run plutil -insert GokoDirty -string "$dirty" "$plist"
run plutil -insert GokoBuiltAt -string "$built_at" "$plist"
metadata="$bundle/Contents/Resources/build.json"
run plutil -create xml1 "$metadata"
run plutil -insert home -string "$home" "$metadata"
run plutil -convert json "$metadata"
run codesign --force --deep --sign - "$bundle"
run codesign --verify --deep --strict "$bundle"
run open -n --env "GOKO_HOME=$home" --env "GOKO_DAEMON_BIN=$worktree/target/$profile/gokod" \
  --env GOKO_NO_UPDATE_CHECK=1 "$bundle"
if $dry_run; then
  printf '# Wait up to 5 seconds for %s\n' "$exe"
else
  for ((attempt=0; attempt<50; attempt++)); do
    [[ -z $(app_pids) ]] || break
    sleep 0.1
  done
  [[ -n $(app_pids) ]] || die "app did not start within 5 seconds: $bundle"
fi

printf 'Bundle: %s\nDisplay name: %s\nBundle ID: %s\nHome: %s\nBuild: %s@%s%s\n' \
  "$bundle" "$display" "$bundle_id" "$home" "$branch" "$sha" "$suffix"
desktop_target=$(printf '%s' "$display" | sed 's/["\\$`]/\\&/g')
printf 'Desktop target: agent-desktop --app "%s"\n' "$desktop_target"
