#!/usr/bin/env bash
# Try a temporary Bluetooth setting and see whether the controller survives the 30-second mark.
# Usage: sudo ./try_fix.sh <MAC> central|noedr|oneslot|nopolicy|basic
# The previous settings are restored when the script exits.
set -u
MAC=${1:?"Usage: sudo $0 <MAC> central|noedr|oneslot|nopolicy|basic"}
shift
HCI=hci0
HOLD=45      # seconds to hold to count as past the 30.4-second drop
WAIT=40      # seconds to wait for the controller to connect

[ "$(id -u)" = 0 ] || { echo "Run with sudo"; exit 1; }
connected() { bluetoothctl info "$MAC" | grep -q 'Connected: yes'; }
connected && { echo "The controller is already connected. Turn it off and run again."; exit 1; }

NOEDR=2-DH1,2-DH3,2-DH5,3-DH1,3-DH3,3-DH5
BASE=DM1,DM3,DM5,DH1,DH3,DH5
CAP="$(dirname "$(readlink -f "$0")")/try-${1:-x}-$(date +%H%M%S).btsnoop"
MON=
restore() {
    [ -n "$MON" ] && kill "$MON" 2>/dev/null
    hciconfig "$HCI" lm ACCEPT
    hciconfig "$HCI" ptype "$BASE,HV1,HV2,HV3"
    hciconfig "$HCI" lp RSWITCH,HOLD,SNIFF,PARK
    echo "Previous settings restored."
}
trap restore EXIT
trap 'exit 130' INT TERM

case "${1:-}" in
    central) hciconfig "$HCI" lm ACCEPT,CENTRAL || exit 1 ;;
    # For EDR packets, a set bit means do NOT use that type.
    noedr)   hciconfig "$HCI" ptype "$BASE,HV1,HV2,HV3,$NOEDR" || exit 1 ;;
    # All at once: no role switch, no sniff/hold/park, no EDR, no multi-slot packets.
    basic)   hciconfig "$HCI" lm ACCEPT,CENTRAL &&
             hciconfig "$HCI" lp NONE &&
             hciconfig "$HCI" ptype "DM1,DH1,HV1,HV2,HV3,$NOEDR" || exit 1 ;;
    # Keep EDR, only forbid 3- and 5-slot packets.
    oneslot) hciconfig "$HCI" ptype "DM1,DH1,HV1,HV2,HV3,2-DH3,2-DH5,3-DH3,3-DH5" || exit 1 ;;
    nopolicy) hciconfig "$HCI" lp NONE || exit 1 ;;
    *) echo "Usage: sudo $0 <MAC> central|noedr|oneslot|nopolicy|basic"; exit 1 ;;
esac
hciconfig "$HCI" lm | tail -1
hciconfig "$HCI" ptype | tail -1
hciconfig "$HCI" lp | tail -1

btmon -w "$CAP" >/dev/null 2>&1 &
MON=$!
sleep 1
echo ">>> Turn the controller on (waiting up to ${WAIT}s)"
end=$((SECONDS + WAIT))
until connected; do
    [ $SECONDS -ge $end ] && { echo "RESULT: could not connect"; exit 2; }
    sleep 0.3
done
start=$SECONDS
echo ">>> Connected. Keep pressing buttons and moving the sticks."
sleep 1
hcitool con | grep -i "$MAC"
result="DROPPED"
while connected; do
    [ $((SECONDS - start)) -ge $HOLD ] && { result="STILL UP"; break; }
    sleep 0.5
done
echo "RESULT [$1]: $result after about $((SECONDS - start))s"
sleep 1
btmon -r "$CAP" | awk '
    /Connect Complete/ && !/Disconnect/ { up = $NF }
    /^> ACL Data RX/ { t = $NF }
    /^ +a1 / { n++; if (!first) first = t; last = t }
    /Disconnect Complete/ { want = 1 }
    want && /Reason:/ { sub(/^ */, ""); why = $0; want = 0 }
    END {
        if (n) printf "Input packets: %d (first at %.1fs, last at %.1fs)\n", n, first - up, last - up
        else print "Input packets: 0, the controller sent nothing"
        if (why) print why
    }'
