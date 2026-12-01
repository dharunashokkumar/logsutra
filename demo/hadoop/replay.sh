#!/bin/sh
# Replays LogHub Hadoop_2k with current UTC timestamps (issue #9), looping forever.
# HADOOP_RATE lines/s (default 5), HADOOP_COUNT lines then exit, HADOOP_FILE the log.
# The file uses CRLF and its last line has no newline.
file="${HADOOP_FILE:-/data/Hadoop_2k.log}"
[ -r "$file" ] || { echo "hadoop replay: cannot read $file" >&2; exit 1; }
exec awk -v file="$file" -v rate="${HADOOP_RATE:-5}" -v count="${HADOOP_COUNT:-0}" '
# busybox date has no nanoseconds, so milliseconds only count up within a second.
function stamp(   t) {
    t = systime()
    ms = (t == last) ? ms + 1 + int(rand() * 40) : int(rand() * 40)
    if (ms > 999) ms = 999
    last = t
    return strftime("%Y-%m-%d %H:%M:%S", t) sprintf(",%03d", ms)
}
BEGIN {
    srand()
    rate += 0
    if (rate <= 0) rate = 5
    pause = 1 / rate
    old = "^[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9],[0-9][0-9][0-9]"
    while (1) {
        printed = 0
        while ((getline line < file) > 0) {
            sub(/\r$/, "", line)
            if (line == "") continue
            if (match(line, old)) line = stamp() substr(line, RLENGTH + 1)
            print line
            fflush()
            printed++
            if (count > 0 && ++total >= count) exit
            system("sleep " pause)
        }
        close(file)
        if (!printed) { print "hadoop replay: " file " is empty" > "/dev/stderr"; exit 1 }
    }
}'
