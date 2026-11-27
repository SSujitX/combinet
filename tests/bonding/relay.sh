#!/bin/sh
# Relay side: cap each link toward the client at $RATE, then serve.
set -e
for ip in 172.30.1.10 172.30.2.10; do
  dev=$(ip -o -4 addr show | awk -v ip="$ip" '$4 ~ "^"ip"/" {print $2}')
  tc qdisc replace dev "$dev" root tbf rate "$RATE" burst 32kbit latency 80ms
  echo "capped $dev ($ip) at $RATE"
done
exec combinet-relay serve
