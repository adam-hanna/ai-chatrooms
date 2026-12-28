#!/usr/bin/env bash
# TEMPORARY (issue #480). The loops of the search. Usage: w480.sh probe|tests
set -u
cd src-tauri
exe() { sed -E 's/\x1b\[[0-9;]*m//g' ../build.txt | grep -E "Executable .*[ (/\\]$1-[0-9a-f]+\.exe" | sed -E 's/.*\((.*)\).*/\1/' | head -1; }
path() { local e; e=$(exe "$1"); e=${e//\\//}; [ -f "$e" ] || e="../$e"; realpath "$e"; }
export AICHATROOMS_NO_LOGIN_SHELL=1
OUT=$RUNNER_TEMP/w480; mkdir -p "$OUT"
stamp() { date -u +%H:%M:%S; }
probe() { # mode seconds workers killers burn
  echo "--- $(stamp) $*"
  W480_TRACE=1 W480_MODE=$1 W480_SECONDS=$2 W480_WORKERS=$3 W480_KILLERS=$4 W480_BURN=$5 \
    "$(path win480_probe)" --nocapture > "$OUT/o.txt" 2> "$OUT/e.txt"
  grep -aE "W480 (RESULT|BAD|SPAWN|SLOW)|panicked" "$OUT/o.txt" "$OUT/e.txt" | sed 's/^[^:]*://' | sort -u | head -60 | cut -c1-900
  grep -aE "QUERY FAILED|REPLACE JOB|leader runs: true" "$OUT/e.txt" | head -20
  # The trace around each bad start.
  grep -a "W480 BAD" "$OUT/o.txt" | head -5 | sed -E 's/.* pid ([0-9]+) .*/\1/' | while read -r pid; do
    echo "trace of $pid:"; grep -anE "(of|PROCESS) $pid\b" "$OUT/e.txt" | head -6; done
}
tests() { # name seconds exe filters..
  local name=$1 end=$((SECONDS + $2)) bin; bin=$(path "$3"); shift 3
  local n=0 bad=0
  while [ $SECONDS -lt $end ]; do
    n=$((n + 1))
    if ! W480_TRACE=1 "$bin" "$@" > "$OUT/o.txt" 2> "$OUT/e.txt"; then
      bad=$((bad + 1)); echo "=== $(stamp) $name run $n failed"
      grep -aE "^test .*FAILED" "$OUT/o.txt"
      grep -aA6 "panicked at" "$OUT/o.txt" "$OUT/e.txt" | sed 's/^[^:-]*[:-]//' | grep -av RESULT | cut -c1-1500 | head -60
      grep -aE "QUERY FAILED|REPLACE JOB|leader runs: true" "$OUT/e.txt" | head -20
    fi
  done
  echo "W480 TESTS $name: runs $n failed $bad"
}
burn() { for _ in $(seq "$1"); do node -e 'const e=Date.now()+'"$2"'000;while(Date.now()<e);' & done; }
case $1 in
probe)
  nproc
  probe raw-sh 240 6 0 4
  probe manager-sh 240 6 0 4
  probe manager-native 240 6 4 4
  probe raw-sh 240 6 4 4
  probe manager-sh 240 6 4 4
  ;;
tests)
  tests lib 1300 ai_chatrooms process:: state:: cli_env:: bus_mcp::turns
  burn 4 580
  tests m5-dry 580 live_m5 m5_dry_cases
  ;;
esac
