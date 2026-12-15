#!/usr/bin/env bash
# Install a signed macOS stable bundle, keeping an archive of the old one.
set -euo pipefail

usage() {
  echo 'Usage: install-macos.sh [--worktree PATH] [--profile release|debug] [--app-dir DIR]
                        [--restart] [--dry-run] [--yes]'
}

die() { printf 'goko-install: %s\n' "$*" >&2; exit 1; }

worktree=.
profile=release
app_dir="$HOME/Applications"
restart=false
dry_run=false
yes=false
while [[ $# -gt 0 ]]; do
  case "$1" in
    --worktree|--profile|--app-dir)
      [[ $# -ge 2 && -n $2 && $2 != --* ]] || die "$1 needs a value"
      case "$1" in
        --worktree) worktree=$2 ;;
        --profile) profile=$2 ;;
        --app-dir) app_dir=$2 ;;
      esac
      shift ;;
    --restart) restart=true ;;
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
if [[ -n $changes ]]; then
  printf 'Uncommitted changes in %s:\n%s\n' "$worktree" "$changes" >&2
  $yes || die 'refusing to install a dirty build; pass --yes to proceed'
  dirty=true
fi

[[ $app_dir == /* ]] || app_dir="$(pwd -P)/$app_dir"
if [[ -d $app_dir ]]; then app_dir=$(cd -- "$app_dir" && pwd -P); fi
app="${app_dir%/}/Goko.app"
exe="$app/Contents/MacOS/goko-rune"
archive_dir="$HOME/Library/Caches/goko/previous"
archive=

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

check_app() {
  [[ ! -L $app ]] || die "refusing to replace a symlink: $app"
  if [[ -e $app ]]; then
    [[ $(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist" 2>/dev/null) == dev.goko.rune ]] ||
      die "not a stable Goko bundle: $app"
  fi
  if [[ -n $(app_pids) ]] && ! $restart; then
    die "Goko is running at $app; quit Goko or pass --restart"
  fi
}
check_app

cd -- "$worktree"
if $dry_run; then printf '# In worktree %s\n' "$worktree"; fi
build=(cargo build --workspace)
if [[ $profile == release ]]; then build+=(--release); fi
run "${build[@]}"
run mkdir -p -- "$app_dir"

stage=
archive_tmp=
swapping=false
installed=false
finish() {
  local result=$?
  trap - EXIT
  if [[ -n $stage ]] && ! $installed; then
    if $swapping && [[ ! -e $stage/Goko.app && -d $app ]]; then
      mv -- "$app" "$stage/Goko.app" || :
    fi
    if [[ -d $stage/old/Goko.app ]]; then
      if [[ -e $app || -L $app ]] || ! mv -- "$stage/old/Goko.app" "$app"; then
        printf 'goko-install: could not restore the old bundle; preserved at %s\n' "$stage/old/Goko.app" >&2
        stage=
      fi
    fi
  fi
  if [[ -n $archive_tmp ]]; then rm -f -- "$archive_tmp"; fi
  if [[ -n $stage ]]; then rm -rf -- "$stage"; fi
  rmdir -- "$lock"
  exit "$result"
}
if $dry_run; then
  run mktemp -d "${app_dir%/}/.goko-install.XXXXXXXX"
  stage="${app_dir%/}/.goko-install.DRY-RUN"
else
  app_dir=$(cd -- "$app_dir" && pwd -P)
  app="${app_dir%/}/Goko.app"
  exe="$app/Contents/MacOS/goko-rune"
  lock="${app_dir%/}/.goko-install.lock"
  mkdir "$lock" || die "another goko-install operation may be running: $lock"
  trap finish EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  stage=$(mktemp -d "${app_dir%/}/.goko-install.XXXXXXXX")
fi

staged_app="$stage/Goko.app"
plist="$staged_app/Contents/Info.plist"
metadata="$staged_app/Contents/Resources/build.json"
built_at=$(date -u '+%Y-%m-%dT%H:%M:%SZ')
run apps/rune/bundle-macos.sh "target/$profile" "$staged_app" "$version"
run plutil -insert GokoBranch -string "$branch" "$plist"
run plutil -insert GokoCommit -string "$sha" "$plist"
run plutil -insert GokoDirty -string "$dirty" "$plist"
run plutil -insert GokoBuiltAt -string "$built_at" "$plist"
run plutil -create xml1 "$metadata"
run plutil -insert branch -string "$branch" "$metadata"
run plutil -insert commit -string "$sha" "$metadata"
run plutil -insert dirty -bool "$dirty" "$metadata"
run plutil -insert built_at -string "$built_at" "$metadata"
run plutil -insert version -string "$version" "$metadata"
run plutil -convert json "$metadata"
run codesign --force --deep --sign - "$staged_app"
run codesign --verify --deep --strict "$staged_app"
run plutil -lint "$plist"

check_app
reopen=false
if [[ -n $(app_pids) ]]; then
  reopen=true
  # Address this path, not the shared stable ID of other installed copies.
  run osascript -e 'on run argv' -e 'ignoring application responses' \
    -e 'tell application (item 1 of argv) to quit' -e 'end ignoring' -e 'end run' "$app" ||
    printf 'goko-install: AppleScript quit failed; will check the app PID.\n' >&2
  if $dry_run; then printf '# Wait up to 5 seconds before falling back to SIGTERM\n'; fi
  for signal in quit TERM; do
    if [[ $signal == TERM ]]; then
      for pid in $(app_pids); do run kill -TERM "$pid" || :; done
    fi
    if ! $dry_run; then
      for ((attempt=0; attempt<50; attempt++)); do
        [[ -n $(app_pids) ]] || break 2
        sleep 0.1
      done
    fi
  done
  if ! $dry_run; then [[ -z $(app_pids) ]] || die "app did not stop: $app"; fi
fi

if [[ -e $app ]]; then
  old_version=$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist" 2>/dev/null || echo unknown)
  old_sha=$(plutil -extract GokoCommit raw "$app/Contents/Info.plist" 2>/dev/null || echo unknown)
  [[ $old_version =~ ^[0-9A-Za-z.+-]+$ ]] || old_version=unknown
  [[ $old_sha =~ ^[0-9a-fA-F]+$ ]] || old_sha=unknown
  archive="$archive_dir/Goko-$old_version-$old_sha-$(date -u '+%Y%m%dT%H%M%SZ').tar.gz"
  run mkdir -p -- "$archive_dir" "$stage/old"
  if $dry_run; then
    run mktemp "$archive_dir/.goko-archive.XXXXXXXX"
    archive_tmp="$archive_dir/.goko-archive.DRY-RUN"
  else
    archive_tmp=$(mktemp "$archive_dir/.goko-archive.XXXXXXXX")
  fi
  run tar -czf "$archive_tmp" -C "$app_dir" Goko.app
  if ! $dry_run; then [[ -z $(app_pids) ]] || die "Goko started again; quit it before installing"; fi
  run mv -- "$app" "$stage/old/Goko.app"
fi

[[ ! -e $app && ! -L $app ]] || $dry_run || die "destination appeared during install: $app"
swapping=true
run mv -- "$staged_app" "$app"
if [[ -n $archive ]]; then run ln -- "$archive_tmp" "$archive"; fi
installed=true
if $dry_run; then
  if [[ -n $archive_tmp ]]; then run rm -f -- "$archive_tmp"; fi
  run rm -rf -- "$stage"
  printf 'Would install: %s\n' "$app"
else
  printf 'Installed: %s\n' "$app"
fi

printf 'Version: %s\nBuild: %s@%s\nMetadata: %s\nArchive: %s\n' \
  "$version" "$branch" "$sha" "$app/Contents/Resources/build.json" "${archive:-none (no previous bundle)}"
printf 'gokod was not stopped; an old daemon may keep running with live sessions.\n'
if $reopen; then run open -n "$app"; fi
