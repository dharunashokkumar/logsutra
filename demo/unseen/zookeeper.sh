#!/bin/sh
# Replays LogHub Zookeeper_2k with fresh timestamps (issue #17). ZK_RATE lines/s (default 3),
# looping forever, or ZK_COUNT lines then exit. ZK_FILE defaults to the compose mount.
# LogHub files use CRLF and the last line has no newline; both are handled.
#
#   2026-12-05 10:15:02,123 - INFO  [QuorumPeer[myid=1]/0.0.0.0:2181:FastLeaderElection@774] - ...
file="${ZK_FILE:-/data/Zookeeper_2k.log}"
[ -r "$file" ] || { echo "zookeeper replay: cannot read $file" >&2; exit 1; }
exec awk -v file="$file" -v rate="${ZK_RATE:-3}" -v count="${ZK_COUNT:-0}" '
function now(   cmd, t, ms) {
    cmd = "date -u \"+%Y-%m-%d %H:%M:%S.%N\""
    cmd | getline t
    close(cmd)
    ms = substr(t, 21, 3)
    if (ms !~ /^[0-9][0-9][0-9]$/) ms = sprintf("%03d", int(rand() * 1000))
    return substr(t, 1, 19) "," ms
}
BEGIN {
    srand()
    pause = (rate > 0) ? 1 / rate : 0
    stamp = "^[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9],[0-9][0-9][0-9]"
    n = 0
    while (count == 0 || n < count) {
        read = 0
        while ((count == 0 || n < count) && (getline line < file) > 0) {
            read++
            sub(/\r$/, "", line)
            if (line == "") continue
            if (match(line, stamp)) line = now() substr(line, RLENGTH + 1)
            print line
            fflush()
            n++
            if (pause > 0) system("sleep " pause)
        }
        close(file)
        if (read == 0) { print "zookeeper replay: " file " is empty" > "/dev/stderr"; exit 1 }
    }
}'
