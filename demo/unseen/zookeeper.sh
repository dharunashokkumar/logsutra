#!/bin/sh
# Replays LogHub Zookeeper_2k with fresh timestamps (issue #17). ZK_RATE lines/s (default 3),
# looping forever, or ZK_COUNT lines then exit. ZK_FILE defaults to the compose mount.
# LogHub files use CRLF and the last line has no newline; both are handled.
#
#   2026-12-05 10:15:02,123 - INFO  [QuorumPeer[myid=1]/0.0.0.0:2181:FastLeaderElection@774] - ...
file="${ZK_FILE:-/data/Zookeeper_2k.log}"
[ -r "$file" ] || { echo "zookeeper replay: cannot read $file" >&2; exit 1; }
TZ=UTC
export TZ
exec awk -v file="$file" -v rate="${ZK_RATE:-3}" -v count="${ZK_COUNT:-0}" '
# busybox date has no nanoseconds, so milliseconds only count up within a second.
function now(   t) {
    t = systime()
    ms = (t == last) ? ms + 1 + int(rand() * 40) : int(rand() * 40)
    if (ms > 999) ms = 999
    last = t
    return strftime("%Y-%m-%d %H:%M:%S", t) sprintf(",%03d", ms)
}
BEGIN {
    srand()
    pause = (rate > 0) ? 1 / rate : 0
    stamp = "^[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9],[0-9][0-9][0-9]"
    n = 0
    while (count == 0 || n < count) {
        printed = 0
        while ((count == 0 || n < count) && (getline line < file) > 0) {
            sub(/\r$/, "", line)
            if (line == "") continue
            if (match(line, stamp)) line = now() substr(line, RLENGTH + 1)
            print line
            fflush()
            n++
            printed++
            if (pause > 0) system("sleep " pause)
        }
        close(file)
        # An empty file, or one with only blank lines, would otherwise loop at full CPU.
        if (!printed) { print "zookeeper replay: " file " has no lines" > "/dev/stderr"; exit 1 }
    }
}'
