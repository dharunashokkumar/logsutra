#!/bin/sh
# Steady mix of normal pages, 404s, 500s and scanner paths.
B=http://demo-apache
get() { wget -q -O /dev/null -T 3 -U "$2" "$B$1" 2>/dev/null; }
UA="Mozilla/5.0 (X11; Linux x86_64) Firefox/145.0"
i=0
while :; do
  i=$((i + 1))
  get / "$UA"
  get /index.html "$UA"
  [ $((i % 4)) -eq 0 ] && get "/missing/page-$i" "$UA"
  [ $((i % 9)) -eq 0 ] && get /api/broken "$UA"
  [ $((i % 7)) -eq 0 ] && get /wp-admin "scanner/1.0"
  [ $((i % 11)) -eq 0 ] && get /.env "scanner/1.0"
  [ $((i % 13)) -eq 0 ] && get /../../etc/passwd "scanner/1.0"
  sleep 0.5
done
