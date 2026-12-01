#!/bin/sh
# An sshd whose log looks like a server's /var/log/auth.log, on stdout (issue #9).
# Passwords are random per start. The only one that leaves this container is deploy's, through a
# volume that `ssh-users` mounts read-only; the port is never published.
set -eu
umask 077
password() { head -c 24 /dev/urandom | sha256sum | cut -c1-32; }

ssh-keygen -A >/dev/null
for user in deploy backup; do
  id "$user" >/dev/null 2>&1 || adduser -D "$user"
done
DEPLOY=$(password)
# Its success messages would count as log lines, so they are shown only when it fails.
said=$(printf 'deploy:%s\nbackup:%s\nroot:%s\n' "$DEPLOY" "$(password)" "$(password)" | chpasswd 2>&1) ||
  { echo "$said" >&2; exit 1; }
printf '%s' "$DEPLOY" > /run/demo/deploy

cat > /etc/ssh/sshd_config <<'CONF'
Port 22
LogLevel INFO
SyslogFacility AUTH
PermitRootLogin yes
PasswordAuthentication yes
KbdInteractiveAuthentication no
PubkeyAuthentication no
AllowTcpForwarding no
X11Forwarding no
UseDNS no
PidFile none
# A password spray is the point of the demo: do not slow it down or block its source.
MaxStartups 100
PerSourcePenalties no
CONF

# `Dec  5 10:15:02 ssh-01 auth.info sshd[7]: ...`: the facility is not in the openssh format.
# awk drops it and flushes per line (busybox sed cannot). It also drops the two lines only a
# container prints: alpine's sshd has no PAM and complains about its stand-in user.
rm -f /run/syslog.fifo
mkfifo /run/syslog.fifo
awk '/Could not get shadow information for NOUSER|syslogd started/ { next }
{ sub(/^.{15} [^ ]+ [a-z0-9]+[.][a-z]+ /, substr($0, 1, 15) " " $4 " "); print; fflush() }' \
  < /run/syslog.fifo &
syslogd -n -t -O - > /run/syslog.fifo &
tries=0
while [ ! -S /dev/log ]; do
  tries=$((tries + 1))
  [ "$tries" -le 50 ] || { echo "syslogd did not start" >&2; exit 1; }
  sleep 0.1
done
exec /usr/sbin/sshd -D
