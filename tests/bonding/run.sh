#!/bin/sh
# Client side: compare one link against both links bonded, on a single
# download connection, then pull one link mid-download.
URL=${URL:-https://sgp.proof.ovh.net/files/1Gb.dat}
SECS=${SECS:-15}

dev_for() { ip -o -4 addr show | awk -v ip="$1/" 'index($4, ip) == 1 {print $2}'; }
A=$(dev_for 172.30.1.20)
B=$(dev_for 172.30.2.20)
for d in "$A" "$B"; do
  tc qdisc replace dev "$d" root tbf rate "$RATE" burst 32kbit latency 80ms
done
# Docker's resolver has no way out of an isolated network; resolve through
# the tunnel instead.
echo "nameserver 1.1.1.1" > /etc/resolv.conf

speed() {
  curl -sL -o /dev/null -m "$SECS" -w '%{size_download}' "$URL" \
    | awk -v s="$SECS" '{printf "%.2f Mbit/s", $1 * 8 / s / 1e6}'
}

CPID=""
start_client() {
  [ -n "$CPID" ] && kill "$CPID" 2>/dev/null && sleep 1
  combinet-relay client "$@" > /tmp/client.log 2>&1 &
  CPID=$!
  sleep 3
}

echo "== no tunnel: the client has no internet of its own"
curl -s -m 5 -o /dev/null https://example.com && echo "has internet (unexpected)" || echo "   no internet (expected)"

echo "== one link ($A) through the relay, single connection"
start_client --path "$A=172.30.1.10:51877"
echo "   $(speed)"

echo "== two links bonded ($A + $B), single connection"
start_client --path "$A=172.30.1.10:51877" --path "$B=172.30.2.10:51877"
echo "   $(speed)"

echo "== failover: drop $B 5 s into a download"
( sleep 5; ip link set "$B" down; echo "   [$B down]" ) &
echo "   $(speed) (download kept going)"
ip link set "$B" up
kill "$CPID" 2>/dev/null
