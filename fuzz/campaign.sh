#!/usr/bin/env bash
# Long fuzz runs before a release, with restarts, in Docker (see docs/fuzzing.md, "Long runs").
#
# A campaign is one or more lanes that run side by side; a lane runs its targets one after the
# other, each for a number of hours of fuzzing time. Every target is stopped and started again every
# 20 to 30 minutes with the same corpus (the engine target grows in memory over a long run, see
# docs/fuzzing.md), and a run that ends with a finding is noted and followed by the next one, so
# that one crash does not end the campaign. The libFuzzer options of each target are read from the
# matrix of .github/workflows/fuzz.yml, so a long run uses the options of CI.
#
#   fuzz/campaign.sh start      build the image, copy the committed sources (HEAD) and PDFium into a
#                               volume, build the targets, start one detached container per lane
#   fuzz/campaign.sh status     the state of every target: hours done, runs, findings
#   fuzz/campaign.sh collect D  copy the findings, the status and the logs of the findings into D
#   fuzz/campaign.sh restart L  start lane L (its spec, as in CAMPAIGN_LANES) again on HEAD; the
#                               others go on
#   fuzz/campaign.sh stop       remove the containers of the lanes (the volume stays)
#   fuzz/campaign.sh loop OUT LANE   (inside a container) run one lane; LANE is target:hours,...
#
# Environment (host side):
#   DOCKER_CONTEXT     the Docker context to use (default: the current one)
#   CAMPAIGN_VOLUME    the volume with the sources, the build, the corpus and the results
#                      (default: partridge-fuzz-campaign)
#   CAMPAIGN_PREFIX    prefix of the container names (default: partridge-fuzz)
#   CAMPAIGN_LABELS    space separated key=value labels for the image, the volume and the containers
#   CAMPAIGN_LANES     space separated lanes (default: the baseline before redaction work:
#                      "engine_open_render:24 form_author:4,metadata_repair:4,metadata_check:4,sign_prepare:4")
#   CAMPAIGN_CPUS      CPUs of each lane (default 2); CAMPAIGN_MEMORY its memory (default 6g)
#   CAMPAIGN_BUILD_CPUS  CPUs and parallel jobs of the build (default 4)
#   CAMPAIGN_SLICE     the shortest and longest run between restarts, in seconds (default 1200-1800)
#
# The lanes restart with the Docker daemon and go on from the fuzzing time they had done. When a
# lane is through, its container stays up and idle so that its status can be read; `stop` ends it.
# A finding is the file libFuzzer leaves (crash-, oom-, timeout-, leak-, slow-unit-) in
# OUT/artifacts/<target>/, with the log of its run in OUT/logs/; OUT/findings.txt lists them all.
# The same input found again rewrites the same file: it counts as a finding again ("again" in
# findings.txt), never as a failed run.
#
# What the hours mean: the time of each run from its start to its end, including the load of the
# corpus at each restart (minutes for a big corpus of the engine target). One libFuzzer process
# runs per lane, so it uses one of the lane's CPUs; the second is room for the build and for
# PDFium's own threads.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# --- inside the container ------------------------------------------------------------------------

# The value of `key:` in the matrix entry of a target in fuzz.yml, without quotes.
matrix_value() {
  local workflow=$1 target=$2 key=$3
  awk -v t="$target" -v k="$key" '
    { sub(/\r$/, "") }
    /^[[:space:]]*- target:/ { cur = $3; next }
    cur == t && $1 == k":" {
      sub("^[[:space:]]*" k ":[[:space:]]*", "")
      gsub(/^"|"$/, "")
      print
      exit
    }' "$workflow"
}

write_status() {
  local out=$1
  {
    printf '%-22s %8s %8s %6s %8s  %s\n' target planned done runs findings state
    for f in "$out"/state/*; do
      [ -f "$f" ] && cat "$f"
    done
  } >"$out/status.tmp"
  mv "$out/status.tmp" "$out/status.txt"
}

run_target() {
  local out=$1 target=$2 hours=$3
  local fuzz_dir workflow dict args asan bin
  fuzz_dir="$(pwd)"
  workflow="$fuzz_dir/../.github/workflows/fuzz.yml"
  dict=$(matrix_value "$workflow" "$target" dict)
  args=$(matrix_value "$workflow" "$target" args)
  asan=$(matrix_value "$workflow" "$target" asan_options)
  if [ -z "$dict" ] || [ -z "$args" ]; then
    echo "campaign: $target is not in the matrix of fuzz.yml" >&2
    return 1
  fi
  bin="${CARGO_TARGET_DIR:?}/x86_64-unknown-linux-gnu/release/$target"
  [ -x "$bin" ] || {
    echo "campaign: $bin is not built" >&2
    return 1
  }
  local planned done=0 runs=0 findings=0 failures=0
  planned=$(awk "BEGIN{printf \"%d\", $hours * 3600}")
  local counters="$out/counters/$target"
  # shellcheck disable=SC1090
  [ -f "$counters" ] && . "$counters"
  local corpus="$out/corpus/$target" artifacts="$out/artifacts/$target"
  mkdir -p "$corpus" "$artifacts" "$out/logs" "$out/state" "$out/counters"
  local min=${CAMPAIGN_SLICE_MIN:-1200} max=${CAMPAIGN_SLICE_MAX:-1800}
  local state=running
  while [ "$done" -lt "$planned" ]; do
    local slice=$((min + RANDOM % (max - min + 1)))
    [ "$slice" -gt $((planned - done)) ] && slice=$((planned - done))
    [ "$slice" -lt 1 ] && slice=1
    runs=$((runs + 1))
    printf '%-22s %7.1fh %7.1fh %6d %8d  %s\n' "$target" "$(awk "BEGIN{print $planned/3600}")" \
      "$(awk "BEGIN{print $done/3600}")" "$runs" "$findings" "run $runs since $(date -u +%FT%TZ)" \
      >"$out/state/$target"
    write_status "$out"
    local log="$out/logs/$target-run$runs.log" start rc new mark="$out/state/.$target.mark"
    find "$artifacts" -type f | sort >"$out/state/.$target.before"
    touch "$mark"
    start=$(date +%s)
    set +e
    # shellcheck disable=SC2086
    ASAN_OPTIONS="$asan" "$bin" "$corpus" "$fuzz_dir/seeds/$target" "-dict=$fuzz_dir/dictionaries/$dict.dict" \
      $args "-max_total_time=$slice" -print_final_stats=1 "-artifact_prefix=$artifacts/" >"$log" 2>&1
    rc=$?
    set -e
    local took=$(($(date +%s) - start))
    done=$((done + took))
    # Written during this run: new files, and files of the same name written again (the same
    # input found once more), whose time is after the mark.
    new=$(find "$artifacts" -type f -newer "$mark" | sort)
    if [ -n "$new" ]; then
      while read -r a; do
        findings=$((findings + 1))
        local again=""
        grep -qxF "$a" "$out/state/.$target.before" && again=" again"
        printf '%s\t%s\t%s%s\trc=%s\t%s\n' "$(date -u +%FT%TZ)" "$target" "$a" "$again" "$rc" "$log" >>"$out/findings.txt"
      done <<<"$new"
      failures=0
    elif [ "$rc" -ne 0 ]; then
      # Ended with no finding: the build, the options or the machine. Three in a row that end
      # early stop the target, so a broken lane does not spin.
      printf '%s\t%s\tno artifact\trc=%s\t%s\n' "$(date -u +%FT%TZ)" "$target" "$rc" "$log" >>"$out/findings.txt"
      if [ "$took" -lt 60 ]; then failures=$((failures + 1)); else failures=0; fi
      if [ "$failures" -ge 3 ]; then
        state="stopped: three runs in a row failed early, see $log"
        break
      fi
    else
      # A clean run keeps only the end of its log (the final stats).
      tail -n 40 "$log" >"$log.tail" && mv "$log.tail" "$log"
      failures=0
    fi
    printf 'done=%d\nruns=%d\nfindings=%d\nfailures=%d\n' "$done" "$runs" "$findings" "$failures" >"$counters"
  done
  [ "$state" = running ] && state="complete $(date -u +%FT%TZ)"
  printf '%-22s %7.1fh %7.1fh %6d %8d  %s\n' "$target" "$(awk "BEGIN{print $planned/3600}")" \
    "$(awk "BEGIN{print $done/3600}")" "$runs" "$findings" "$state" >"$out/state/$target"
  write_status "$out"
}

loop() {
  local out=${1:?usage: campaign.sh loop OUT target:hours,...} lane=${2:?usage: campaign.sh loop OUT target:hours,...}
  mkdir -p "$out"
  local item
  IFS=',' read -r -a items <<<"$lane"
  for item in "${items[@]}"; do
    run_target "$out" "${item%%:*}" "${item##*:}" || true
  done
  echo "campaign: lane $lane is through" >&2
  # Stay up, idle, so that the status can be read and a restart of the daemon does not run it again.
  exec sleep infinity
}

# --- on the host ---------------------------------------------------------------------------------

docker_cmd() {
  if [ -n "${DOCKER_CONTEXT:-}" ]; then
    MSYS_NO_PATHCONV=1 docker --context "$DOCKER_CONTEXT" "$@"
  else
    MSYS_NO_PATHCONV=1 docker "$@"
  fi
}

settings() {
  root="$(cd "$here/.." && pwd)"
  channel=$(sed -n 's/^channel = "\(.*\)"/\1/p' "$here/rust-toolchain.toml")
  volume=${CAMPAIGN_VOLUME:-partridge-fuzz-campaign}
  prefix=${CAMPAIGN_PREFIX:-partridge-fuzz}
  # The tag names the Dockerfile it was built from, so a changed Dockerfile builds a new image.
  image="partridge-fuzz:$channel-$(sha256sum "$here/Dockerfile" | cut -c1-12)"
  labels=(--label "fuzz.campaign=$volume")
  for l in ${CAMPAIGN_LABELS:-}; do labels+=(--label "$l"); done
  # shellcheck disable=SC2206
  lanes=(${CAMPAIGN_LANES:-engine_open_render:24 form_author:4,metadata_repair:4,metadata_check:4,sign_prepare:4})
  local slice=${CAMPAIGN_SLICE:-1200-1800}
  slice_min=${slice%-*}
  slice_max=${slice#*-}
  build_cpus=${CAMPAIGN_BUILD_CPUS:-4}
  env_in=(-e CARGO_HOME=/data/cargo -e CARGO_TARGET_DIR=/data/target)
}

ensure_image() {
  if ! docker_cmd image inspect "$image" >/dev/null 2>&1; then
    docker_cmd build "${labels[@]}" --build-arg "TOOLCHAIN=$channel" -t "$image" - <"$here/Dockerfile"
  fi
  docker_cmd volume inspect "$volume" >/dev/null 2>&1 || docker_cmd volume create "${labels[@]}" "$volume" >/dev/null
}

# The committed sources of HEAD and PDFium into /data/src of the volume, so that a run is tied to
# one commit. They go to a new folder that then takes the place of the old one in one step, so a
# lane that goes on running reads whole sources. Corpus and results stay.
copy_sources() {
  node "$root/scripts/fetch-pdfium.mjs" linux-x64 >&2
  commit=$(git -C "$root" rev-parse HEAD)
  # Line ends as in the repository, whatever the settings of this checkout.
  git -C "$root" -c core.autocrlf=false -c core.eol=lf archive --format=tar HEAD |
    docker_cmd run --rm -i "${labels[@]}" --name "$prefix-copy-$$" -v "$volume:/data" "$image" \
      sh -c 'rm -rf /data/src.new /data/src.old && mkdir -p /data/src.new /data/out && tar -x -C /data/src.new'
  tar -C "$root/vendor/pdfium" -cf - linux-x64 |
    docker_cmd run --rm -i "${labels[@]}" --name "$prefix-pdfium-$$" -v "$volume:/data" "$image" \
      sh -c "mkdir -p /data/src.new/vendor/pdfium && tar -x -C /data/src.new/vendor/pdfium \
        && { [ ! -d /data/src ] || mv /data/src /data/src.old; } && mv /data/src.new /data/src"
}

# Builds the targets of the lanes given.
build_lanes() {
  local targets=() lane item
  for lane in "$@"; do
    IFS=',' read -r -a items <<<"$lane"
    for item in "${items[@]}"; do targets+=("${item%%:*}"); done
  done
  docker_cmd run --rm "${labels[@]}" --name "$prefix-build-$$" --cpus "$build_cpus" --memory 8g \
    -v "$volume:/data" "${env_in[@]}" -e "CARGO_BUILD_JOBS=$build_cpus" -w /data/src/fuzz "$image" \
    sh -c 'cargo metadata --locked --format-version 1 >/dev/null && for t in "$@"; do cargo fuzz build "$t" || exit 1; done' \
    sh "${targets[@]}"
}

# Starts lane number $1 with the spec $2.
run_lane() {
  local name="$prefix-lane$1-$$"
  docker_cmd run -d "${labels[@]}" --label "fuzz.lane=$2" --label "fuzz.commit=$commit" --name "$name" \
    --restart unless-stopped --cpus "${CAMPAIGN_CPUS:-2}" --memory "${CAMPAIGN_MEMORY:-6g}" --tmpfs /tmp \
    -v "$volume:/data" "${env_in[@]}" -e "CAMPAIGN_SLICE_MIN=$slice_min" -e "CAMPAIGN_SLICE_MAX=$slice_max" \
    -w /data/src/fuzz "$image" bash /data/src/fuzz/campaign.sh loop /data/out "$2" >/dev/null
  echo "started $name on $commit: $2"
}

start() {
  settings
  if [ -n "$(docker_cmd ps -q --filter "label=fuzz.campaign=$volume")" ]; then
    echo "campaign: lanes of $volume are running; stop them first, or restart one" >&2
    exit 1
  fi
  ensure_image
  copy_sources
  build_lanes "${lanes[@]}"
  local i=0 lane
  for lane in "${lanes[@]}"; do
    i=$((i + 1))
    run_lane "$i" "$lane"
  done
  echo "check with: fuzz/campaign.sh status"
}

# Starts one lane again on the sources of HEAD (a target of it changed); the other lanes go on.
# The fuzzing time the lane had done stays counted: when the target changed, move its counters
# away first (see docs/fuzzing.md).
restart() {
  settings
  local lane=${1:?usage: campaign.sh restart LANE (as in CAMPAIGN_LANES)} i=0 n=0 l ids
  for l in "${lanes[@]}"; do
    i=$((i + 1))
    [ "$l" = "$lane" ] && n=$i
  done
  [ "$n" -gt 0 ] || {
    echo "campaign: $lane is not a lane of this campaign" >&2
    exit 1
  }
  ids=$(docker_cmd ps -aq --filter "label=fuzz.campaign=$volume" --filter "label=fuzz.lane=$lane")
  # shellcheck disable=SC2086
  [ -n "$ids" ] && docker_cmd rm -f $ids >/dev/null
  ensure_image
  copy_sources
  build_lanes "$lane"
  run_lane "$n" "$lane"
}

# The image to read the volume with: the one the lanes run (the Dockerfile may have changed since),
# or the one of this checkout.
helper_image() {
  local id
  id=$(docker_cmd ps -aq --filter "label=fuzz.campaign=$volume" | head -n 1)
  if [ -n "$id" ]; then
    docker_cmd inspect --format '{{.Config.Image}}' "$id"
  else
    echo "$image"
  fi
}

status() {
  settings
  docker_cmd ps -a --filter "label=fuzz.campaign=$volume" --format '{{.Names}}\t{{.Status}}\t{{.Label "fuzz.commit"}}\t{{.Label "fuzz.lane"}}'
  docker_cmd run --rm "${labels[@]}" --name "$prefix-status-$$" -v "$volume:/data" "$(helper_image)" \
    sh -c 'cat /data/out/notes.txt 2>/dev/null; cat /data/out/status.txt 2>/dev/null; echo; echo findings:; cat /data/out/findings.txt 2>/dev/null || echo none'
}

collect() {
  settings
  local dest=${1:?usage: campaign.sh collect DIR}
  mkdir -p "$dest"
  docker_cmd run --rm "${labels[@]}" --name "$prefix-collect-$$" -v "$volume:/data" "$(helper_image)" \
    sh -c 'cd /data/out && touch findings.txt && mkdir -p artifacts counters && touch notes.txt && tar -cf - notes.txt status.txt findings.txt artifacts counters $(cut -f5 findings.txt | sed "s#^/data/out/##" | sort -u)' |
    tar -C "$dest" -xf -
  echo "collected into $dest"
}

stop() {
  settings
  local ids
  ids=$(docker_cmd ps -aq --filter "label=fuzz.campaign=$volume")
  # shellcheck disable=SC2086
  [ -n "$ids" ] && docker_cmd rm -f $ids >/dev/null
  echo "stopped; the volume $volume keeps the corpus and the results"
}

case "${1:-}" in
  loop) shift; loop "$@" ;;
  start | status | stop) "$1" ;;
  restart) shift; restart "$@" ;;
  collect) shift; collect "$@" ;;
  *)
    sed -n '2,30p' "${BASH_SOURCE[0]}" >&2
    exit 2
    ;;
esac
