#!/bin/sh
# Installs the Combinet relay on a Linux server (Ubuntu/Debian, x86_64) as a
# systemd service and prints the key to paste into Combinet.
#
#   curl -fsSL https://github.com/SSujitX/combinet/releases/latest/download/install-relay.sh | sudo sh
#
# Options (environment variables):
#   COMBINET_PORT=51877            UDP port to listen on
#   COMBINET_BINARY=/path/to/file  use a local binary instead of downloading
set -eu

REPO="SSujitX/combinet"
PORT="${COMBINET_PORT:-51877}"
BIN=/usr/local/bin/combinet-relay
CONF=/etc/combinet-relay.env

[ "$(id -u)" = 0 ] || { echo "run as root (sudo)"; exit 1; }
[ "$(uname -m)" = x86_64 ] || { echo "only x86_64 is published right now"; exit 1; }

if [ -n "${COMBINET_BINARY:-}" ]; then
  install -m 0755 "$COMBINET_BINARY" "$BIN"
else
  url=$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" \
        | grep -o "https://[^\"]*combinet-relay-v[^\"]*-linux-x86_64" | head -n1)
  [ -n "$url" ] || { echo "could not find a relay download in the latest release"; exit 1; }
  echo "downloading $url"
  curl -fsSL "$url" -o "$BIN.tmp" && install -m 0755 "$BIN.tmp" "$BIN" && rm -f "$BIN.tmp"
fi

if [ ! -f "$CONF" ]; then
  echo "COMBINET_KEY=$("$BIN" genkey)" > "$CONF"
  chmod 600 "$CONF"
fi

cat > /etc/systemd/system/combinet-relay.service <<EOF
[Unit]
Description=Combinet relay
After=network-online.target
Wants=network-online.target

[Service]
EnvironmentFile=$CONF
ExecStart=$BIN serve --listen 0.0.0.0:$PORT
Restart=always
RestartSec=2
AmbientCapabilities=CAP_NET_ADMIN
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
EOF

sysctl -qw net.ipv4.ip_forward=1
echo "net.ipv4.ip_forward=1" > /etc/sysctl.d/99-combinet.conf
if command -v ufw >/dev/null 2>&1 && ufw status | grep -q active; then
  ufw allow "$PORT/udp" >/dev/null
fi

systemctl daemon-reload
systemctl enable --now combinet-relay >/dev/null
systemctl restart combinet-relay

ip=$(curl -fsS4 https://api.ipify.org 2>/dev/null || hostname -I | awk '{print $1}')
key=$(sed -n 's/^COMBINET_KEY=//p' "$CONF")
cat <<EOF

Combinet relay is running (udp $PORT).
In Combinet: Bonded → Relay settings… and enter

  Server: $ip:$PORT
  Key:    $key

Open UDP port $PORT in your provider's firewall if it has one.
Logs: journalctl -u combinet-relay -f
EOF
