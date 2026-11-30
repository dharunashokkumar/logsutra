#!/bin/sh
# Ground-station telemetry, a format no builtin matches (issue #17). About GS_RATE lines/s
# (default 5) on stdout, forever, or GS_COUNT lines then exit. POSIX sh and awk, so it runs
# on alpine's busybox. Every station, satellite and operator id here is fictional.
#
#   GS-07|2026-12-05 10:15:02.123|SAT=CARTO-3|AZ=123.4|EL=45.1|SNR=12.3dB|EVT=LOCK_ACQUIRED|OP=op_3fa91c
TZ=UTC
export TZ
exec awk -v rate="${GS_RATE:-5}" -v count="${GS_COUNT:-0}" '
function pick(list, n) { return list[int(rand() * n) + 1] }
# busybox date has no nanoseconds, so milliseconds are made up, and only count up within a
# second (the same as demo/hadoop/replay.sh).
function now(   t) {
    t = systime()
    ms = (t == last) ? ms + 1 + int(rand() * 40) : int(rand() * 40)
    if (ms > 999) ms = 999
    last = t
    return strftime("%Y-%m-%d %H:%M:%S", t) sprintf(".%03d", ms)
}
BEGIN {
    srand()
    ns = split("GS-01 GS-02 GS-04 GS-07 GS-11", station, " ")
    nsat = split("CARTO-3 RISAT-2B OCEANSAT-3 RESOURCESAT-2A EOS-04 HAMSAT-1", sat, " ")
    nop = split("op_3fa91c op_8c20d4 op_51be07 op_c94a2e op_07d3f8 op_e2b6a1", op, " ")
    nok = split("TRACKING TRACKING TRACKING TRACKING LOCK_ACQUIRED PASS_START PASS_END DOWNLINK_OK LOCK_LOST", ok, " ")
    nbad = split("CRC_ERROR SNR_LOW ANTENNA_FAULT DOWNLINK_TIMEOUT", bad, " ")
    pause = (rate > 0) ? 1 / rate : 0
    for (i = 1; count == 0 || i <= count; i++) {
        # Each station tracks one satellite for a while, with one operator on shift.
        s = int(rand() * ns) + 1
        if (!(s in cur_sat) || rand() < 0.05) cur_sat[s] = pick(sat, nsat)
        if (!(s in cur_op) || rand() < 0.02) cur_op[s] = pick(op, nop)
        error = rand() < 0.08
        evt = error ? pick(bad, nbad) : pick(ok, nok)
        snr = (evt == "SNR_LOW") ? 1 + rand() * 3 : 6 + rand() * 14
        printf "%s|%s|SAT=%s|AZ=%.1f|EL=%.1f|SNR=%.1fdB|EVT=%s|OP=%s\n", \
            station[s], now(), cur_sat[s], rand() * 360, 5 + rand() * 80, snr, evt, cur_op[s]
        fflush()
        if (pause > 0) system("sleep " pause)
    }
}'
