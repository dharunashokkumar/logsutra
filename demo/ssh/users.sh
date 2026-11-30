#!/bin/sh
# Normal life: deploy logs in every 20 s and mistypes the password now and then.
HOST=demo-ssh
OPTS="-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=5 -o NumberOfPasswordPrompts=1 -o PubkeyAuthentication=no"
i=0
while :; do
  i=$((i + 1))
  if [ $((i % 6)) -eq 0 ]; then
    SSHPASS=typo sshpass -e ssh $OPTS "deploy@$HOST" true 2>/dev/null
    sleep 2
  fi
  SSHPASS=$(cat /run/demo/deploy 2>/dev/null) sshpass -e ssh $OPTS "deploy@$HOST" uptime >/dev/null 2>&1
  sleep "${SSH_LOGIN_EVERY:-20}"
done
