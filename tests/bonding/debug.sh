#!/bin/sh
# Bring up one link and show what the tunnel sees.
A=$(ip -o -4 addr show | awk '$4 ~ /^172\.30\.1\.20\// {print $2}')
combinet-relay client --path "$A=172.30.1.10:51877" > /tmp/c.log 2>&1 &
CPID=$!
sleep 3
echo "--- routes"; ip route
echo "--- dns"; getent hosts sgp.proof.ovh.net || echo "DNS failed"
echo "--- curl by IP"; curl -s -m 8 -o /dev/null -w "%{http_code} %{size_download}\n" http://1.1.1.1/ || echo "curl failed"
sleep 5; tail -n 3 /tmp/c.log
kill $CPID
